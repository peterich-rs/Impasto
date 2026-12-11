//! Window attachment, device recovery and RGBA capture.

#[cfg(any(target_vendor = "apple", target_os = "android"))]
use std::{ffi::c_void, ptr::NonNull};

use crate::color::{srgb_to_linear, straight_srgb};
use crate::compositor::extent;
use crate::gpu::Gpu;
use crate::{PixelSize, Rasterizer, Status};

/// A native surface handle valid for the full life of its wgpu surface.
#[derive(Clone, Copy, Debug)]
pub enum RawSurfaceHandle {
    #[cfg(target_vendor = "apple")]
    CoreAnimationLayer(NonNull<c_void>),
    Window {
        display: Option<raw_window_handle::RawDisplayHandle>,
        window: raw_window_handle::RawWindowHandle,
    },
}

impl RawSurfaceHandle {
    #[cfg(target_os = "android")]
    pub fn android(window: NonNull<c_void>) -> Self {
        Self::Window {
            display: Some(raw_window_handle::AndroidDisplayHandle::new().into()),
            window: raw_window_handle::AndroidNdkWindowHandle::new(window).into(),
        }
    }

    fn into_wgpu(self) -> wgpu::SurfaceTargetUnsafe {
        match self {
            #[cfg(target_vendor = "apple")]
            Self::CoreAnimationLayer(layer) => {
                wgpu::SurfaceTargetUnsafe::CoreAnimationLayer(layer.as_ptr())
            }
            Self::Window { display, window } => wgpu::SurfaceTargetUnsafe::RawHandle {
                raw_display_handle: display,
                raw_window_handle: window,
            },
        }
    }
}

/// A drawable and its selected configuration, owned by the raster queue.
pub struct WgpuSurface {
    inner: Option<wgpu::Surface<'static>>,
    handle: RawSurfaceHandle,
    config: wgpu::SurfaceConfiguration,
    device: u64,
    reconfigure: bool,
    first_present_since: Option<std::time::Instant>,
}

/// Persistent offscreen RGBA8 sRGB target for headless frame benchmarks.
pub struct HeadlessTarget {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    pixels: PixelSize,
    generation: u64,
    revision: Option<u64>,
}

#[cfg(any(target_os = "ios", target_os = "macos"))]
impl WgpuSurface {
    pub(crate) fn output_format(&self) -> crate::compositor::OutputFormat {
        crate::compositor::OutputFormat::surface(&self.config)
    }
}
impl std::fmt::Debug for WgpuSurface {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("WgpuSurface")
            .field("config", &self.config)
            .field("device", &self.device)
            .finish_non_exhaustive()
    }
}

impl Rasterizer {
    /// Opens a surface and selects its device on the first attachment.
    ///
    /// # Safety
    ///
    /// The target must be valid for its platform and retained until the returned
    /// surface is dropped. Configure and present it only on the owning raster queue.
    #[expect(unsafe_code, reason = "the host provides a leased native window")]
    pub unsafe fn create_surface(
        &mut self,
        handle: RawSurfaceHandle,
        pixels: PixelSize,
    ) -> Result<WgpuSurface, Status> {
        if !pixels.is_usable() {
            return Err(Status::NotReady);
        }
        if let Some(device) = self.device.as_mut() {
            if device.gpu.is_lost() {
                return Err(Status::DeviceLost);
            }
            // SAFETY: the caller retains this native handle through surface destruction.
            let raw = unsafe { create_raw(&device.gpu.instance, handle) }?;
            let surface = configure(&device.gpu, device.generation, handle, raw, pixels)?;
            device
                .compositor
                .prewarm_surface(&device.gpu, surface.config.format);
            return Ok(surface);
        }
        let mut last = Status::SurfaceLost;
        for backend in self.backends() {
            let safe_modes: &[bool] = if backend == crate::RasterBackend::Vulkan {
                &[false, true]
            } else {
                &[false]
            };
            for &safe_mode in safe_modes {
                let instance = Gpu::instance(backend);
                // SAFETY: the caller retains the native handle throughout all attempts.
                let Ok(raw) = (unsafe { create_raw(&instance, handle) }) else {
                    break;
                };
                let gpu = match Gpu::request_with_mode(
                    instance,
                    backend,
                    self.options,
                    Some(&raw),
                    self.pipeline_cache_dir.as_deref(),
                    safe_mode,
                ) {
                    Ok(gpu) => gpu,
                    Err(error) => {
                        last = error;
                        break;
                    }
                };
                match (|| {
                    let generation =
                        crate::NEXT_DEVICE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let surface = configure(&gpu, generation, handle, raw, pixels)?;
                    let mut device =
                        Self::new_device(gpu, generation, Some(surface.config.format))?;
                    device
                        .compositor
                        .prewarm_surface(&device.gpu, surface.config.format);
                    Ok((surface, device))
                })() {
                    Ok((surface, device)) => {
                        self.device = Some(device);
                        return Ok(surface);
                    }
                    Err(error) => {
                        last = error;
                        if backend == crate::RasterBackend::Vulkan && !safe_mode {
                            tracing::warn!(
                                target: "impasto::gpu",
                                ?error,
                                "Vulkan surface/pipeline init failed; retrying in safe mode"
                            );
                        }
                    }
                }
            }
        }
        Err(last)
    }

    /// Replaces a lost device and opens the most recent native target again.
    #[expect(
        unsafe_code,
        reason = "the previous surface contract holds through replacement"
    )]
    pub fn recover_surface(
        &mut self,
        surface: &mut WgpuSurface,
        pixels: PixelSize,
    ) -> Result<(), Status> {
        surface.inner = None;
        self.discard_device();
        // SAFETY: the owner keeps the native target present until after this surface is dropped.
        *surface = unsafe { self.create_surface(surface.handle, pixels) }?;
        Ok(())
    }

    #[cfg(any(target_os = "ios", target_os = "macos"))]
    pub fn prepare_metal_surface(
        &self,
        surface: &mut WgpuSurface,
        pixels: PixelSize,
    ) -> Result<(), Status> {
        let device = self.device.as_ref().ok_or(Status::NotReady)?;
        if device.gpu.is_lost() || surface.device != device.generation {
            return Err(Status::DeviceLost);
        }
        resize_if_needed(&device.gpu, surface, pixels)
    }

    /// Encodes and presents the installed frame.
    #[expect(
        unsafe_code,
        reason = "the previous surface contract holds through replacement"
    )]
    pub fn present(&mut self, surface: &mut WgpuSurface, pixels: PixelSize) -> Result<(), Status> {
        if !pixels.is_usable() {
            return Err(Status::AcquireMiss);
        }
        let state = self.device.as_mut().ok_or(Status::NotReady)?;
        let gpu = &state.gpu;
        if gpu.is_lost() || state.generation != surface.device {
            return Err(Status::DeviceLost);
        }
        if surface.inner.is_none() {
            // SAFETY: the previous surface's native target lease still holds.
            let replacement = unsafe { create_raw(&gpu.instance, surface.handle) }?;
            *surface = configure(gpu, state.generation, surface.handle, replacement, pixels)?;
        }
        resize_if_needed(gpu, surface, pixels)?;
        let format = crate::compositor::OutputFormat::surface(&surface.config);
        let mut prepared = self
            .late_acquire
            .then(|| self.prepare_surface_frame(format, pixels, None))
            .transpose()?;
        let state = self.device.as_mut().ok_or(Status::NotReady)?;
        let gpu = &state.gpu;
        let raw = surface.inner.as_ref().ok_or(Status::SurfaceLost)?;
        use wgpu::CurrentSurfaceTexture as Frame;
        let started = std::time::Instant::now();
        let acquired = {
            let _trace =
                tracing::debug_span!(target: "impasto::render::surface", "surface_acquire")
                    .entered();
            raw.get_current_texture()
        };
        self.stats.acquire = started.elapsed();
        if !matches!(&acquired, Frame::Success(_) | Frame::Suboptimal(_))
            && let Some(discarded) = prepared.take()
        {
            // Atlas entries (and any pending frame textures) already reference these uploads.
            // Commit the copies together before discarding the frame, and publish only while healthy.
            let pending = state.textures.take_pending(state.generation);
            let (pending_cmd, pending_data) = match pending {
                Some(pending) => (Some(pending.command), Some(pending.data)),
                None => (None, None),
            };
            let index = gpu.submit(pending_cmd.into_iter().chain(discarded.uploads.prelude));
            if let Some(data) = pending_data
                && !gpu.is_lost()
            {
                state.textures.publish_pending_data(data);
            }
            state.compositor.submitted(gpu, index);
            state.compositor.discard_frame();
        }
        let texture = match acquired {
            Frame::Success(texture) => texture,
            Frame::Suboptimal(texture) => {
                surface.reconfigure = true;
                texture
            }
            Frame::Timeout => return Err(Status::AcquireMiss),
            Frame::Occluded => return Err(Status::Occluded),
            Frame::Outdated => {
                surface.reconfigure = true;
                return Err(Status::AcquireMiss);
            }
            Frame::Lost if gpu.is_lost() => return Err(Status::DeviceLost),
            Frame::Lost => {
                surface.inner = None;
                // SAFETY: the previous surface's target lease is still held by the host.
                let replacement = unsafe { create_raw(&gpu.instance, surface.handle) }?;
                *surface = configure(gpu, state.generation, surface.handle, replacement, pixels)?;
                return Err(Status::AcquireMiss);
            }
            Frame::Validation => return Err(Status::PresentFailed),
        };
        let view = texture.texture.create_view(&Default::default());
        if let Some(prepared) = prepared {
            self.submit_surface_frame(&view, prepared)?;
        } else {
            self.encode_and_submit(&view, format, pixels)?;
        }
        let state = self.device.as_ref().ok_or(Status::NotReady)?;
        let started = std::time::Instant::now();
        {
            let _trace =
                tracing::debug_span!(target: "impasto::render::surface", "surface_present")
                    .entered();
            state.gpu.present(texture);
        }
        self.stats.surface_present = started.elapsed();
        if state.gpu.is_lost() {
            return Err(Status::DeviceLost);
        }
        if let Some(since) = surface.first_present_since.take() {
            tracing::info!(target: "impasto::startup",
                configure_to_present_us = since.elapsed().as_secs_f64() * 1_000_000.0,
                acquire_us = self.stats.acquire.as_secs_f64() * 1_000_000.0,
                present_us = self.stats.surface_present.as_secs_f64() * 1_000_000.0,
                "first surface present returned");
        }
        Ok(())
    }

    /// Renders the installed scene to tightly packed straight-alpha sRGB RGBA.
    pub fn render_rgba(&mut self, pixels: PixelSize) -> Result<Vec<u8>, Status> {
        let gpu = self
            .device
            .as_ref()
            .map(|state| state.gpu.clone())
            .ok_or(Status::NotReady)?;
        if gpu.is_lost() {
            return Err(Status::DeviceLost);
        }
        check_size(&gpu, pixels)?;
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let target = create_offscreen_texture(&gpu, "impasto RGBA capture", pixels, format)?;
        self.encode_and_submit(&target.create_view(&Default::default()), format, pixels)?;
        read_rgba(&gpu, &target, pixels)
    }

    /// Encodes and submits the installed scene into a persistent offscreen RGBA8 sRGB target.
    pub fn render_offscreen(
        &mut self,
        slot: &mut Option<HeadlessTarget>,
        pixels: PixelSize,
        late_acquire: bool,
    ) -> Result<(), Status> {
        let (gpu, generation) = self
            .device
            .as_ref()
            .map(|state| (state.gpu.clone(), state.generation))
            .ok_or(Status::NotReady)?;
        if gpu.is_lost() {
            return Err(Status::DeviceLost);
        }
        check_size(&gpu, pixels)?;
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let recreate = slot
            .as_ref()
            .is_none_or(|target| target.pixels != pixels || target.generation != generation);
        if recreate {
            let texture =
                create_offscreen_texture(&gpu, "impasto offscreen target", pixels, format)?;
            let view = texture.create_view(&Default::default());
            *slot = Some(HeadlessTarget {
                texture,
                view,
                pixels,
                generation,
                revision: None,
            });
        }
        let target = slot.as_mut().ok_or(Status::NotReady)?;
        let frame = self.frame.as_ref().ok_or(Status::NotReady)?;
        let revision = frame.revision;
        let damage = if target.revision == Some(frame.previous_revision)
            && frame.damage.fraction(pixels) <= crate::PARTIAL_REDRAW_MAX_FRACTION
            && frame.gpu_view_requests.is_empty()
        {
            frame.damage.to_u32_clamped(pixels)
        } else {
            None
        };
        // An error can leave the attachment in an unknown state.
        target.revision = None;
        if late_acquire {
            let prepared = self.prepare_surface_frame(format.into(), pixels, damage)?;
            self.submit_surface_frame(&target.view, prepared)?;
        } else {
            self.encode_retained(&target.view, format, pixels, damage)?;
        }
        target.revision = Some(revision);
        Ok(())
    }

    /// Reads tightly packed straight-alpha sRGB RGBA pixels from a persistent offscreen target.
    pub fn read_offscreen_rgba(&self, target: &HeadlessTarget) -> Result<Vec<u8>, Status> {
        let state = self.device.as_ref().ok_or(Status::NotReady)?;
        if state.gpu.is_lost() || state.generation != target.generation {
            return Err(Status::DeviceLost);
        }
        read_rgba(&state.gpu, &target.texture, target.pixels)
    }
}

fn create_offscreen_texture(
    gpu: &Gpu,
    label: &'static str,
    pixels: PixelSize,
    format: wgpu::TextureFormat,
) -> Result<wgpu::Texture, Status> {
    let size = extent([pixels.width, pixels.height]);
    gpu.validation(|| {
        Ok(gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        }))
    })
}

pub(crate) fn read_rgba(
    gpu: &Gpu,
    target: &wgpu::Texture,
    pixels: PixelSize,
) -> Result<Vec<u8>, Status> {
    let size = extent([pixels.width, pixels.height]);
    let row = pixels.width.checked_mul(4).ok_or(Status::BadScene)?;
    let alignment = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let stride = row
        .div_ceil(alignment)
        .checked_mul(alignment)
        .ok_or(Status::BadScene)?;
    let buffer_size = u64::from(stride) * u64::from(pixels.height);
    if buffer_size > gpu.device.limits().max_buffer_size {
        return Err(Status::BadScene);
    }
    let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("impasto readback"),
        size: buffer_size,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut command = gpu.device.create_command_encoder(&Default::default());
    command.copy_texture_to_buffer(
        target.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(stride),
                rows_per_image: None,
            },
        },
        size,
    );
    let submitted = gpu.submit([command.finish()]);
    let (send, receive) = std::sync::mpsc::channel();
    buffer
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |result| {
            let _ = send.send(result);
        });
    let timeout = std::time::Duration::from_secs(5);
    gpu.device
        .poll(wgpu::PollType::Wait {
            submission_index: Some(submitted),
            timeout: Some(timeout),
        })
        .map_err(|_| {
            if gpu.is_lost() {
                Status::DeviceLost
            } else {
                Status::PresentFailed
            }
        })?;
    receive
        .recv_timeout(timeout)
        .map_err(|_| Status::PresentFailed)?
        .map_err(|_| Status::PresentFailed)?;
    let bytes = buffer
        .slice(..)
        .get_mapped_range()
        .map_err(|_| Status::PresentFailed)?;
    let mut output = Vec::with_capacity(row as usize * pixels.height as usize);
    for padded in bytes.chunks_exact(stride as usize) {
        for rgba in padded[..row as usize].as_chunks::<4>().0 {
            if rgba[3] == 255 {
                output.extend_from_slice(rgba);
            } else {
                let color = [
                    srgb_to_linear(rgba[0]),
                    srgb_to_linear(rgba[1]),
                    srgb_to_linear(rgba[2]),
                    f32::from(rgba[3]) / 255.0,
                ];
                output.extend(straight_srgb(color));
            }
        }
    }
    Ok(output)
}

#[expect(
    unsafe_code,
    reason = "wgpu exposes platform surface creation through its unsafe boundary"
)]
unsafe fn create_raw(
    instance: &wgpu::Instance,
    handle: RawSurfaceHandle,
) -> Result<wgpu::Surface<'static>, Status> {
    // SAFETY: callers keep the native window and display alive through the resulting surface.
    unsafe { instance.create_surface_unsafe(handle.into_wgpu()) }.map_err(|error| {
        tracing::warn!(target: "impasto::gpu", %error, "could not create surface");
        Status::SurfaceLost
    })
}

fn preferred_color(
    caps: &wgpu::SurfaceCapabilities,
    preferred: Option<&str>,
) -> Option<(wgpu::TextureFormat, wgpu::SurfaceColorSpace)> {
    use wgpu::{SurfaceColorSpace as Space, SurfaceColorSpaces as Spaces, TextureFormat as Format};
    if preferred == Some("hdr")
        && caps
            .color_spaces(Format::Rgba16Float)
            .contains(Spaces::EXTENDED_SRGB_LINEAR)
    {
        return Some((Format::Rgba16Float, Space::ExtendedSrgbLinear));
    }
    if matches!(preferred, Some("p3" | "hdr")) {
        for format in [
            Format::Bgra8UnormSrgb,
            Format::Rgba8UnormSrgb,
            Format::Bgra8Unorm,
            Format::Rgba8Unorm,
        ] {
            if caps.color_spaces(format).contains(Spaces::DISPLAY_P3) {
                return Some((format, Space::DisplayP3));
            }
        }
    }
    None
}

fn configure(
    gpu: &Gpu,
    device: u64,
    handle: RawSurfaceHandle,
    raw: wgpu::Surface<'static>,
    pixels: PixelSize,
) -> Result<WgpuSurface, Status> {
    let caps = raw.get_capabilities(&gpu.adapter);
    let Some(mut config) = raw.get_default_config(&gpu.adapter, pixels.width, pixels.height) else {
        return Err(Status::NoDevice(gpu.backend));
    };
    if let Some(format) = caps.formats.iter().find(|format| format.is_srgb()) {
        config.format = *format;
    }
    if caps
        .color_spaces(config.format)
        .contains(wgpu::SurfaceColorSpaces::SRGB)
    {
        config.color_space = wgpu::SurfaceColorSpace::Srgb;
    }
    if let Some((format, space)) = preferred_color(
        &caps,
        std::env::var("IMPASTO_SURFACE_COLOR").ok().as_deref(),
    ) {
        config.format = format;
        config.color_space = space;
    }
    let latency = std::env::var("IMPASTO_SURFACE_LATENCY").ok();
    // Android launches from the system runtime and does not inherit the build shell.
    #[cfg(target_os = "android")]
    let build_latency = option_env!("IMPASTO_SURFACE_LATENCY");
    #[cfg(not(target_os = "android"))]
    let build_latency = None;
    config.desired_maximum_frame_latency = latency
        .as_deref()
        .or(build_latency)
        .and_then(|value| value.parse::<u32>().ok())
        .filter(|value| (1..=3).contains(value))
        .unwrap_or(if cfg!(target_os = "macos") { 1 } else { 2 });
    let present = std::env::var("IMPASTO_PRESENT_MODE").ok();
    config.present_mode = present_mode(present.as_deref(), &caps.present_modes);
    resize(gpu, &raw, &mut config, pixels)?;
    tracing::info!(
        target: "impasto::surface", ?present,
        present = ?config.present_mode, alpha = ?config.alpha_mode, format = ?config.format,
        color_space = ?config.color_space, latency = config.desired_maximum_frame_latency,
        "surface configured"
    );
    Ok(WgpuSurface {
        inner: Some(raw),
        handle,
        config,
        device,
        reconfigure: false,
        first_present_since: Some(std::time::Instant::now()),
    })
}

fn present_mode(selected: Option<&str>, available: &[wgpu::PresentMode]) -> wgpu::PresentMode {
    use wgpu::PresentMode as Mode;
    let requested = match selected {
        Some("mailbox") => Mode::Mailbox,
        Some("fifo-relaxed") => Mode::FifoRelaxed,
        _ => Mode::Fifo,
    };
    if available.contains(&requested) {
        requested
    } else {
        Mode::Fifo
    }
}

fn resize_if_needed(gpu: &Gpu, surface: &mut WgpuSurface, pixels: PixelSize) -> Result<(), Status> {
    if surface.reconfigure
        || [surface.config.width, surface.config.height] != [pixels.width, pixels.height]
    {
        let raw = surface.inner.as_ref().ok_or(Status::SurfaceLost)?;
        resize(gpu, raw, &mut surface.config, pixels)?;
        surface.reconfigure = false;
    }
    Ok(())
}

fn resize(
    gpu: &Gpu,
    surface: &wgpu::Surface<'_>,
    config: &mut wgpu::SurfaceConfiguration,
    pixels: PixelSize,
) -> Result<(), Status> {
    check_size(gpu, pixels)?;
    config.width = pixels.width;
    config.height = pixels.height;
    gpu.validation(|| {
        surface.configure(&gpu.device, config);
        Ok(())
    })
}

pub(crate) fn check_size(gpu: &Gpu, pixels: PixelSize) -> Result<(), Status> {
    if !pixels.is_usable() {
        return Err(Status::NotReady);
    }
    if pixels.width.max(pixels.height) > gpu.max_texture_size() {
        return Err(Status::BadScene);
    }
    Ok(())
}
