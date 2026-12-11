//! Owns one wgpu device generation and its submission queue.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use crate::{RasterBackend, RasterOptions, Status, ValidationMode};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum GpuTier {
    Tier0Baseline,
    Tier1Standard,
    Tier2Native,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct GpuCaps {
    pub tier: GpuTier,
    pub adapter_features: wgpu::Features,
    pub downlevel_flags: wgpu::DownlevelFlags,
    pub min_uniform_align: u32,
    pub max_texture_2d: u32,
    pub max_array_layers: u32,
    pub max_buffer_size: u64,
    pub max_storage_binding: u64,
    pub msaa4_srgb: bool,
    pub has_vertex_storage: bool,
    pub has_fragment_storage: bool,
    pub has_compute: bool,
    pub passthrough_shaders: bool,
    pub direct_upload: bool,
    pub paint_storage: bool,
    pub has_timestamp_query: bool,
    pub software: bool,
}

impl GpuCaps {
    fn detect(adapter: &wgpu::Adapter, device: &wgpu::Device) -> Self {
        use wgpu::{DownlevelFlags as D, Features as F, TextureFormatFeatureFlags as T};
        let adapter_features = adapter.features();
        let features = device.features();
        let downlevel_flags = adapter.get_downlevel_capabilities().flags;
        let limits = device.limits();
        // Query the capabilities available to this device without optional format features.
        let srgb =
            wgpu::TextureFormat::Rgba8UnormSrgb.guaranteed_format_features(device.features());
        let mut caps = Self {
            tier: GpuTier::Tier0Baseline,
            adapter_features,
            downlevel_flags,
            min_uniform_align: limits.min_uniform_buffer_offset_alignment,
            max_texture_2d: limits.max_texture_dimension_2d,
            max_array_layers: limits.max_texture_array_layers,
            max_buffer_size: limits.max_buffer_size,
            max_storage_binding: limits.max_storage_buffer_binding_size,
            msaa4_srgb: srgb
                .flags
                .contains(T::MULTISAMPLE_X4 | T::MULTISAMPLE_RESOLVE),
            has_vertex_storage: downlevel_flags.contains(D::VERTEX_STORAGE),
            has_fragment_storage: downlevel_flags.contains(D::FRAGMENT_STORAGE),
            has_compute: downlevel_flags.contains(D::COMPUTE_SHADERS),
            passthrough_shaders: features.contains(F::PASSTHROUGH_SHADERS),
            direct_upload: features.contains(F::MAPPABLE_PRIMARY_BUFFERS),
            paint_storage: downlevel_flags.contains(D::VERTEX_STORAGE | D::FRAGMENT_STORAGE)
                && limits.max_storage_buffers_per_shader_stage > 0
                && limits.max_storage_buffer_binding_size >= crate::pipelines::EXTRA_BYTES as u64,
            has_timestamp_query: features.contains(F::TIMESTAMP_QUERY),
            software: adapter.get_info().device_type == wgpu::DeviceType::Cpu,
        };
        if caps.has_compute
            && caps.has_vertex_storage
            && caps.has_fragment_storage
            && caps.downlevel_flags.contains(D::READ_ONLY_DEPTH_STENCIL)
        {
            caps.tier = if adapter_features.intersects(
                F::IMMEDIATES
                    | F::PIPELINE_CACHE
                    | F::TIMESTAMP_QUERY
                    | F::SHADER_F16
                    | F::TEXTURE_BINDING_ARRAY,
            ) {
                GpuTier::Tier2Native
            } else {
                GpuTier::Tier1Standard
            };
        }
        caps
    }
}

#[derive(Clone)]
pub(crate) struct Gpu {
    pub instance: wgpu::Instance,
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub backend: RasterBackend,
    pub caps: GpuCaps,
    #[cfg(target_os = "android")]
    render_pass_warmed: Arc<AtomicBool>,
    lost: Arc<AtomicBool>,
    oom: Arc<AtomicBool>,
    uncaptured_error: Arc<AtomicBool>,
    validate_frames: bool,
    image_upload: Arc<OnceLock<Option<crate::image_upload::ImageUpload>>>,
    pub(crate) inline_image_pipeline: Arc<OnceLock<Option<wgpu::RenderPipeline>>>,
    pipeline_cache: Option<crate::pipeline_disk_cache::PipelineDiskCache>,
    #[cfg(target_os = "android")]
    pub external_queue: Option<crate::android_vulkan::ExternalQueue>,
    #[cfg(test)]
    submit_count: Arc<std::sync::atomic::AtomicU64>,
}

#[cfg(any(
    test,
    target_os = "android",
    target_os = "linux",
    target_os = "windows"
))]
const VULKAN_1_1: u32 = (1 << 22) | (1 << 12);
#[cfg(any(
    test,
    target_os = "android",
    target_os = "linux",
    target_os = "windows"
))]
const VULKAN_1_2: u32 = (1 << 22) | (2 << 12);

fn instance_flags(
    default_flags: wgpu::InstanceFlags,
    android: bool,
    backend: RasterBackend,
    explicit_debug: bool,
) -> wgpu::InstanceFlags {
    let mut flags = default_flags;
    if android {
        match backend {
            RasterBackend::Vulkan => {
                // Some Android emulator Vulkan drivers crash while naming
                // descriptors through VK_EXT_debug_utils. Keep wgpu validation.
                flags.remove(wgpu::InstanceFlags::DEBUG);
            }
            RasterBackend::Gles if !explicit_debug => {
                // Android 7-10 Adreno/Mali EGL drivers can reject EGL_CONTEXT_OPENGL_DEBUG
                // or fail instance creation when EGL_KHR_debug lacks eglDebugMessageControlKHR.
                flags.remove(wgpu::InstanceFlags::DEBUG | wgpu::InstanceFlags::VALIDATION);
            }
            RasterBackend::Gles | RasterBackend::Metal | RasterBackend::Dx12 => {}
        }
    }
    flags
}

#[cfg(any(
    test,
    target_os = "android",
    target_os = "linux",
    target_os = "windows"
))]
fn passthrough_version_ok(android: bool, instance_api: u32, device_api: u32) -> bool {
    if android {
        instance_api >= VULKAN_1_2 && device_api >= VULKAN_1_2
    } else {
        device_api >= VULKAN_1_1
    }
}

pub(crate) fn vulkan_passthrough_compatible(adapter: &wgpu::Adapter) -> bool {
    #[cfg(any(target_os = "android", target_os = "linux", target_os = "windows"))]
    {
        #[expect(
            unsafe_code,
            reason = "reading cached Vulkan API version from the live HAL adapter"
        )]
        // SAFETY: only reads cached instance and physical-device API version properties
        // from the live Vulkan adapter owned for the duration of this query.
        return unsafe { adapter.as_hal::<wgpu::hal::api::Vulkan>() }.is_some_and(|hal| {
            let instance_api = hal.shared_instance().instance_api_version();
            let device_api = hal.physical_device_capabilities().properties().api_version;
            passthrough_version_ok(cfg!(target_os = "android"), instance_api, device_api)
        });
    }
    #[cfg(not(any(target_os = "android", target_os = "linux", target_os = "windows")))]
    {
        let _ = adapter;
        true
    }
}

impl Gpu {
    pub fn instance(backend: RasterBackend) -> wgpu::Instance {
        let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
        descriptor.backends = backend.backends();
        let explicit_debug = std::env::var("IMPASTO_GPU_VALIDATE").as_deref() == Ok("1")
            || std::env::var("WGPU_DEBUG").as_deref() == Ok("1")
            || std::env::var("WGPU_VALIDATION").as_deref() == Ok("1");
        descriptor.flags = instance_flags(
            descriptor.flags,
            cfg!(target_os = "android"),
            backend,
            explicit_debug,
        );
        wgpu::Instance::new(descriptor)
    }

    pub fn request(
        instance: wgpu::Instance,
        backend: RasterBackend,
        options: RasterOptions,
        surface: Option<&wgpu::Surface<'_>>,
        cache_dir: Option<&std::path::Path>,
    ) -> Result<Self, Status> {
        Self::request_with_mode(instance, backend, options, surface, cache_dir, false)
    }

    pub fn request_with_mode(
        instance: wgpu::Instance,
        backend: RasterBackend,
        options: RasterOptions,
        surface: Option<&wgpu::Surface<'_>>,
        cache_dir: Option<&std::path::Path>,
        safe_mode: bool,
    ) -> Result<Self, Status> {
        let request = wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            compatible_surface: surface,
            force_fallback_adapter: options.force_fallback_adapter,
            ..Default::default()
        };
        let started = Instant::now();
        let adapter = {
            let _trace =
                tracing::debug_span!(target: "impasto::gpu", "gpu_adapter_request").entered();
            pollster::block_on(instance.request_adapter(&request)).map_err(|error| {
                tracing::debug!(target: "impasto::gpu", ?backend, %error, "adapter unavailable");
                Status::NoDevice(backend)
            })?
        };
        let adapter_us = started.elapsed().as_secs_f64() * 1_000_000.0;
        let info = adapter.get_info();
        if cfg!(target_os = "android")
            && backend == RasterBackend::Vulkan
            && info.name.starts_with("Goldfish GFXStream")
            && info.name.contains("SwiftShader")
        {
            // The emulated Vulkan queue crashes in ResourceTracker::on_vkQueueSubmit.
            // Let auto mode try GLES before creating a device on this adapter.
            tracing::warn!(target: "impasto::gpu", device = %info.name, "unsupported emulated Vulkan driver");
            return Err(Status::NoDevice(backend));
        }
        let advertised = adapter.limits();
        let baseline = |defaults: wgpu::Limits| wgpu::Limits {
            max_buffer_size: advertised.max_buffer_size,
            max_texture_array_layers: advertised.max_texture_array_layers,
            max_uniform_buffer_binding_size: advertised.max_uniform_buffer_binding_size,
            ..defaults
                .using_resolution(advertised.clone())
                .using_alignment(advertised.clone())
        };
        let standard = baseline(wgpu::Limits::downlevel_defaults());
        let limits = if standard.check_limits(&advertised) {
            standard
        } else {
            // GLES 3.0 may advertise zero compute and storage limits.
            baseline(wgpu::Limits::downlevel_webgl2_defaults())
        };
        let timestamps = wgpu::Features::TIMESTAMP_QUERY;
        let request_device = |adapter: &wgpu::Adapter, required_features: wgpu::Features| {
            let mut limits = limits.clone();
            if required_features.contains(wgpu::Features::IMMEDIATES) {
                limits.max_immediate_size = advertised.max_immediate_size.min(128);
            }
            let descriptor = wgpu::DeviceDescriptor {
                label: Some("impasto device"),
                required_features,
                required_limits: limits,
                ..Default::default()
            };
            #[cfg(target_os = "android")]
            if backend == RasterBackend::Vulkan
                && !safe_mode
                && let Some(opened) = crate::android_vulkan::open(adapter, &descriptor)
            {
                return opened;
            }
            pollster::block_on(adapter.request_device(&descriptor))
        };
        let support = adapter.features();
        let timing = if options.enable_gpu_timing && support.contains(timestamps) {
            timestamps
        } else {
            wgpu::Features::empty()
        };
        let modern = wgpu::Features::IMMEDIATES | wgpu::Features::SHADER_F16;
        let passthrough = wgpu::Features::PASSTHROUGH_SHADERS;
        let mappable = wgpu::Features::MAPPABLE_PRIMARY_BUFFERS;
        let external_video = wgpu::Features::TEXTURE_FORMAT_NV12;
        let mut requested = timing;
        if !safe_mode {
            requested |= support & modern;
            if cache_dir.is_some() && backend == RasterBackend::Vulkan {
                requested |= support & wgpu::Features::PIPELINE_CACHE;
            }
            let vulkan_passthrough_ok =
                backend != RasterBackend::Vulkan || vulkan_passthrough_compatible(&adapter);
            if info.device_type != wgpu::DeviceType::Cpu
                && matches!(backend, RasterBackend::Metal | RasterBackend::Vulkan)
                && vulkan_passthrough_ok
            {
                requested |= support & passthrough;
            }
            if backend != RasterBackend::Gles && info.device_type == wgpu::DeviceType::IntegratedGpu
            {
                requested |= support & mappable;
            }
            if cfg!(target_os = "android")
                && backend == RasterBackend::Vulkan
                && support.contains(external_video)
            {
                requested |= external_video;
            }
        }
        let mut adapter = adapter;
        let device_started = Instant::now();
        let result = loop {
            let result = {
                let _trace =
                    tracing::debug_span!(target: "impasto::gpu", "gpu_device_request").entered();
                request_device(&adapter, requested)
            };
            if result.is_ok() || requested.is_empty() {
                break result;
            }
            tracing::warn!(target: "impasto::gpu", ?backend, ?requested, "retrying with fewer device features");
            if requested.contains(passthrough) {
                requested.remove(passthrough);
            } else if requested.contains(mappable) {
                requested.remove(mappable);
            } else if requested.contains(external_video) {
                requested.remove(external_video);
            } else if requested.intersects(modern) {
                requested.remove(modern);
            } else {
                requested = wgpu::Features::empty();
            }
            adapter = pollster::block_on(instance.request_adapter(&request))
                .map_err(|_| Status::NoDevice(backend))?;
            requested &= adapter.features();
        };
        let (device, queue) = result.map_err(|error| {
            tracing::warn!(target: "impasto::gpu", ?backend, %error, "device request failed");
            Status::NoDevice(backend)
        })?;
        let device_us = device_started.elapsed().as_secs_f64() * 1_000_000.0;
        let lost = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&lost);
        device.set_device_lost_callback(move |reason, message| {
            flag.store(true, Ordering::Release);
            tracing::warn!(target: "impasto::gpu", ?reason, %message, "device lost");
        });
        let oom = Arc::new(AtomicBool::new(false));
        let uncaptured_error = Arc::new(AtomicBool::new(false));
        let memory = Arc::clone(&oom);
        let invalid = Arc::clone(&uncaptured_error);
        device.on_uncaptured_error(Arc::new(move |error| match error {
            wgpu::Error::OutOfMemory { .. } => {
                memory.store(true, Ordering::Release);
                tracing::warn!(target: "impasto::gpu", %error, "graphics memory exhausted");
            }
            _ => {
                invalid.store(true, Ordering::Release);
                tracing::error!(target: "impasto::gpu", %error, "wgpu error");
            }
        }));
        let caps = GpuCaps::detect(&adapter, &device);
        tracing::info!(target: "impasto::gpu", ?backend, device = %info.name,
            tier = ?caps.tier, caps.min_uniform_align, caps.max_texture_2d,
            caps.max_array_layers, caps.msaa4_srgb, adapter_us, device_us,
            supported = ?caps.adapter_features, enabled = ?device.features(), "graphics device ready");
        let pipeline_cache = if safe_mode {
            None
        } else {
            cache_dir.and_then(|dir| {
                crate::pipeline_disk_cache::PipelineDiskCache::open(&device, &adapter, dir)
            })
        };
        #[cfg(target_os = "android")]
        let external_queue = crate::android_vulkan::ExternalQueue::new(&device, &adapter);
        Ok(Self {
            #[cfg(target_os = "android")]
            render_pass_warmed: Arc::default(),
            #[cfg(target_os = "android")]
            external_queue,
            #[cfg(test)]
            submit_count: Arc::default(),
            pipeline_cache,
            instance,
            adapter,
            device,
            queue,
            backend,
            caps,
            lost,
            oom,
            uncaptured_error,
            image_upload: Arc::default(),
            inline_image_pipeline: Arc::default(),
            validate_frames: match options.validation {
                ValidationMode::Auto => {
                    cfg!(test) || std::env::var("IMPASTO_GPU_VALIDATE").as_deref() == Ok("1")
                }
                ValidationMode::Strict => true,
                ValidationMode::AsyncOnly => false,
            },
        })
    }

    #[cfg(target_os = "android")]
    pub fn warm_render_pass(&self, surface: wgpu::TextureFormat) {
        if self.backend != RasterBackend::Vulkan
            || self.render_pass_warmed.swap(true, Ordering::Relaxed)
        {
            return;
        }
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let srgb = wgpu::TextureFormat::Rgba8UnormSrgb;
        for format in std::iter::once(srgb).chain((surface != srgb).then_some(surface)) {
            let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("impasto render pass prewarm"),
                size: crate::compositor::extent([1, 1]),
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            });
            let view = texture.create_view(&Default::default());
            drop(encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            }));
        }
        self.submit([encoder.finish()]);
    }

    pub fn submit(
        &self,
        commands: impl IntoIterator<Item = wgpu::CommandBuffer>,
    ) -> wgpu::SubmissionIndex {
        #[cfg(target_os = "android")]
        let _guard = self
            .external_queue
            .as_ref()
            .map(crate::android_vulkan::ExternalQueue::lock);
        #[cfg(test)]
        self.submit_count.fetch_add(1, Ordering::Relaxed);
        self.queue.submit(commands)
    }

    #[cfg(test)]
    pub fn submit_count(&self) -> u64 {
        self.submit_count.load(Ordering::Relaxed)
    }

    #[cfg(test)]
    pub fn force_device_lost(&self) {
        self.lost.store(true, Ordering::Release);
    }

    pub fn present(&self, texture: wgpu::SurfaceTexture) {
        #[cfg(target_os = "android")]
        let _guard = self
            .external_queue
            .as_ref()
            .map(crate::android_vulkan::ExternalQueue::lock);
        self.queue.present(texture);
    }

    pub fn pipeline_cache(&self) -> Option<&wgpu::PipelineCache> {
        self.pipeline_cache.as_ref().map(|cache| &cache.cache)
    }

    pub fn pipelines_updated(&self) {
        if let Some(cache) = &self.pipeline_cache {
            cache.updated();
        }
    }

    pub fn flush_pipeline_cache(&self) {
        if let Some(cache) = &self.pipeline_cache {
            cache.flush_async();
        }
    }

    pub fn effect_immediates(&self) -> bool {
        self.device.features().contains(wgpu::Features::IMMEDIATES)
            && self.device.limits().max_immediate_size >= crate::pipelines::ParamsUniform::BYTE_LEN
    }

    pub fn image_upload(&self) -> Option<&crate::image_upload::ImageUpload> {
        self.image_upload
            .get_or_init(|| {
                self.validation(|| Ok(crate::image_upload::ImageUpload::new(self)))
                    .ok()
            })
            .as_ref()
    }

    pub fn is_lost(&self) -> bool {
        self.lost.load(Ordering::Acquire)
    }

    pub fn max_texture_size(&self) -> u32 {
        self.caps.max_texture_2d
    }

    pub fn check_async_health(&self) -> Result<(), Status> {
        if self.is_lost() {
            Err(Status::DeviceLost)
        } else if self.oom.swap(false, Ordering::AcqRel) {
            Err(Status::OutOfMemory)
        } else if self.uncaptured_error.swap(false, Ordering::AcqRel) {
            Err(Status::PresentFailed)
        } else {
            Ok(())
        }
    }

    pub fn hot_validation<T>(
        &self,
        operation: impl FnOnce() -> Result<T, Status>,
    ) -> Result<T, Status> {
        self.check_async_health()?;
        let result = if self.validate_frames {
            self.validation(operation)
        } else {
            operation()
        };
        if self.validate_frames || result.is_err() {
            let _ = self.device.poll(wgpu::PollType::Poll);
        }
        self.check_async_health()?;
        result
    }

    /// Upload factories can run on IO threads. Leave device-wide asynchronous
    /// errors pending for the owning raster queue, which handles recovery.
    pub fn upload_validation<T>(
        &self,
        operation: impl FnOnce() -> Result<T, Status>,
    ) -> Result<T, Status> {
        if self.validate_frames {
            return self.validation(operation);
        }
        if self.is_lost() {
            return Err(Status::DeviceLost);
        }
        let value = operation()?;
        if self.is_lost() {
            return Err(Status::DeviceLost);
        }
        Ok(value)
    }

    pub fn validation<T>(
        &self,
        operation: impl FnOnce() -> Result<T, Status>,
    ) -> Result<T, Status> {
        if self.is_lost() {
            return Err(Status::DeviceLost);
        }
        // wgpu's std feature keeps error scopes per thread; locking here deadlocks pipeline warmers.
        let memory = self.device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let internal = self.device.push_error_scope(wgpu::ErrorFilter::Internal);
        let validation = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let result = operation();
        let invalid = pollster::block_on(validation.pop());
        let internal = pollster::block_on(internal.pop());
        let exhausted = pollster::block_on(memory.pop());
        if result.is_err() || invalid.is_some() || internal.is_some() || exhausted.is_some() {
            // Encoding can fail before submit advances pending device callbacks.
            let _ = self.device.poll(wgpu::PollType::Poll);
        }
        if self.is_lost() {
            return Err(Status::DeviceLost);
        }
        if let Some(error) = exhausted {
            tracing::warn!(target: "impasto::gpu", %error, "graphics memory exhausted");
            return Err(Status::OutOfMemory);
        }
        if let Some(error) = invalid.or(internal) {
            tracing::error!(target: "impasto::gpu", %error, "invalid render operation");
            return Err(Status::PresentFailed);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_validation_scopes_are_isolated_across_threads() {
        let Some(raster) = crate::tests::headless(crate::FontLibrary::new()) else {
            return;
        };
        let gpu = &raster.device.as_ref().unwrap().gpu;
        let (entered, wait) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel();
        let timeout = std::time::Duration::from_secs(5);
        std::thread::scope(|scope| {
            let worker = scope.spawn(move || {
                gpu.validation(|| {
                    entered.send(()).unwrap();
                    released.recv_timeout(timeout).unwrap();
                    let _invalid = gpu.device.create_buffer(&wgpu::BufferDescriptor {
                        label: None,
                        size: 4,
                        usage: wgpu::BufferUsages::empty(),
                        mapped_at_creation: false,
                    });
                    Ok(())
                })
            });
            wait.recv_timeout(timeout).unwrap();
            assert!(gpu.validation(|| Ok(())).is_ok());
            release.send(()).unwrap();
            assert!(matches!(worker.join().unwrap(), Err(Status::PresentFailed)));
        });
    }

    #[test]
    fn android_gles_strips_debug_and_validation_unless_explicit() {
        let base = wgpu::InstanceFlags::DEBUG
            | wgpu::InstanceFlags::VALIDATION
            | wgpu::InstanceFlags::VALIDATION_INDIRECT_CALL;

        let default_gles = instance_flags(base, true, RasterBackend::Gles, false);
        assert!(!default_gles.contains(wgpu::InstanceFlags::DEBUG));
        assert!(!default_gles.contains(wgpu::InstanceFlags::VALIDATION));
        assert!(default_gles.contains(wgpu::InstanceFlags::VALIDATION_INDIRECT_CALL));

        let explicit_gles = instance_flags(base, true, RasterBackend::Gles, true);
        assert_eq!(explicit_gles, base);

        let vulkan = instance_flags(base, true, RasterBackend::Vulkan, false);
        assert!(!vulkan.contains(wgpu::InstanceFlags::DEBUG));
        assert!(vulkan.contains(wgpu::InstanceFlags::VALIDATION));

        let desktop = instance_flags(base, false, RasterBackend::Gles, false);
        assert_eq!(desktop, base);
    }

    #[test]
    fn android_vulkan_passthrough_requires_vulkan_1_2() {
        assert!(!passthrough_version_ok(true, VULKAN_1_1, VULKAN_1_1));
        assert!(!passthrough_version_ok(true, VULKAN_1_2, VULKAN_1_1));
        assert!(!passthrough_version_ok(true, VULKAN_1_1, VULKAN_1_2));
        assert!(passthrough_version_ok(true, VULKAN_1_2, VULKAN_1_2));

        assert!(passthrough_version_ok(false, VULKAN_1_1, VULKAN_1_1));
        assert!(!passthrough_version_ok(false, VULKAN_1_1, 1 << 22));
    }
}
