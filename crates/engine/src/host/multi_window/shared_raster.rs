//! Runtime-shared single-thread GPU rasterizer hosting N independent
//! `ImpastoSurface` render targets (`RenderSurfaceId`) on one GPU context,
//! with shared image caching, external GPU texture routing, and two-tier
//! eviction/detach [`SnapshotBuffer`] presentation (zero white flash).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, mpsc};
use std::time::{Duration, Instant};

use embedder::bridge::SurfaceDropWait;
use embedder::plugin::FrameGeometry;
use embedder::plugin::image::ImageRegistry;
use embedder::{
    AttachmentGeneration, BootError, DropWait, ExternalFrame, FrameTime, FrameToken, ImageHandle,
    ImageReady, ImportExternalFrame, MemoryPressureLevel, OpenSurface, Presented,
    RasterBackendHost as _, ScriptContextId, SnapshotTierKind, SurfaceId, SurfaceTarget,
    TaskHandle, TaskRunner, ThreadRole, ThreadTaskRunner, Vsync, scale_bucket,
};

use super::compositor::SurfaceCompositorState;
use super::shared_images::{is_packaged_asset, parse_scoped_asset_source, scoped_asset_source};

use crate::host::images::{ImageCache, ImageLoader};
use crate::host::surface::{
    Changed, Destroyed, OpenRetry, PendingMetrics, Ready, SurfaceLifecycle,
};
use crate::host::task_runner::ThreadBound;
use crate::raster::{
    FontLibrary, GpuImage, PixelSize, RasterFrame, RasterOptions, Rasterizer, SnapshotBuffer,
    Status, TextureFactory,
};
use crate::scene::{CompositorSnapshot, LayerTree, PlatformViewPlacement};
use crate::session::Metrics;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

/// Synchronizes `DropWait` acknowledgements for native surface retirement.
pub(super) struct SurfaceDropAcks {
    state: Mutex<AckState>,
    cv: Condvar,
}

#[derive(Default)]
struct AckState {
    pending: HashMap<SurfaceId, bool>,
    closed: bool,
}

impl SurfaceDropAcks {
    pub(super) fn new() -> Self {
        Self {
            state: Mutex::new(AckState::default()),
            cv: Condvar::new(),
        }
    }

    pub(super) fn arm(&self, id: SurfaceId) -> bool {
        let mut state = lock(&self.state);
        if state.closed {
            return false;
        }
        state.pending.entry(id).or_insert(false);
        true
    }

    pub(super) fn signal(&self, id: SurfaceId) {
        if let Some(done) = lock(&self.state).pending.get_mut(&id) {
            *done = true;
        }
        self.cv.notify_all();
    }

    pub(super) fn close(&self) {
        let mut state = lock(&self.state);
        state.closed = true;
        state.pending.clear();
        self.cv.notify_all();
    }

    pub(super) fn poll(&self, id: SurfaceId) -> bool {
        let mut state = lock(&self.state);
        if state.closed || state.pending.get(&id) == Some(&true) {
            state.pending.remove(&id);
            true
        } else {
            false
        }
    }

    pub(super) fn waiter(self: &Arc<Self>) -> DropWait {
        DropWait::new(Box::new(SharedSurfaceDropWait(Arc::clone(self))))
    }
}

struct SharedSurfaceDropWait(Arc<SurfaceDropAcks>);

impl SurfaceDropWait for SharedSurfaceDropWait {
    fn wait(self: Box<Self>, id: SurfaceId) {
        let warn_after = Duration::from_millis(crate::host::watchdog::STALL_MS);
        let warn_deadline = Instant::now() + warn_after;
        let mut warned = false;
        let mut state = lock(&self.0.state);
        loop {
            match state.pending.get(&id).copied() {
                Some(true) => {
                    state.pending.remove(&id);
                    return;
                }
                None => return,
                Some(false) => {
                    if !warned {
                        let remaining = warn_deadline.saturating_duration_since(Instant::now());
                        if remaining.is_zero() {
                            warned = true;
                            tracing::warn!(
                                target: "impasto::render::surface",
                                surface = id.0,
                                "shared raster surface destroy wait exceeded stall threshold"
                            );
                            continue;
                        }
                        let (next, timeout) = self
                            .0
                            .cv
                            .wait_timeout(state, remaining)
                            .unwrap_or_else(|error| error.into_inner());
                        state = next;
                        if timeout.timed_out() && state.pending.get(&id).copied() == Some(false) {
                            warned = true;
                            tracing::warn!(
                                target: "impasto::render::surface",
                                surface = id.0,
                                "shared raster surface destroy wait exceeded stall threshold"
                            );
                        }
                    } else {
                        state = self
                            .0
                            .cv
                            .wait(state)
                            .unwrap_or_else(|error| error.into_inner());
                    }
                }
            }
        }
    }
}

const MAX_DEVICE_RECOVERIES: u32 = 2;

pub(super) enum NativeSurfaceOpenOutcome {
    Opened {
        id: SurfaceId,
        replaced: Option<SurfaceId>,
    },
    Retry {
        id: SurfaceId,
        attempts: u32,
        retry: OpenRetry,
    },
    Failed {
        id: SurfaceId,
        status: Status,
    },
    Stale,
}

pub(super) enum CompositorFrameOutcome {
    Ignored,
    Continued,
    Handoff {
        generation: u64,
        attach_generation: AttachmentGeneration,
        snapshot: Option<Arc<CompositorSnapshot>>,
    },
    Stop {
        attach_generation: AttachmentGeneration,
        fatal: bool,
    },
}

struct ExternalGpuEntry {
    image: GpuImage,
    geometry: FrameGeometry,
}

struct SurfaceRasterSlot {
    surfaces: SurfaceLifecycle,
    open_surface: OpenSurface,
    compositor: Arc<SurfaceCompositorState>,
    frame: Option<RasterFrame>,
    backdrop_argb: u32,
    showing_snapshot: bool,
    installed_scale: Option<f32>,
    last_pixels: PixelSize,
    needs_present: bool,
    external_gpu: HashMap<String, ExternalGpuEntry>,
}

impl SurfaceRasterSlot {
    fn new(
        open_surface: OpenSurface,
        retired_gate: Arc<AtomicU64>,
        backdrop_argb: u32,
        initial_pixels: PixelSize,
        compositor: Arc<SurfaceCompositorState>,
    ) -> Self {
        Self {
            surfaces: SurfaceLifecycle::with_gate(retired_gate),
            open_surface,
            compositor,
            frame: None,
            backdrop_argb,
            showing_snapshot: false,
            installed_scale: None,
            last_pixels: initial_pixels,
            needs_present: false,
            external_gpu: HashMap::new(),
        }
    }

    fn snapshot_tier(&self) -> SnapshotTierKind {
        self.frame
            .as_ref()
            .and_then(RasterFrame::snapshot)
            .map_or(SnapshotTierKind::None, SnapshotBuffer::tier_kind)
    }
}

struct SharedRasterState {
    raster: Rasterizer,
    images: ImageCache,
    image_loader: Option<ImageLoader>,
    image_registry: Option<ImageRegistry>,
    upload_slot: Option<Arc<Mutex<Option<TextureFactory>>>>,
    device_recoveries: u32,
    slots: HashMap<SurfaceId, SurfaceRasterSlot>,
}

impl SharedRasterState {
    fn new(raster: Rasterizer) -> Self {
        Self {
            raster,
            images: ImageCache::new(),
            image_loader: None,
            image_registry: None,
            upload_slot: None,
            device_recoveries: 0,
            slots: HashMap::new(),
        }
    }

    fn attach_image_pipeline(
        &mut self,
        loader: ImageLoader,
        registry: ImageRegistry,
        upload_slot: Arc<Mutex<Option<TextureFactory>>>,
    ) {
        self.image_loader = Some(loader);
        self.image_registry = Some(registry);
        if let Some(factory) = self.raster.texture_factory() {
            *lock(&upload_slot) = Some(factory);
        }
        self.upload_slot = Some(upload_slot);
    }

    fn refresh_upload_factory(&self) {
        if let Some(slot) = self.upload_slot.as_ref()
            && let Some(factory) = self.raster.texture_factory()
        {
            *lock(slot) = Some(factory);
        }
    }

    fn register_surface(
        &mut self,
        surface_id: SurfaceId,
        open_surface: OpenSurface,
        retired_gate: Arc<AtomicU64>,
        backdrop_argb: u32,
        initial_pixels: PixelSize,
        compositor: Arc<SurfaceCompositorState>,
    ) {
        if let Some(mut existing) = self.slots.remove(&surface_id) {
            existing.surfaces.clear(&mut self.raster);
        }
        self.slots.insert(
            surface_id,
            SurfaceRasterSlot::new(
                open_surface,
                retired_gate,
                backdrop_argb,
                initial_pixels,
                compositor,
            ),
        );
    }

    fn unregister_surface(&mut self, surface_id: SurfaceId) {
        if let Some(mut slot) = self.slots.remove(&surface_id) {
            slot.surfaces.clear(&mut self.raster);
            slot.frame = None;
            slot.external_gpu.clear();
        }
    }

    fn recover_device(&mut self, primary_surface_id: SurfaceId) -> Result<(), Status> {
        if self.device_recoveries >= MAX_DEVICE_RECOVERIES {
            return Err(Status::DeviceLost);
        }
        self.device_recoveries += 1;
        tracing::warn!(
            target: "impasto::render::gpu",
            surface = primary_surface_id.0,
            attempts = self.device_recoveries,
            "shared raster graphics device lost, rebuilding"
        );
        if let Some(upload_slot) = self.upload_slot.as_ref() {
            *lock(upload_slot) = None;
        }
        self.images.invalidate_gpu();
        {
            let Some(primary) = self.slots.get_mut(&primary_surface_id) else {
                return Err(Status::DeviceLost);
            };
            primary.external_gpu.clear();
            primary.installed_scale = None;
            primary.needs_present = true;
            primary.surfaces.recover_device(&mut self.raster)?;
        }
        for (&sid, slot) in &mut self.slots {
            if sid == primary_surface_id {
                continue;
            }
            slot.external_gpu.clear();
            slot.installed_scale = None;
            slot.needs_present = true;
            if slot.surfaces.is_open()
                && let Err(err) = slot.surfaces.recover_device(&mut self.raster)
            {
                tracing::warn!(
                    target: "impasto::render::gpu",
                    surface = sid.0,
                    %err,
                    "sibling surface device recovery failed"
                );
            }
        }
        self.refresh_upload_factory();
        Ok(())
    }

    fn open_target_attempt(
        &mut self,
        surface_id: SurfaceId,
        target: SurfaceTarget,
        attempts: u32,
    ) -> NativeSurfaceOpenOutcome {
        let native_id = target.id;
        let kept = SurfaceTarget {
            id: native_id,
            metrics: target.metrics,
            pixels: target.pixels,
            layer: target.layer,
        };
        let ready = {
            let Some(slot) = self.slots.get_mut(&surface_id) else {
                return NativeSurfaceOpenOutcome::Stale;
            };
            if kept.pixels.is_usable() {
                slot.last_pixels = kept.pixels;
            }
            let ready = slot
                .surfaces
                .ready(target, &mut self.raster, slot.open_surface.as_mut());
            if matches!(ready, Ready::Opened { .. }) {
                slot.needs_present = true;
                slot.installed_scale = None;
            }
            ready
        };
        match ready {
            Ready::Opened { id, replaced } => {
                self.device_recoveries = 0;
                self.refresh_upload_factory();
                // Zero-white-flash 0ms snapshot presentation on surface reopen!
                if let Some(slot) = self.slots.get_mut(&surface_id)
                    && slot.showing_snapshot
                    && slot
                        .frame
                        .as_ref()
                        .and_then(RasterFrame::snapshot)
                        .is_some()
                {
                    self.raster.swap_frame(&mut slot.frame);
                    let _ = slot.surfaces.present(&mut self.raster, &[]);
                    self.raster.swap_frame(&mut slot.frame);
                }
                NativeSurfaceOpenOutcome::Opened { id, replaced }
            }
            Ready::Failed(Status::NotReady | Status::SurfaceLost | Status::AcquireMiss) => {
                let Some(slot) = self.slots.get_mut(&surface_id) else {
                    return NativeSurfaceOpenOutcome::Stale;
                };
                let retry = slot.surfaces.fail_attempt(kept, attempts);
                NativeSurfaceOpenOutcome::Retry {
                    id: native_id,
                    attempts: attempts.saturating_add(1),
                    retry,
                }
            }
            Ready::Failed(Status::DeviceLost) => {
                if self.recover_device(surface_id).is_ok() {
                    let Some(slot) = self.slots.get_mut(&surface_id) else {
                        return NativeSurfaceOpenOutcome::Stale;
                    };
                    let retry = slot.surfaces.fail_attempt(kept, attempts);
                    NativeSurfaceOpenOutcome::Retry {
                        id: native_id,
                        attempts: attempts.saturating_add(1),
                        retry,
                    }
                } else {
                    NativeSurfaceOpenOutcome::Failed {
                        id: native_id,
                        status: Status::DeviceLost,
                    }
                }
            }
            Ready::Failed(status) => NativeSurfaceOpenOutcome::Failed {
                id: native_id,
                status,
            },
            Ready::Stale => NativeSurfaceOpenOutcome::Stale,
        }
    }

    fn open_native_surface(
        &mut self,
        surface_id: SurfaceId,
        target: SurfaceTarget,
    ) -> NativeSurfaceOpenOutcome {
        let attempts = {
            let Some(slot) = self.slots.get_mut(&surface_id) else {
                return NativeSurfaceOpenOutcome::Stale;
            };
            slot.surfaces.take_prior_attempts(target.id)
        };
        self.open_target_attempt(surface_id, target, attempts)
    }

    fn retry_pending_native_surface(
        &mut self,
        surface_id: SurfaceId,
        rearm_gave_up: bool,
    ) -> NativeSurfaceOpenOutcome {
        let attempt = {
            let Some(slot) = self.slots.get_mut(&surface_id) else {
                return NativeSurfaceOpenOutcome::Stale;
            };
            if rearm_gave_up {
                let _ = slot.surfaces.rearm_pending();
            }
            slot.surfaces.take_attempt()
        };
        let Some((target, attempts)) = attempt else {
            return NativeSurfaceOpenOutcome::Stale;
        };
        self.open_target_attempt(surface_id, target, attempts)
    }

    fn change_native_surface(
        &mut self,
        surface_id: SurfaceId,
        native_id: SurfaceId,
        metrics: Metrics,
        pixels: PixelSize,
    ) -> (Changed, PendingMetrics) {
        let Some(slot) = self.slots.get_mut(&surface_id) else {
            return (Changed::Ignored, PendingMetrics::Absent);
        };
        if pixels.is_usable() {
            slot.last_pixels = pixels;
        }
        let changed = slot.surfaces.changed(native_id, metrics, pixels);
        let pending = if let Changed::Staged { resized } = changed {
            slot.needs_present |= resized;
            PendingMetrics::Absent
        } else {
            slot.surfaces.retarget(native_id, metrics, pixels)
        };
        (changed, pending)
    }

    fn retire_native_surface(&mut self, surface_id: SurfaceId, native_id: SurfaceId) -> bool {
        let Some(slot) = self.slots.get_mut(&surface_id) else {
            return false;
        };
        slot.surfaces.drop_pending(native_id);
        if slot.surfaces.destroyed(native_id, &mut self.raster) == Destroyed::Dropped {
            slot.installed_scale = None;
            slot.needs_present = false;
            true
        } else {
            false
        }
    }

    fn submit_and_present(
        &mut self,
        surface_id: SurfaceId,
        script_id: Option<ScriptContextId>,
        tree: Arc<LayerTree>,
        scale: f32,
        views: &[PlatformViewPlacement],
    ) -> Result<Presented, Status> {
        let Some(slot) = self.slots.get_mut(&surface_id) else {
            return Err(Status::NotReady);
        };
        let is_non_empty = !tree.layers.is_empty();
        // Keep displaying the retained SnapshotBuffer until the newly attached script
        // commits its first non-empty LayerTree (atomic swap in the same present()).
        if slot.showing_snapshot && !is_non_empty {
            self.raster.swap_frame(&mut slot.frame);
            let outcome = slot.surfaces.present(&mut self.raster, views);
            self.raster.swap_frame(&mut slot.frame);
            return outcome;
        }

        self.images.begin_frame();
        let bucket = scale_bucket(scale);
        let requirements = tree.image_requirements();
        let mut resolved_requirements: Vec<(Arc<str>, String)> =
            Vec::with_capacity(requirements.len());
        let mut missing_sources = Vec::new();
        for (source, _) in &requirements {
            if slot.external_gpu.contains_key(source.as_ref()) {
                continue;
            }
            let cache_key = match (script_id, self.image_registry.as_ref()) {
                (Some(sid), Some(registry)) if is_packaged_asset(source.as_ref(), registry) => {
                    scoped_asset_source(sid, source.as_ref())
                }
                _ => source.as_ref().to_owned(),
            };
            if !self.images.is_ready(&cache_key, bucket)
                && !self.images.is_pending(&cache_key, bucket)
                && !self.images.is_negative(&cache_key, bucket)
            {
                missing_sources.push(cache_key.clone());
            }
            resolved_requirements.push((Arc::clone(source), cache_key));
        }
        if let Some(loader) = self.image_loader.as_ref() {
            for cache_key in missing_sources {
                if let Some(request) = self.images.request_at_scale(&cache_key, bucket, scale) {
                    let _ = loader(request);
                }
            }
        }
        for (raw_source, cache_key) in &resolved_requirements {
            if self.images.install_uploaded_as(
                cache_key,
                raw_source.as_ref(),
                bucket,
                &mut self.raster,
            ) {
                continue;
            }
            if let Some((_, w, h, pixels, geometry, original_size)) =
                self.images.snapshot_for_source(cache_key, bucket)
                && let Some(boxed) = self.raster.upload_rgba(w, h, &pixels)
                && let Ok(mut gpu_img) = boxed.downcast::<GpuImage>()
            {
                gpu_img.geometry = geometry;
                gpu_img.original_size = Some(original_size);
                self.raster.install_uploaded(raw_source.as_ref(), &gpu_img);
            }
        }
        for (source, entry) in &slot.external_gpu {
            let mut img = entry.image.clone();
            img.geometry = entry.geometry;
            self.raster.install_uploaded(source, &img);
        }

        self.raster.swap_frame(&mut slot.frame);
        let submit = self.raster.submit_shared_layers(tree, scale, |_| None);
        let outcome = match submit {
            Ok(_) => {
                // Atomic swap: clear snapshot right before presenting the first non-empty LayerTree.
                if is_non_empty && slot.showing_snapshot {
                    self.raster.set_active_snapshot(None);
                    slot.showing_snapshot = false;
                }
                slot.installed_scale = Some(scale);
                let presented = slot.surfaces.present(&mut self.raster, views);
                if presented.is_ok() {
                    slot.needs_present = false;
                }
                presented
            }
            Err(status) => Err(status),
        };
        self.raster.swap_frame(&mut slot.frame);
        match outcome {
            Ok(presented) => {
                self.device_recoveries = 0;
                Ok(presented)
            }
            Err(Status::DeviceLost) => {
                if self.recover_device(surface_id).is_ok() {
                    Err(Status::SurfaceLost)
                } else {
                    Err(Status::DeviceLost)
                }
            }
            Err(status) => Err(status),
        }
    }

    fn clear_installed_scene(&mut self, surface_id: SurfaceId) {
        if let Some(slot) = self.slots.get_mut(&surface_id) {
            slot.installed_scale = None;
            slot.needs_present = true;
        }
    }

    fn run_compositor_frame(
        &mut self,
        surface_id: SurfaceId,
        token: FrameToken,
        time: FrameTime,
        vsync: &dyn Vsync,
    ) -> CompositorFrameOutcome {
        let Some(compositor) = self
            .slots
            .get(&surface_id)
            .map(|slot| Arc::clone(&slot.compositor))
        else {
            return CompositorFrameOutcome::Ignored;
        };
        let Some(input) = compositor.begin_frame(token) else {
            return CompositorFrameOutcome::Ignored;
        };
        let can_present = self.slots.get(&surface_id).is_some_and(|slot| {
            slot.surfaces.is_open() && !slot.showing_snapshot && slot.frame.is_some()
        });
        if !can_present {
            return match compositor.handoff_snapshot(token, input.generation) {
                Some((attach_generation, snapshot)) => CompositorFrameOutcome::Handoff {
                    generation: input.generation,
                    attach_generation,
                    snapshot,
                },
                None => CompositorFrameOutcome::Ignored,
            };
        }
        let Some(slot) = self.slots.get_mut(&surface_id) else {
            return CompositorFrameOutcome::Ignored;
        };
        self.raster.swap_frame(&mut slot.frame);
        let motion_digest = self
            .raster
            .tick_compositor_tracks(input.tree.epoch, time.target_ms);
        if motion_digest.is_none() {
            self.raster.swap_frame(&mut slot.frame);
            return match compositor.handoff_snapshot(token, input.generation) {
                Some((attach_generation, snapshot)) => CompositorFrameOutcome::Handoff {
                    generation: input.generation,
                    attach_generation,
                    snapshot,
                },
                None => CompositorFrameOutcome::Ignored,
            };
        }
        if !compositor.expects(token) {
            self.raster.swap_frame(&mut slot.frame);
            return CompositorFrameOutcome::Ignored;
        }
        let presented = slot
            .surfaces
            .present(&mut self.raster, &input.platform_views);
        let mut next_rate = None;
        if matches!(presented, Ok(Presented::Continue)) {
            next_rate = Some(compositor.record_shown(input.generation, time, |snap| {
                self.raster.export_shown_compositor_state_into(snap);
            }));
        }
        self.raster.swap_frame(&mut slot.frame);
        match presented {
            Ok(Presented::Continue) => {
                self.device_recoveries = 0;
                let _ = compositor.continue_or_cancel(
                    vsync,
                    token,
                    next_rate.unwrap_or(embedder::FrameRateHint::Display),
                );
                CompositorFrameOutcome::Continued
            }
            Ok(Presented::Stop) => {
                let _ = compositor.cancel_callback(token);
                CompositorFrameOutcome::Stop {
                    attach_generation: input.attach_generation,
                    fatal: false,
                }
            }
            Err(Status::DeviceLost) => {
                if self.recover_device(surface_id).is_ok() {
                    match compositor.handoff_snapshot(token, input.generation) {
                        Some((attach_generation, snapshot)) => CompositorFrameOutcome::Handoff {
                            generation: input.generation,
                            attach_generation,
                            snapshot,
                        },
                        None => CompositorFrameOutcome::Ignored,
                    }
                } else {
                    let _ = compositor.cancel_callback(token);
                    CompositorFrameOutcome::Stop {
                        attach_generation: input.attach_generation,
                        fatal: true,
                    }
                }
            }
            Err(_) => match compositor.handoff_snapshot(token, input.generation) {
                Some((attach_generation, snapshot)) => CompositorFrameOutcome::Handoff {
                    generation: input.generation,
                    attach_generation,
                    snapshot,
                },
                None => CompositorFrameOutcome::Ignored,
            },
        }
    }

    fn latch_snapshot_and_clear_frame(
        &mut self,
        surface_id: SurfaceId,
        keep_snapshot: bool,
    ) -> SnapshotTierKind {
        let Some(slot) = self.slots.get_mut(&surface_id) else {
            return SnapshotTierKind::None;
        };
        if !keep_snapshot {
            slot.frame = None;
            slot.showing_snapshot = false;
            slot.installed_scale = None;
            return SnapshotTierKind::None;
        }
        self.raster.swap_frame(&mut slot.frame);
        let snapshot = self
            .raster
            .capture_frame_snapshot(slot.last_pixels, slot.backdrop_argb);
        let tier = snapshot.tier_kind();
        self.raster.set_active_snapshot(Some(snapshot));
        self.raster.swap_frame(&mut slot.frame);
        if let Some(rf) = slot.frame.as_mut() {
            rf.clear_frame();
        }
        slot.showing_snapshot = true;
        slot.installed_scale = None;
        tier
    }

    fn set_backdrop_argb(&mut self, surface_id: SurfaceId, argb: u32) {
        if let Some(slot) = self.slots.get_mut(&surface_id) {
            slot.backdrop_argb = argb;
            if let Some(snap) = slot.frame.as_mut().and_then(RasterFrame::snapshot_mut) {
                snap.set_backdrop_argb(argb);
            }
        }
    }

    fn snapshot_tier(&self, surface_id: SurfaceId) -> SnapshotTierKind {
        self.slots
            .get(&surface_id)
            .map_or(SnapshotTierKind::None, SurfaceRasterSlot::snapshot_tier)
    }

    fn apply_image_ready(&mut self, ready: ImageReady) {
        self.images.apply(ready);
    }

    fn apply_prefetch_ready(&mut self, _source: Arc<str>, bucket: u8, ready: ImageReady) {
        if let ImageReady::Decoded(handle) = ready {
            self.images.apply_prefetched(bucket, handle);
        }
    }

    fn apply_animation_frame(&mut self, bucket: u8, handle: ImageHandle) {
        let _ = self.images.replace_animated_frame(bucket, handle);
    }

    fn reload_image(&mut self, source: &str) {
        self.images.reload(source);
        self.images.reload_matching(|key| {
            parse_scoped_asset_source(key).is_some_and(|(_, raw)| raw == source)
        });
        self.raster.forget_texture(source);
    }

    fn reload_image_scheme(&mut self, scheme: &str) {
        let _ = self.images.reload_scheme(scheme);
        self.raster.invalidate_textures();
    }

    fn apply_external_rgba(
        &mut self,
        surface_id: SurfaceId,
        source: String,
        frame: Option<ExternalFrame>,
    ) {
        let Some(slot) = self.slots.get_mut(&surface_id) else {
            return;
        };
        match frame {
            Some(f) => {
                if let Some(boxed) = self.raster.upload_rgba(f.size[0], f.size[1], &f.pixels)
                    && let Ok(mut img) = boxed.downcast::<GpuImage>()
                {
                    img.geometry = f.geometry;
                    slot.external_gpu.insert(
                        source,
                        ExternalGpuEntry {
                            image: *img,
                            geometry: f.geometry,
                        },
                    );
                }
            }
            None => {
                slot.external_gpu.remove(&source);
                self.raster.forget_texture(&source);
            }
        }
    }

    fn apply_external_gpu(
        &mut self,
        surface_id: SurfaceId,
        source: String,
        frame: Option<ImportExternalFrame>,
    ) {
        let Some(slot) = self.slots.get_mut(&surface_id) else {
            return;
        };
        match frame {
            Some(import) => {
                if let Some(boxed) = import(&self.raster)
                    && let Ok(img) = boxed.downcast::<GpuImage>()
                {
                    let geometry = img.geometry;
                    slot.external_gpu.insert(
                        source,
                        ExternalGpuEntry {
                            image: *img,
                            geometry,
                        },
                    );
                }
            }
            None => {
                slot.external_gpu.remove(&source);
                self.raster.forget_texture(&source);
            }
        }
    }

    fn update_external_geometry(
        &mut self,
        surface_id: SurfaceId,
        source: &str,
        geometry: FrameGeometry,
    ) {
        if let Some(slot) = self.slots.get_mut(&surface_id)
            && let Some(entry) = slot.external_gpu.get_mut(source)
        {
            entry.geometry = geometry;
            entry.image.geometry = geometry;
        }
    }

    fn trim_memory(&mut self, level: MemoryPressureLevel) {
        match level {
            MemoryPressureLevel::Moderate => {
                let _ = self.images.clear_inactive_memory_sources();
                self.raster.trim();
            }
            MemoryPressureLevel::Background => {
                self.raster.persist_pipeline_cache();
                for source in self.images.clear_inactive_memory_sources() {
                    self.raster.forget_texture(&source);
                }
                // Demote Tier 1 GPU SkImage -> Tier 2 0.5x CPU bitmap BEFORE trimming GPU caches,
                // so readback uses the live GPU context and `trim()` can reclaim the freed textures.
                for slot in self.slots.values_mut() {
                    if let Some(snap) = slot.frame.as_mut().and_then(RasterFrame::snapshot_mut) {
                        self.raster.demote_snapshot_to_tier2(snap);
                    }
                }
                self.raster.trim();
            }
            MemoryPressureLevel::Critical => {
                self.raster.persist_pipeline_cache();
                self.images.trim();
                self.raster.trim_aggressive();
                // Tier 2 bitmap -> Tier 3 Theme backdrop fill color only.
                for slot in self.slots.values_mut() {
                    if let Some(snap) = slot.frame.as_mut().and_then(RasterFrame::snapshot_mut) {
                        snap.demote_to_backdrop();
                    }
                    if !slot.surfaces.is_open()
                        && let Some(rf) = slot.frame.as_mut()
                    {
                        rf.clear_frame();
                        slot.installed_scale = None;
                    }
                }
            }
        }
    }

    fn clear_all(&mut self) {
        let slots: Vec<SurfaceRasterSlot> = self.slots.drain().map(|(_, slot)| slot).collect();
        for mut slot in slots {
            slot.surfaces.clear(&mut self.raster);
            slot.frame = None;
            slot.external_gpu.clear();
        }
        self.raster.persist_pipeline_cache();
        self.raster.trim_aggressive();
    }
}

/// Shared single-context GPU raster engine owned by one `RuntimeCore`.
///
/// Always owns [`SharedRasterState`] inside a thread-affine [`ThreadBound`] slot
/// on one dedicated `"impasto-raster"` render thread so non-`Send` GPU/Skia
/// contexts are shared across N surfaces with zero cross-thread synchronization
/// hazards. When `local` is true, initializes a headless CPU [`Rasterizer`].
pub struct SharedRasterEngine {
    thread: Arc<ThreadTaskRunner>,
    slot: Arc<ThreadBound<SharedRasterState>>,
    closed: AtomicBool,
}

impl SharedRasterEngine {
    pub fn start(
        fonts: FontLibrary,
        options: RasterOptions,
        pipeline_cache_dir: Option<PathBuf>,
        on_thread_start: Option<Box<dyn FnOnce() + Send>>,
        local: bool,
    ) -> Result<Self, BootError> {
        let create = move || -> Result<SharedRasterState, BootError> {
            if let Some(hook) = on_thread_start {
                hook();
            }
            let mut raster = if local {
                Rasterizer::headless(options, fonts).map_err(BootError::Engine)?
            } else {
                Rasterizer::create(options, fonts).map_err(BootError::Engine)?
            };
            if let Some(dir) = pipeline_cache_dir {
                #[expect(
                    unsafe_code,
                    reason = "runtime spec guarantees pipeline_cache_dir is an app-private writable directory"
                )]
                // SAFETY: caller supplies an app-private cache directory for the pipeline cache.
                unsafe {
                    raster.set_pipeline_cache_directory(dir);
                }
            }
            Ok(SharedRasterState::new(raster))
        };

        let thread = ThreadTaskRunner::start_with_role("impasto-raster", ThreadRole::Render)
            .map_err(|error| BootError::Platform(error.to_string()))?;
        let slot = Arc::new(ThreadBound::<SharedRasterState>::new(
            Arc::clone(&thread) as Arc<dyn TaskRunner>
        ));
        let install_slot = Arc::clone(&slot);
        let (tx, rx) = mpsc::sync_channel(1);
        thread.post(Box::new(move || {
            let result = create().map(|state| install_slot.install(state));
            let _ = tx.send(result);
        }));
        match rx.recv() {
            Ok(Ok(())) => Ok(Self {
                thread,
                slot,
                closed: AtomicBool::new(false),
            }),
            Ok(Err(error)) => {
                let _ = thread.shutdown_and_join();
                Err(error)
            }
            Err(_) => {
                let _ = thread.shutdown_and_join();
                Err(BootError::Panicked)
            }
        }
    }

    fn post_work(&self, work: impl FnOnce(&mut SharedRasterState) + Send + 'static) -> bool {
        if self.closed.load(Ordering::Acquire) {
            return false;
        }
        if self.thread.runs_on_current_thread() {
            self.slot.with(work).is_some()
        } else {
            let slot = Arc::clone(&self.slot);
            self.thread.post(Box::new(move || {
                let _ = slot.with(work);
            }))
        }
    }

    fn call_sync<T: Clone + Send + 'static>(
        &self,
        default: T,
        work: impl FnOnce(&mut SharedRasterState) -> T + Send + 'static,
    ) -> T {
        if self.closed.load(Ordering::Acquire) {
            return default;
        }
        if self.thread.runs_on_current_thread() {
            return self.slot.with(work).unwrap_or(default);
        }
        let (tx, rx) = mpsc::sync_channel(1);
        let slot = Arc::clone(&self.slot);
        let fallback = default.clone();
        if self.thread.post(Box::new(move || {
            let res = slot.with(work).unwrap_or(fallback);
            let _ = tx.send(res);
        })) {
            rx.recv().unwrap_or(default)
        } else {
            default
        }
    }

    pub(super) fn attach_image_pipeline(
        &self,
        loader: ImageLoader,
        registry: ImageRegistry,
        upload_slot: Arc<Mutex<Option<TextureFactory>>>,
    ) {
        let _ = self.post_work(move |state| {
            state.attach_image_pipeline(loader, registry, upload_slot);
        });
    }

    pub(super) fn schedule_after(
        &self,
        delay: Duration,
        task: impl FnOnce() + Send + 'static,
    ) -> TaskHandle {
        if self.closed.load(Ordering::Acquire) {
            let handle = TaskHandle::new();
            handle.cancel();
            return handle;
        }
        self.thread.post_delayed(delay, Box::new(task))
    }

    pub(super) fn register_surface(
        &self,
        surface_id: SurfaceId,
        open_surface: OpenSurface,
        retired_gate: Arc<AtomicU64>,
        backdrop_argb: u32,
        initial_pixels: PixelSize,
        compositor: Arc<SurfaceCompositorState>,
    ) {
        let _ = self.post_work(move |state| {
            state.register_surface(
                surface_id,
                open_surface,
                retired_gate,
                backdrop_argb,
                initial_pixels,
                compositor,
            );
        });
    }

    pub(super) fn unregister_surface_sync(&self, surface_id: SurfaceId) {
        self.call_sync((), move |state| {
            state.unregister_surface(surface_id);
        });
    }

    pub(super) fn open_native_surface(
        &self,
        surface_id: SurfaceId,
        target: SurfaceTarget,
        acks: Arc<SurfaceDropAcks>,
        on_done: impl FnOnce(NativeSurfaceOpenOutcome) + Send + 'static,
    ) {
        let native_id = target.id;
        let on_done = Arc::new(Mutex::new(Some(on_done)));
        let cb_in_work = Arc::clone(&on_done);
        let posted = self.post_work(move |state| {
            let outcome = state.open_native_surface(surface_id, target);
            if let NativeSurfaceOpenOutcome::Opened {
                replaced: Some(old),
                ..
            } = outcome
            {
                acks.signal(old);
            }
            if let Some(cb) = lock(&cb_in_work).take() {
                cb(outcome);
            }
        });
        if !posted && let Some(cb) = lock(&on_done).take() {
            cb(NativeSurfaceOpenOutcome::Failed {
                id: native_id,
                status: Status::NotReady,
            });
        }
    }

    pub(super) fn retry_pending_native_surface(
        &self,
        surface_id: SurfaceId,
        rearm_gave_up: bool,
        acks: Arc<SurfaceDropAcks>,
        on_done: impl FnOnce(NativeSurfaceOpenOutcome) + Send + 'static,
    ) {
        let on_done = Arc::new(Mutex::new(Some(on_done)));
        let cb_in_work = Arc::clone(&on_done);
        let posted = self.post_work(move |state| {
            let outcome = state.retry_pending_native_surface(surface_id, rearm_gave_up);
            if let NativeSurfaceOpenOutcome::Opened {
                replaced: Some(old),
                ..
            } = outcome
            {
                acks.signal(old);
            }
            if let Some(cb) = lock(&cb_in_work).take() {
                cb(outcome);
            }
        });
        if !posted && let Some(cb) = lock(&on_done).take() {
            cb(NativeSurfaceOpenOutcome::Stale);
        }
    }

    pub(super) fn change_native_surface(
        &self,
        surface_id: SurfaceId,
        native_id: SurfaceId,
        metrics: Metrics,
        pixels: PixelSize,
        on_done: impl FnOnce(Changed, PendingMetrics) + Send + 'static,
    ) {
        let _ = self.post_work(move |state| {
            let (changed, pending) =
                state.change_native_surface(surface_id, native_id, metrics, pixels);
            on_done(changed, pending);
        });
    }

    pub(super) fn retire_native_surface(
        &self,
        surface_id: SurfaceId,
        native_id: SurfaceId,
        acks: Arc<SurfaceDropAcks>,
        on_done: impl FnOnce(bool) + Send + 'static,
    ) {
        let fallback_acks = Arc::clone(&acks);
        let on_done = Arc::new(Mutex::new(Some(on_done)));
        let cb_in_work = Arc::clone(&on_done);
        let posted = self.post_work(move |state| {
            let dropped = state.retire_native_surface(surface_id, native_id);
            acks.signal(native_id);
            if let Some(cb) = lock(&cb_in_work).take() {
                cb(dropped);
            }
        });
        if !posted {
            fallback_acks.signal(native_id);
            if let Some(cb) = lock(&on_done).take() {
                cb(false);
            }
        }
    }

    pub(super) fn submit_and_present(
        &self,
        surface_id: SurfaceId,
        script_id: Option<ScriptContextId>,
        tree: Arc<LayerTree>,
        scale: f32,
        views: Arc<[PlatformViewPlacement]>,
        on_done: impl FnOnce(Result<Presented, Status>) + Send + 'static,
    ) -> bool {
        self.post_work(move |state| {
            let result = state.submit_and_present(surface_id, script_id, tree, scale, &views);
            on_done(result);
        })
    }

    pub(super) fn clear_installed_scene(&self, surface_id: SurfaceId) {
        let _ = self.post_work(move |state| {
            state.clear_installed_scene(surface_id);
        });
    }

    pub(super) fn run_compositor_frame(
        &self,
        surface_id: SurfaceId,
        token: FrameToken,
        time: FrameTime,
        vsync: Arc<dyn Vsync>,
        on_done: impl FnOnce(CompositorFrameOutcome) + Send + 'static,
    ) -> bool {
        self.post_work(move |state| {
            let outcome = state.run_compositor_frame(surface_id, token, time, vsync.as_ref());
            on_done(outcome);
        })
    }

    pub(super) fn latch_snapshot_sync(
        &self,
        surface_id: SurfaceId,
        keep_snapshot: bool,
    ) -> SnapshotTierKind {
        self.call_sync(SnapshotTierKind::None, move |state| {
            state.latch_snapshot_and_clear_frame(surface_id, keep_snapshot)
        })
    }

    pub(super) fn set_backdrop_argb(&self, surface_id: SurfaceId, argb: u32) {
        let _ = self.post_work(move |state| {
            state.set_backdrop_argb(surface_id, argb);
        });
    }

    pub(super) fn snapshot_tier_sync(&self, surface_id: SurfaceId) -> SnapshotTierKind {
        self.call_sync(SnapshotTierKind::None, move |state| {
            state.snapshot_tier(surface_id)
        })
    }

    pub(super) fn apply_image_ready(&self, ready: ImageReady) {
        let _ = self.post_work(move |state| {
            state.apply_image_ready(ready);
        });
    }

    pub(super) fn apply_prefetch_ready(&self, source: Arc<str>, bucket: u8, ready: ImageReady) {
        let _ = self.post_work(move |state| {
            state.apply_prefetch_ready(source, bucket, ready);
        });
    }

    pub(super) fn apply_animation_frame(&self, bucket: u8, handle: ImageHandle) {
        let _ = self.post_work(move |state| {
            state.apply_animation_frame(bucket, handle);
        });
    }

    pub(super) fn reload_image(&self, source: String) {
        let _ = self.post_work(move |state| {
            state.reload_image(&source);
        });
    }

    pub(super) fn reload_image_scheme(&self, scheme: String) {
        let _ = self.post_work(move |state| {
            state.reload_image_scheme(&scheme);
        });
    }

    pub(super) fn apply_external_rgba(
        &self,
        surface_id: SurfaceId,
        source: String,
        frame: Option<ExternalFrame>,
    ) {
        let _ = self.post_work(move |state| {
            state.apply_external_rgba(surface_id, source, frame);
        });
    }

    pub(super) fn apply_external_gpu(
        &self,
        surface_id: SurfaceId,
        source: String,
        frame: Option<ImportExternalFrame>,
    ) {
        let _ = self.post_work(move |state| {
            state.apply_external_gpu(surface_id, source, frame);
        });
    }

    pub(super) fn update_external_geometry(
        &self,
        surface_id: SurfaceId,
        source: String,
        geometry: FrameGeometry,
    ) {
        let _ = self.post_work(move |state| {
            state.update_external_geometry(surface_id, &source, geometry);
        });
    }

    pub(super) fn trim_memory_sync(&self, level: MemoryPressureLevel) {
        self.call_sync((), move |state| {
            state.trim_memory(level);
        });
    }

    pub(super) fn shutdown_and_join(&self) -> Result<(), BootError> {
        if self.closed.swap(true, Ordering::AcqRel) {
            return Ok(());
        }
        let (tx, rx) = mpsc::sync_channel(1);
        let clear_slot = Arc::clone(&self.slot);
        if self.thread.post(Box::new(move || {
            let _ = clear_slot.with(SharedRasterState::clear_all);
            clear_slot.clear();
            let _ = tx.send(());
        })) {
            let _ = rx.recv();
        }
        self.thread
            .shutdown_and_join()
            .map_err(|_| BootError::Panicked)
    }
}
