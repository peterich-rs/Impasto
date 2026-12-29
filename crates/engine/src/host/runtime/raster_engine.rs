//! Graphics state and raster work, owned by the configured raster queue.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use crate::session::{FrameTime, ImageLoadStatus};

use super::{Installed, elapsed_ms, lock};
use crate::host::TaskRunner;
use crate::host::command::{SurfaceId, SurfaceTarget};
use crate::host::diagnostics::telemetry::{ScheduleTiming, mono_ns};
use crate::host::diagnostics::{CaptureFrame, DiagnosticsStore};
use crate::host::error::BootError;
use crate::host::images::{self, ImageCache, ImageHandle, ImageLoader, ImageReady};
use crate::host::scheduler::{FrameStep, Gpu};
use crate::host::surface::{
    Changed, Destroyed, OpenRetry, PendingMetrics, Ready, SurfaceLifecycle,
};
use crate::host::task_runner::ThreadBound;
use crate::host::timing::FrameTiming;

mod frame;

use frame::render_layers;

pub(super) struct RasterEngineConfig {
    pub(super) aliases: Arc<Mutex<images::AliasIndex>>,
    pub(super) raster: Rc<RefCell<crate::raster::Rasterizer>>,
    pub(super) surfaces: SurfaceLifecycle,
    pub(super) open_surface: crate::host::OpenSurface,
    pub(super) load_image: ImageLoader,
    pub(super) upload: Arc<Mutex<Option<crate::raster::TextureFactory>>>,
    pub(super) clock: Arc<dyn TaskRunner>,
    pub(super) busy: Arc<crate::host::watchdog::Busy>,
    pub(super) performance_hint: Option<Arc<dyn crate::host::FramePerformanceHint>>,
}

pub(super) enum SurfaceOpenResult {
    Stale,
    Opened {
        replaced: Option<SurfaceId>,
        open_ms: f64,
    },
    Retry(OpenRetry),
    Failed(crate::raster::Status),
}

pub(super) struct RasterEngine {
    aliases: Arc<Mutex<images::AliasIndex>>,
    alias_guards: HashMap<Arc<str>, Option<Arc<dyn std::any::Any + Send + Sync>>>,
    raster: Rc<RefCell<crate::raster::Rasterizer>>,
    external_gpu: HashMap<String, images::ExternalGpuFrame>,
    surfaces: SurfaceLifecycle,
    open_surface: crate::host::OpenSurface,
    installed: Option<Installed>,
    needs_present: bool,
    images: ImageCache,
    load_image: ImageLoader,
    upload: Arc<Mutex<Option<crate::raster::TextureFactory>>>,
    present_failures: u32,
    device_recoveries: u8,
    gpu: Gpu,
    last_step: Option<(FrameStep, Gpu)>,
    frame_retry_at: Option<i64>,
    resource_retry_delay_ms: Option<i64>,
    clock: Arc<dyn TaskRunner>,
    busy: Arc<crate::host::watchdog::Busy>,
    performance_hint: Option<Arc<dyn crate::host::FramePerformanceHint>>,
}

impl RasterEngine {
    pub(super) fn new(config: RasterEngineConfig) -> Self {
        Self {
            aliases: config.aliases,
            alias_guards: HashMap::new(),
            raster: config.raster,
            external_gpu: HashMap::new(),
            surfaces: config.surfaces,
            open_surface: config.open_surface,
            installed: None,
            needs_present: false,
            images: ImageCache::new(),
            load_image: config.load_image,
            upload: config.upload,
            present_failures: 0,
            device_recoveries: 0,
            gpu: Gpu::Live,
            last_step: None,
            frame_retry_at: None,
            resource_retry_delay_ms: None,
            clock: config.clock,
            busy: config.busy,
            performance_hint: config.performance_hint,
        }
    }

    pub(super) fn gpu(&self) -> Gpu {
        self.gpu
    }

    pub(super) fn is_gpu_live(&self) -> bool {
        self.gpu == Gpu::Live
    }

    pub(super) fn is_gpu_flush(&self) -> bool {
        self.gpu == Gpu::Flush
    }

    /// Releases GPU caches and refuses acquire until a later submit rebuilds them.
    pub(super) fn flush_gpu(&mut self) {
        self.raster.borrow_mut().trim();
        self.installed = None;
        self.gpu = Gpu::Flush;
        self.needs_present = false;
        self.present_failures = 0;
        self.frame_retry_at = None;
    }

    pub(super) fn resume_gpu_after_submit(&mut self) {
        if self.gpu == Gpu::Flush {
            self.gpu = Gpu::Live;
            tracing::info!(target: "impasto::render::gpu", reason = "resume", "gpu live");
        }
    }

    pub(super) fn mark_gpu_dead(&mut self) {
        self.gpu = Gpu::Dead;
    }

    pub(super) fn can_present_compositor(&self) -> bool {
        self.gpu == Gpu::Live && self.surfaces.is_open() && self.installed.is_some()
    }

    pub(super) fn clear_installed_scene(&mut self) {
        self.installed = None;
    }

    #[cfg(debug_assertions)]
    pub(super) fn invalidate_pictures(&mut self) {
        self.raster.borrow_mut().invalidate_pictures();
        self.installed = None;
    }

    pub(super) fn mark_needs_present(&mut self) {
        self.needs_present = true;
    }

    pub(super) fn invalidate_present(&mut self) {
        self.needs_present = true;
        self.frame_retry_at = None;
    }

    pub(super) fn resume_and_rearm_surface(&mut self) -> bool {
        self.needs_present = true;
        self.present_failures = 0;
        self.frame_retry_at = None;
        self.surfaces.rearm_pending()
    }

    pub(super) fn persist_pipeline_cache(&mut self) {
        self.raster.borrow_mut().persist_pipeline_cache();
    }

    pub(super) fn set_retirement_wakeup(&self, wakeup: Option<Arc<dyn Fn() + Send + Sync>>) {
        self.raster.borrow_mut().set_retirement_wakeup(wakeup);
    }

    pub(super) fn poll_retired_leases(&mut self) {
        let busy = Arc::clone(&self.busy);
        let _guard = busy.enter_guard("poll_retired_leases");
        let _ = self.raster.borrow_mut().poll_retired_leases();
    }

    pub(super) fn note_external_rejection(&mut self) {
        self.raster.borrow_mut().note_external_rejection();
    }

    pub(super) fn tick_compositor_window(&self, epoch: u64, target_ms: f64) -> Option<u64> {
        self.raster
            .borrow_mut()
            .tick_compositor_window(epoch, target_ms)
    }

    pub(super) fn tick_compositor_tracks(&self, epoch: u64, target_ms: f64) -> Option<u64> {
        self.raster
            .borrow_mut()
            .tick_compositor_tracks(epoch, target_ms)
    }

    pub(super) fn export_shown_compositor_state_into(
        &self,
        out: &mut crate::scene::CompositorSnapshot,
    ) {
        self.raster.borrow().export_shown_compositor_state_into(out);
    }

    pub(super) fn retire_surface(&mut self, id: SurfaceId) -> bool {
        let busy = Arc::clone(&self.busy);
        let _guard = busy.enter_guard("surface_retire");
        self.surfaces.drop_pending(id);
        if self.surfaces.destroyed(id, &mut self.raster.borrow_mut()) == Destroyed::Dropped {
            self.installed = None;
            self.needs_present = crate::host::scheduler::surface_lost().needs_present;
            self.frame_retry_at = None;
            true
        } else {
            false
        }
    }

    pub(super) fn take_prior_surface_attempts(&mut self, id: SurfaceId) -> u32 {
        self.surfaces.take_prior_attempts(id)
    }

    pub(super) fn take_pending_surface_attempt(&mut self) -> Option<(SurfaceTarget, u32)> {
        self.surfaces.take_attempt()
    }

    pub(super) fn open_surface_target(
        &mut self,
        target: SurfaceTarget,
        attempts: u32,
    ) -> SurfaceOpenResult {
        let busy = Arc::clone(&self.busy);
        let _guard = busy.enter_guard("surface_open");
        let id = target.id;
        let kept = SurfaceTarget {
            id,
            metrics: target.metrics,
            pixels: target.pixels,
            layer: target.layer,
        };
        let mut raster = self.raster.borrow_mut();
        let _span = tracing::info_span!(
            target: "impasto::render::surface",
            "surface_open",
            surface = id.0,
            attempts
        )
        .entered();
        let open_started = Instant::now();
        match self
            .surfaces
            .ready(target, &mut raster, self.open_surface.as_mut())
        {
            Ready::Opened { replaced, .. } => {
                let open_ms = elapsed_ms(open_started);
                for frame in self.external_gpu.values_mut() {
                    if frame.image.is_none() {
                        frame.import(&mut raster);
                    }
                }
                *lock(&self.upload) = raster.texture_factory();
                self.needs_present = true;
                self.installed = None;
                SurfaceOpenResult::Opened { replaced, open_ms }
            }
            Ready::Failed(
                crate::raster::Status::NotReady
                | crate::raster::Status::SurfaceLost
                | crate::raster::Status::AcquireMiss,
            ) => SurfaceOpenResult::Retry(self.surfaces.fail_attempt(kept, attempts)),
            Ready::Failed(status) => SurfaceOpenResult::Failed(status),
            Ready::Stale => SurfaceOpenResult::Stale,
        }
    }

    pub(super) fn change_surface(
        &mut self,
        id: SurfaceId,
        metrics: crate::session::Metrics,
        pixels: crate::raster::PixelSize,
    ) -> (Changed, PendingMetrics) {
        let changed = self.surfaces.changed(id, metrics, pixels);
        let pending = if let Changed::Staged { resized } = changed {
            self.needs_present |= resized;
            PendingMetrics::Absent
        } else {
            self.surfaces.retarget(id, metrics, pixels)
        };
        (changed, pending)
    }

    pub(super) fn set_image_layout_targets(
        &mut self,
        extents: HashMap<Arc<str>, [f32; 2]>,
        scale: f32,
    ) {
        self.images.set_layout_targets(extents, scale);
    }

    pub(super) fn clear_inactive_memory_images(&mut self) {
        let sources = self.images.clear_inactive_memory_sources();
        let mut raster = self.raster.borrow_mut();
        for source in sources {
            raster.forget_texture(&source);
        }
    }

    pub(super) fn trim_images_and_aliases(&mut self) {
        self.images.trim();
        *lock(&self.aliases) = Default::default();
        self.alias_guards.clear();
    }

    pub(super) fn reload_image_scheme(&mut self, scheme: &str) {
        let sources = self.images.reload_scheme(scheme);
        for source in sources {
            self.raster.borrow_mut().forget_texture(&source);
        }
        self.alias_guards.retain(|uri, _| {
            if !uri
                .split_once(':')
                .is_some_and(|(s, _)| s.eq_ignore_ascii_case(scheme))
            {
                return true;
            }
            lock(&self.aliases).remove(uri);
            self.raster.borrow_mut().forget_texture(uri);
            false
        });
        self.installed = None;
    }

    pub(super) fn bind_image_alias(
        &mut self,
        source: Arc<str>,
        target: Arc<str>,
        generation: u64,
        keep_alive: Option<Arc<dyn std::any::Any + Send + Sync>>,
    ) -> bool {
        if !self.images.retire(&source, generation) {
            return false;
        }
        self.images.reload(&source);
        self.raster.borrow_mut().forget_texture(&source);
        lock(&self.aliases).bind(Arc::clone(&source), target);
        self.alias_guards.insert(source, keep_alive);
        self.installed = None;
        true
    }

    /// Unified Raster-thread materializer called by ALL THREE insertion paths:
    /// `apply_image_ready`, `apply_prefetched_image`, and `replace_animated_frame`.
    ///
    /// Imports pending native hardware buffers (such as OHOS DMA `OH_NativeBuffer`) directly
    /// via Vulkan external memory, falling back to `read_rgba_fallback` CPU readback when
    /// external import is unavailable or returns `Ok(None)`.
    fn materialize_hardware_image(&mut self, handle: &mut ImageHandle) {
        let Some(hw) = handle.hardware.take() else {
            return;
        };
        if handle.gpu.is_some() {
            return;
        }
        #[cfg(any(target_os = "android", target_env = "ohos"))]
        {
            let mut raster = self.raster.borrow_mut();
            let hw_lease = Arc::clone(&hw);
            #[expect(
                unsafe_code,
                reason = "importing retained platform DMA hardware image buffer into Vulkan external memory"
            )]
            // SAFETY: `hw_lease` keeps the underlying native hardware buffer alive until
            // GPU retirement invokes the release closure.
            let imported = unsafe {
                raster.import_hardware_buffer_with_alpha(
                    hw.handle(),
                    None,
                    hw.size(),
                    hw.alpha_type(),
                    move || drop(hw_lease),
                )
            };
            match imported {
                Ok(Some(mut gpu)) => {
                    gpu.geometry = handle.geometry;
                    gpu.set_original_size(handle.original_size);
                    raster.note_external_upload(std::mem::take(&mut gpu.upload));
                    handle.gpu = Some(embedder::GpuImageBox::new(gpu));
                    handle.pixels = Arc::from([]);
                    return;
                }
                Ok(None) => {}
                Err(status) => {
                    tracing::debug!(
                        target: "impasto::render::image",
                        %status,
                        source = %images::source_log(&handle.source),
                        "hardware image import failed; falling back to CPU pixels"
                    );
                }
            }
        }
        if let Some(rgba) = hw.read_rgba_fallback() {
            let expected = usize::try_from(
                u64::from(handle.size[0])
                    .saturating_mul(u64::from(handle.size[1]))
                    .saturating_mul(4),
            )
            .unwrap_or(0);
            if expected > 0 && rgba.len() == expected {
                let bytes = rgba.len() as u64;
                handle.pixels = Arc::from(rgba);
                self.raster
                    .borrow_mut()
                    .note_external_upload(crate::raster::ImageUploadStats {
                        external_cpu_readback: 1,
                        source_bytes: bytes,
                        resident_bytes: bytes,
                        ..Default::default()
                    });
                return;
            }
        }
        self.raster.borrow_mut().note_external_rejection();
    }

    pub(super) fn apply_image_ready(&mut self, mut ready: ImageReady, decoded: bool) {
        let request_id = match &ready {
            ImageReady::Decoded(handle) => handle.generation,
            ImageReady::Aliased { generation, .. }
            | ImageReady::Missing { generation, .. }
            | ImageReady::Failed { generation, .. } => *generation,
        };
        tracing::event!(
            name: "image_cache_apply",
            target: "impasto::io",
            tracing::Level::DEBUG,
            trace_event = true,
            queue = "raster",
            request_id
        );
        if decoded
            && let ImageReady::Decoded(handle) = &mut ready
            && self.images.accepts(&handle.source, handle.generation)
        {
            self.materialize_hardware_image(handle);
            if handle.gpu.is_none() {
                self.raster.borrow_mut().forget_texture(&handle.source);
            }
            self.installed = None;
        }
        if let Some(message) = self.images.apply(ready) {
            tracing::error!(target: "impasto::render::image", "{message}");
        }
    }

    pub(super) fn apply_prefetched_image(&mut self, bucket: u8, mut handle: ImageHandle) {
        self.materialize_hardware_image(&mut handle);
        self.images.apply_prefetched(bucket, handle);
    }

    pub(super) fn replace_animated_frame(
        &mut self,
        bucket: u8,
        mut handle: ImageHandle,
        source: &str,
    ) {
        self.materialize_hardware_image(&mut handle);
        let forget = handle.gpu.is_none();
        if self.images.replace_animated_frame(bucket, handle) {
            if forget {
                self.raster.borrow_mut().forget_texture(source);
            }
            self.installed = None;
        }
    }

    pub(super) fn update_external_geometry(
        &mut self,
        source: &str,
        geometry: embedder::plugin::FrameGeometry,
        used: bool,
    ) {
        if let Some(frame) = self.external_gpu.get_mut(source) {
            frame.geometry_override = Some(geometry);
            if let Some(image) = &mut frame.image {
                image.set_geometry(geometry);
            }
            if used {
                self.installed = None;
            }
        }
    }

    pub(super) fn set_external_gpu_texture(
        &mut self,
        source: String,
        import: Option<crate::host::ImportExternalFrame>,
        used: bool,
    ) {
        if let Some(import) = import {
            let mut frame = images::ExternalGpuFrame {
                import,
                image: None,
                geometry_override: None,
            };
            frame.import(&mut self.raster.borrow_mut());
            if frame.image.is_none() && self.raster.borrow().texture_factory().is_some() {
                return;
            }
            self.external_gpu.insert(source, frame);
        } else {
            self.external_gpu.remove(&source);
            let aliases = lock(&self.aliases).sources_snapshot(&source);
            let mut raster = self.raster.borrow_mut();
            raster.forget_texture(&source);
            for alias in &aliases {
                raster.forget_texture(alias);
            }
        }
        if used {
            self.installed = None;
        }
    }

    pub(super) fn reload_image(&mut self, source: &str) {
        lock(&self.aliases).remove(source);
        self.alias_guards.remove(source);
        self.images.reload(source);
        self.raster.borrow_mut().forget_texture(source);
        self.installed = None;
    }

    #[cfg(test)]
    pub(super) fn surface_is_open(&self) -> bool {
        self.surfaces.is_open()
    }

    #[cfg(test)]
    pub(super) fn has_installed_scene(&self) -> bool {
        self.installed.is_some()
    }

    #[cfg(test)]
    pub(super) fn set_installed_scale(&mut self, scale: f32) {
        self.installed = Some(Installed { scale });
    }

    #[cfg(test)]
    pub(super) fn needs_present(&self) -> bool {
        self.needs_present
    }

    #[cfg(test)]
    pub(super) fn set_needs_present(&mut self, needs_present: bool) {
        self.needs_present = needs_present;
    }

    #[cfg(test)]
    pub(super) fn present_failures(&self) -> u32 {
        self.present_failures
    }

    #[cfg(test)]
    pub(super) fn set_present_failures(&mut self, failures: u32) {
        self.present_failures = failures;
    }

    #[cfg(test)]
    pub(super) fn frame_retry_at(&self) -> Option<i64> {
        self.frame_retry_at
    }

    #[cfg(test)]
    pub(super) fn set_gpu(&mut self, gpu: Gpu) {
        self.gpu = gpu;
    }

    #[cfg(test)]
    pub(super) fn set_open_surface(&mut self, open_surface: crate::host::OpenSurface) {
        self.open_surface = open_surface;
    }

    #[cfg(test)]
    pub(super) fn set_clock(&mut self, clock: Arc<dyn TaskRunner>) {
        self.clock = clock;
    }

    #[cfg(test)]
    pub(super) fn set_performance_hint(
        &mut self,
        hint: Option<Arc<dyn crate::host::FramePerformanceHint>>,
    ) {
        self.performance_hint = hint;
    }

    #[cfg(test)]
    pub(super) fn fail_surface_attempt(&mut self, target: SurfaceTarget, attempts: u32) {
        self.surfaces.fail_attempt(target, attempts);
    }

    #[cfg(test)]
    pub(super) fn raster_borrow(&self) -> std::cell::Ref<'_, crate::raster::Rasterizer> {
        self.raster.borrow()
    }

    #[cfg(test)]
    pub(super) fn raster_borrow_mut(&self) -> std::cell::RefMut<'_, crate::raster::Rasterizer> {
        self.raster.borrow_mut()
    }

    #[cfg(test)]
    pub(super) fn request_image(
        &mut self,
        source: &str,
        bucket: u8,
    ) -> Option<images::ImageRequest> {
        self.images.request(source, bucket)
    }

    #[cfg(test)]
    pub(super) fn apply_image_for_test(&mut self, ready: ImageReady) -> Option<String> {
        self.images.apply(ready)
    }

    #[cfg(test)]
    pub(super) fn contains_image(&self, source: &str, bucket: u8) -> bool {
        self.images.contains(source, bucket)
    }

    #[cfg(test)]
    pub(super) fn has_external_gpu(&self, target: &str) -> bool {
        self.external_gpu.contains_key(target)
    }

    #[cfg(test)]
    pub(super) fn alias_target(&self, source: &str) -> Option<Arc<str>> {
        lock(&self.aliases).target(source).map(Arc::from)
    }
}

impl Drop for RasterEngine {
    fn drop(&mut self) {
        self.external_gpu.clear();
        self.alias_guards.clear();
        self.images = ImageCache::new();
        self.surfaces.clear(&mut self.raster.borrow_mut());
        let _ = self.raster.borrow_mut().poll_retired_leases();
        *lock(&self.upload) = None;
    }
}

pub(super) enum RasterPort {
    Local(Box<RasterEngine>),
    Remote(Arc<ThreadBound<RasterEngine>>),
}

impl RasterPort {
    pub(super) fn with<R: Send + 'static>(
        &mut self,
        work: impl FnOnce(&mut RasterEngine) -> R + Send + 'static,
    ) -> Result<R, BootError> {
        match self {
            Self::Local(raster) => Ok(work(raster)),
            Self::Remote(slot) => {
                let slot = Arc::clone(slot);
                let (reply, response) = mpsc::sync_channel(1);
                Arc::clone(slot.runner()).post(Box::new(move || {
                    if let Some(result) = slot.with(work) {
                        let _ = reply.send(result);
                    }
                }));
                response.recv().map_err(|_| BootError::Panicked)
            }
        }
    }

    pub(super) fn post(&mut self, work: impl FnOnce(&mut RasterEngine) + Send + 'static) {
        match self {
            Self::Local(raster) => work(raster),
            Self::Remote(slot) => {
                let slot = Arc::clone(slot);
                Arc::clone(slot.runner()).post(Box::new(move || {
                    slot.with(work);
                }));
            }
        }
    }

    pub(super) fn retire(&mut self) {
        if let Self::Remote(slot) = self {
            let slot = Arc::clone(slot);
            let (reply, response) = mpsc::sync_channel(1);
            Arc::clone(slot.runner()).post(Box::new(move || {
                slot.clear();
                let _ = reply.send(());
            }));
            let _ = response.recv();
        }
    }

    #[cfg(test)]
    pub(super) fn local(&mut self) -> &mut RasterEngine {
        match self {
            Self::Local(raster) => raster,
            Self::Remote(_) => panic!("test uses a local raster"),
        }
    }
}

pub(super) struct FrameSubmission {
    pub(super) capture_frame: Option<CaptureFrame>,
    pub(super) sample_gpu: bool,
    pub(super) revision: u64,
    pub(super) surface: Option<SurfaceId>,
    pub(super) interaction: Option<u64>,
    pub(super) number: u64,
    pub(super) time: FrameTime,
    pub(super) frame_started: Instant,
    pub(super) ui_work: Duration,
    pub(super) input_received_ns: Option<u64>,
    pub(super) schedule: Option<ScheduleTiming>,
    pub(super) telemetry: Option<Arc<DiagnosticsStore>>,
    pub(super) runtime_sample: Option<crate::session::RuntimeSample>,
    pub(super) session_ms: f64,
    pub(super) gesture_ms: f64,
    pub(super) phases: crate::session::FramePhases,
    pub(super) layout_report: Option<String>,
    pub(super) measure: crate::raster::ShapeStats,
    pub(super) scale: f32,
    pub(super) paused: bool,
    pub(super) again: bool,
    pub(super) tree: Option<Arc<crate::scene::LayerTree>>,
    pub(super) scene_delta: Option<crate::scene::SceneDelta>,
    pub(super) requirements: Arc<[(Arc<str>, bool)]>,
    pub(super) image_observations: Vec<crate::session::ImageObservation>,
    pub(super) platform_views: Arc<[crate::scene::PlatformViewPlacement]>,
    pub(super) placements_changed: bool,
    pub(super) window_drag_regions: Arc<[crate::scene::WindowDragRegion]>,
    pub(super) drag_regions_changed: bool,
    pub(super) layers_changed: bool,
    pub(super) reloads: Vec<String>,
    pub(super) census: Option<Arc<crate::semantics::ImageCensus>>,
    pub(super) compositor_epoch: Option<u64>,
    pub(super) compositor_frame: bool,
    pub(super) animated_effects: bool,
    pub(super) gpu_views: bool,
}

pub(super) struct RasterOutput {
    pub(super) again: bool,
    pub(super) stop: bool,
    pub(super) shown: bool,
    pub(super) timing: Option<FrameTiming>,
    pub(super) renderer_work: bool,
}

impl RasterOutput {
    fn finish(again: bool) -> Self {
        Self {
            again,
            stop: false,
            shown: false,
            timing: None,
            renderer_work: false,
        }
    }
}

pub(super) struct RasterCompletion {
    pub(super) submission: FrameSubmission,
    pub(super) output: RasterOutput,
    pub(super) surface: Option<SurfaceId>,
    pub(super) retry_at: Option<i64>,
    pub(super) image_results: Vec<(crate::session::ImageObservation, ImageLoadStatus)>,
}

pub(super) fn raster_frame(
    graphics: &mut RasterEngine,
    mut submission: FrameSubmission,
    _separate: bool,
    before_present: impl FnOnce(),
) -> Result<RasterCompletion, BootError> {
    let capture_frame = submission.capture_frame.take();
    let span = tracing::info_span!(
        target: "impasto::render",
        "raster",
        frame = submission.number,
        surface = graphics.surfaces.id().map(|id| id.0),
        interaction = submission.interaction,
        queue = "raster"
    );
    let entered = span.enter();
    tracing::debug!(target: "impasto::render", id = submission.number, "Impasto raster");
    if let Some(schedule) = submission.schedule.as_mut()
        && !schedule.compositor_only
    {
        schedule.raster_start_ns = mono_ns();
    }
    let busy = Arc::clone(&graphics.busy);
    let raster_started = Instant::now();
    let output = {
        let _guard = busy.enter_guard("frame");
        render_layers(graphics, &mut submission, before_present)
    };
    let raster_work = raster_started.elapsed();
    let output = output?;
    if output.shown
        && let Some(hint) = graphics.performance_hint.as_ref()
        && let Ok(target) = Duration::try_from_secs_f64(submission.time.interval_ms / 1_000.0)
        && !target.is_zero()
    {
        hint.report_frame(target, submission.ui_work.saturating_add(raster_work));
    }
    let image_results = image_statuses(
        graphics,
        std::mem::take(&mut submission.image_observations),
        submission.scale,
    );
    drop(entered);
    drop(capture_frame);
    Ok(RasterCompletion {
        submission,
        output,
        surface: graphics.surfaces.id(),
        retry_at: graphics.frame_retry_at,
        image_results,
    })
}

pub(super) fn image_statuses(
    graphics: &RasterEngine,
    observations: Vec<crate::session::ImageObservation>,
    scale: f32,
) -> Vec<(crate::session::ImageObservation, ImageLoadStatus)> {
    let bucket = images::scale_bucket(scale);
    let aliases = lock(&graphics.aliases);
    observations
        .into_iter()
        .filter_map(|observation| {
            let target = aliases
                .target(&observation.source)
                .unwrap_or(&observation.source);
            let external = graphics
                .external_gpu
                .get(target)
                .and_then(|frame| frame.image.as_ref());
            let status = external
                .map(|image| {
                    let [width, height] =
                        images::display_pixel_size(image.geometry, [image.width, image.height]);
                    ImageLoadStatus::Loaded { width, height }
                })
                .or_else(|| graphics.images.status(&observation.source, bucket));
            status.map(|status| (observation, status))
        })
        .collect()
}

fn recover_device(graphics: &mut RasterEngine) -> Result<(), BootError> {
    if graphics.device_recoveries >= 2 {
        return Err(BootError::Engine(crate::raster::Status::DeviceLost));
    }
    graphics.device_recoveries += 1;
    tracing::warn!(target: "impasto::render::gpu", attempts = graphics.device_recoveries, "graphics device lost, rebuilding");
    *lock(&graphics.upload) = None;
    graphics.images.invalidate_gpu();
    let mut raster = graphics.raster.borrow_mut();
    graphics
        .surfaces
        .recover_device(&mut raster)
        .map_err(BootError::Engine)?;
    for frame in graphics.external_gpu.values_mut() {
        frame.import(&mut raster);
    }
    *lock(&graphics.upload) = raster.texture_factory();
    graphics.installed = None;
    graphics.gpu = Gpu::Flush;
    graphics.needs_present = true;
    Ok(())
}

pub(super) fn install_scene(
    graphics: &mut RasterEngine,
    submission: &FrameSubmission,
) -> Result<(Option<crate::raster::SubmitInfo>, f64), BootError> {
    let Some(tree) = submission.tree.as_ref() else {
        return Ok((None, 0.0));
    };
    let FrameSubmission { scale, number, .. } = *submission;
    let _trace = tracing::debug_span!(target: "impasto::render", "submit").entered();
    let bucket = images::scale_bucket(scale);
    if graphics
        .installed
        .as_ref()
        .is_some_and(|installed| images::scale_bucket(installed.scale) != bucket)
    {
        graphics.raster.borrow_mut().invalidate_textures();
    }
    graphics.images.install_uploaded(
        &mut graphics.raster.borrow_mut(),
        images::scale_bucket(scale),
    );
    {
        let external_aliases: Vec<(String, Vec<Arc<str>>)> = {
            let aliases = lock(&graphics.aliases);
            graphics
                .external_gpu
                .iter()
                .filter(|(_, frame)| frame.image.is_some())
                .map(|(source, _)| (source.clone(), aliases.sources_snapshot(source)))
                .collect()
        };
        let mut raster = graphics.raster.borrow_mut();
        for (source, aliases) in &external_aliases {
            if let Some(image) = graphics
                .external_gpu
                .get(source)
                .and_then(|frame| frame.image.as_ref())
            {
                raster.install_uploaded(source, image);
                for alias in aliases {
                    raster.install_texture_alias(alias, image);
                }
            }
        }
    }
    let started = Instant::now();
    let pixels = graphics
        .images
        .snapshot_requirements(&submission.requirements, images::scale_bucket(scale));
    let resolve = |source: &str| {
        pixels.iter().find(|(name, ..)| name == source).map(
            |(_, width, height, rgba, geometry, original_size)| crate::raster::ImagePixels {
                original_size: Some(*original_size),
                geometry: *geometry,
                width: *width,
                height: *height,
                rgba,
            },
        )
    };
    let submitted = graphics.raster.borrow_mut().submit_scene(
        Arc::clone(tree),
        scale,
        submission.scene_delta.as_ref(),
        resolve,
    );
    let submit_ms = elapsed_ms(started);
    let submitted = match submitted {
        Ok(submitted) => submitted,
        Err(status) => {
            if status == crate::raster::Status::DeviceLost {
                recover_device(graphics)?;
                return Ok((None, submit_ms));
            }
            tracing::error!(
                target: "impasto::render::present",
                %status,
                "scene submit failed"
            );
            if let Some(devtools) = submission.telemetry.as_ref() {
                devtools.error(
                    "engine",
                    &format!("scene submit failed: {status}"),
                    None,
                    Some(number),
                );
            }
            return Ok((None, submit_ms));
        }
    };
    graphics.installed = Some(Installed { scale });
    Ok((Some(submitted), submit_ms))
}

pub(super) fn images_ready(
    graphics: &mut RasterEngine,
    requirements: &[(Arc<str>, bool)],
    scale: f32,
    census: Option<&crate::semantics::ImageCensus>,
) -> bool {
    graphics.images.begin_frame();
    if let Some(census) = census {
        graphics.images.sync_counts(census.counts.as_ref());
        graphics.alias_guards.retain(|uri, _| {
            if census.counts.get(uri).copied().unwrap_or(0) > 0 {
                return true;
            }
            lock(&graphics.aliases).remove(uri);
            graphics.raster.borrow_mut().forget_texture(uri);
            false
        });
    }
    let bucket = images::scale_bucket(scale);
    graphics.images.pin_sources(
        requirements.iter().map(|(source, _)| source.as_ref()),
        bucket,
    );
    let mut waiting = false;
    let mut blocked = false;
    for (source, required) in requirements {
        let source = source.as_ref();
        let required = *required;
        if source.starts_with(crate::scene::image::EXTERNAL_TEXTURE_PREFIX)
            || source.starts_with(crate::scene::image::OFFSCREEN_TEXTURE_PREFIX)
        {
            continue;
        }
        if let Some(target) = lock(&graphics.aliases).target(source) {
            waiting |= required
                && !graphics
                    .external_gpu
                    .get(target)
                    .is_some_and(|f| f.image.is_some());
            continue;
        }
        let ready = graphics.images.is_ready(source, bucket);
        if graphics.images.is_pending(source, bucket) {
            waiting |= required && !ready;
            continue;
        }
        if graphics.images.is_negative(source, bucket) {
            if required {
                blocked = true;
                if let Some(message) = graphics.images.take_required_log(source, bucket) {
                    tracing::error!(target: "impasto::render::image", "{message}");
                }
            }
            continue;
        }
        if let Some(request) = graphics.images.request_at_scale(source, bucket, scale)
            && !(graphics.load_image)(request)
        {
            tracing::error!(target: "impasto::render::image", "image decoder stopped");
        }
        waiting |= required && !ready;
    }
    if blocked {
        return false;
    }
    !waiting
}

fn note_step(runtime: &mut RasterEngine, step: FrameStep) {
    let gpu = runtime.gpu;
    if runtime.last_step == Some((step, gpu)) {
        return;
    }
    runtime.last_step = Some((step, gpu));
    tracing::debug!(target: "impasto::render", ?step, ?gpu, "frame step");
}

#[cfg(test)]
mod tests {
    use super::*;
    use embedder::{HardwareAlphaType, HardwareImageBuffer, ManualTaskRunner};
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Debug)]
    struct CountingMockHw {
        fallbacks: Arc<AtomicUsize>,
    }

    impl HardwareImageBuffer for CountingMockHw {
        #[cfg(any(target_os = "android", target_env = "ohos"))]
        fn handle(&self) -> embedder::types::HardwareBufferHandle {
            unreachable!("headless test uses read_rgba_fallback")
        }
        fn size(&self) -> embedder::types::PixelSize {
            embedder::types::PixelSize::new(2, 2)
        }
        fn alpha_type(&self) -> HardwareAlphaType {
            HardwareAlphaType::Opaque
        }
        fn read_rgba_fallback(&self) -> Option<Vec<u8>> {
            self.fallbacks.fetch_add(1, Ordering::SeqCst);
            Some(vec![200u8; 16])
        }
    }

    #[test]
    fn materialize_hardware_image_runs_on_ready_prefetch_and_animated_paths() {
        let raster = Rc::new(RefCell::new(
            crate::raster::Rasterizer::headless(
                crate::raster::RasterOptions::default(),
                crate::raster::FontLibrary::default(),
            )
            .expect("headless rasterizer"),
        ));
        let mut engine = RasterEngine::new(RasterEngineConfig {
            aliases: Default::default(),
            raster,
            surfaces: SurfaceLifecycle::new(),
            open_surface: Box::new(|_, _| Err(crate::raster::Status::NotReady)),
            load_image: Arc::new(|_| true),
            upload: Default::default(),
            clock: Arc::new(ManualTaskRunner::default()),
            busy: Arc::new(crate::host::watchdog::Busy::new()),
            performance_hint: None,
        });

        let fallbacks = Arc::new(AtomicUsize::new(0));
        let mk_handle = |source: &str, generation: u64, animated: bool| ImageHandle {
            geometry: Default::default(),
            source: Arc::from(source),
            generation,
            size: [2, 2],
            original_size: [2, 2],
            animated,
            pixels: Arc::from([]),
            gpu: None,
            hardware: Some(Arc::new(CountingMockHw {
                fallbacks: Arc::clone(&fallbacks),
            })),
        };

        // Path 1: apply_image_ready
        let req = engine
            .request_image("asset:ready.png", 1)
            .expect("pending ready request");
        engine.apply_image_ready(
            ImageReady::Decoded(mk_handle("asset:ready.png", req.generation, false)),
            true,
        );
        assert_eq!(fallbacks.load(Ordering::SeqCst), 1);
        assert!(engine.contains_image("asset:ready.png", 1));

        // Path 2: apply_prefetched_image
        engine.apply_prefetched_image(1, mk_handle("asset:prefetch.png", 0, false));
        assert_eq!(fallbacks.load(Ordering::SeqCst), 2);
        assert!(engine.contains_image("asset:prefetch.png", 1));

        // Path 3: replace_animated_frame
        engine.replace_animated_frame(1, mk_handle("asset:anim.gif", 0, true), "asset:anim.gif");
        assert_eq!(fallbacks.load(Ordering::SeqCst), 3);
    }
}
