//! Shared frame presentation planning, retained-backing damage resolution,
//! playback encoding, and GPU completion retirement helpers.

use std::time::{Duration, Instant};

use engine::scene::{LayerId, PaintBounds};
use rustc_hash::FxHashSet;
use skia_safe::{ClipOp, Color, Rect, Surface};

use crate::damage::{self, LogicalDamage};
use crate::playback::{self, PlaybackOutput};
use crate::retire::FrameCompletion;
use crate::runtime_effect::EffectFailure;
use crate::{
    DamageRect, FullRedrawReason, PixelSize, Rasterizer, RenderStats, RenderSurface, Status,
    TextureDamage,
};

/// Completion contract produced by a GPU present path after submitting commands.
pub(crate) enum CompletionPlan {
    /// No active external texture leases on this frame, or caller already waited synchronously.
    #[cfg_attr(
        not(any(target_os = "ios", target_os = "macos", target_os = "android", test)),
        expect(
            dead_code,
            reason = "completion plans are constructed by GPU backends and tests"
        )
    )]
    Immediate,
    /// Independent GPU fence/sync/command-buffer created; waited on background thread.
    #[cfg_attr(
        not(any(target_os = "ios", target_os = "macos", target_os = "android", test)),
        expect(
            dead_code,
            reason = "async completion plans are constructed by GPU backends and tests"
        )
    )]
    Async(Box<dyn FnOnce() + Send>),
    /// GPU commands sampling external textures were submitted, but fence creation failed
    /// (or `EGL_KHR_fence_sync` is unavailable, or post-submit present failed).
    #[cfg_attr(
        not(any(target_os = "ios", target_os = "macos", target_os = "android", test)),
        expect(
            dead_code,
            reason = "drain-required completion plans are constructed by GPU backends and tests"
        )
    )]
    RequiresGpuDrain,
}

/// Tracks the scene revision and texture mutation epoch rendered into a retained backing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct RetainedBackingState {
    pub(crate) revision: Option<u64>,
    pub(crate) valid_texture_epoch: u64,
}

const DRAWABLE_HISTORY_CAP: usize = 8;
const MAX_TRACKED_DRAWABLES: usize = 8;

/// Bounded per-drawable revision and damage history proving when a partial blit
/// from a retained backing texture into a specific swapchain/drawable target is exact.
#[cfg_attr(
    not(any(target_os = "ios", target_os = "macos", target_os = "android", test)),
    expect(
        dead_code,
        reason = "per-drawable blit history is used by GPU window present backends and tests"
    )
)]
#[derive(Debug)]
pub(crate) struct DrawableDamageHistory<K: Copy + Eq> {
    backing_rev: u64,
    history: [(u64, DamageRect); DRAWABLE_HISTORY_CAP],
    history_cursor: usize,
    presented: Vec<(K, u64)>,
}

#[cfg_attr(
    not(any(target_os = "ios", target_os = "macos", target_os = "android", test)),
    expect(
        dead_code,
        reason = "per-drawable blit history is used by GPU window present backends and tests"
    )
)]
impl<K: Copy + Eq> Default for DrawableDamageHistory<K> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg_attr(
    not(any(target_os = "ios", target_os = "macos", target_os = "android", test)),
    expect(
        dead_code,
        reason = "per-drawable blit history is used by GPU window present backends and tests"
    )
)]
impl<K: Copy + Eq> DrawableDamageHistory<K> {
    pub(crate) fn new() -> Self {
        Self {
            backing_rev: 0,
            history: [(0, DamageRect::Empty); DRAWABLE_HISTORY_CAP],
            history_cursor: 0,
            presented: Vec::with_capacity(MAX_TRACKED_DRAWABLES),
        }
    }

    pub(crate) fn reset(&mut self) {
        self.backing_rev = 0;
        self.history = [(0, DamageRect::Empty); DRAWABLE_HISTORY_CAP];
        self.history_cursor = 0;
        self.presented.clear();
    }

    pub(crate) fn record_backing_write(&mut self, damage: DamageRect) {
        if damage == DamageRect::Empty {
            return;
        }
        self.backing_rev = self.backing_rev.saturating_add(1);
        self.history[self.history_cursor] = (self.backing_rev, damage);
        self.history_cursor = (self.history_cursor + 1) % DRAWABLE_HISTORY_CAP;
    }

    /// Returns `Some([x, y, w, h])` when every pixel outside the returned rect is
    /// provably identical between the backing and the concrete destination `key`,
    /// or `None` when a full-frame blit is required.
    pub(crate) fn plan_blit(&self, key: K, pixels: PixelSize) -> Option<[u32; 4]> {
        if self.backing_rev == 0 || !pixels.is_usable() {
            return None;
        }
        let prev_rev = self
            .presented
            .iter()
            .find_map(|&(k, rev)| (k == key).then_some(rev))?;
        if prev_rev >= self.backing_rev
            || self.backing_rev.saturating_sub(prev_rev) > DRAWABLE_HISTORY_CAP as u64
        {
            return None;
        }

        let mut union: Option<[u32; 4]> = None;
        for rev in (prev_rev + 1)..=self.backing_rev {
            let dmg = self
                .history
                .iter()
                .find_map(|&(r, d)| (r == rev).then_some(d))?;
            match dmg {
                DamageRect::Full => return None,
                DamageRect::Empty => {}
                DamageRect::Rect([x, y, w, h]) => {
                    if w <= 0 || h <= 0 {
                        continue;
                    }
                    let x1 = u32::try_from(x.max(0)).unwrap_or(0).min(pixels.width);
                    let y1 = u32::try_from(y.max(0)).unwrap_or(0).min(pixels.height);
                    let x2 = u32::try_from(x.saturating_add(w).max(0))
                        .unwrap_or(pixels.width)
                        .min(pixels.width);
                    let y2 = u32::try_from(y.saturating_add(h).max(0))
                        .unwrap_or(pixels.height)
                        .min(pixels.height);
                    if x2 <= x1 || y2 <= y1 {
                        continue;
                    }
                    union = Some(match union {
                        None => [x1, y1, x2, y2],
                        Some([ux1, uy1, ux2, uy2]) => {
                            [ux1.min(x1), uy1.min(y1), ux2.max(x2), uy2.max(y2)]
                        }
                    });
                }
            }
        }

        let [x1, y1, x2, y2] = union?;
        let w = x2.saturating_sub(x1);
        let h = y2.saturating_sub(y1);
        if w == 0 || h == 0 || (x1 == 0 && y1 == 0 && w == pixels.width && h == pixels.height) {
            return None;
        }
        Some([x1, y1, w, h])
    }

    pub(crate) fn mark_presented(&mut self, key: K) {
        if self.backing_rev == 0 {
            return;
        }
        if let Some(entry) = self.presented.iter_mut().find(|(k, _)| *k == key) {
            entry.1 = self.backing_rev;
            return;
        }
        if self.presented.len() >= MAX_TRACKED_DRAWABLES {
            if let Some((oldest_idx, _)) = self
                .presented
                .iter()
                .enumerate()
                .min_by_key(|(_, (_, rev))| *rev)
            {
                self.presented[oldest_idx] = (key, self.backing_rev);
            }
        } else {
            self.presented.push((key, self.backing_rev));
        }
    }
}

/// Whether a frame is encoded into a retained backing texture or directly into a swapchain target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BackingPresentMode {
    Retained,
    #[cfg_attr(
        not(any(target_os = "ios", target_os = "macos", target_os = "android")),
        expect(dead_code, reason = "direct present mode is used by GPU backends")
    )]
    Direct,
}

impl BackingPresentMode {
    pub(crate) fn is_direct(self) -> bool {
        matches!(self, Self::Direct)
    }
}

/// Resolved damage region and fallback reason for rendering into a retained backing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RetainedDamagePlan {
    pub(crate) damage: DamageRect,
    pub(crate) full_reason: FullRedrawReason,
}

/// Concrete draw strategy derived from a [`RetainedDamagePlan`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum RetainedDrawPlan {
    /// Retained backing already matches the current frame; skip rasterization.
    Skip,
    /// Re-rasterize only the clipped physical rectangle.
    Partial {
        clip: Rect,
        logical_damage: Option<Rect>,
        fraction: f64,
    },
    /// Clear and re-rasterize the full viewport.
    Full { reason: FullRedrawReason },
}

impl RetainedDamagePlan {
    pub(crate) fn into_draw_plan(self, pixels: PixelSize, scale: f32) -> RetainedDrawPlan {
        match self.damage {
            DamageRect::Empty => RetainedDrawPlan::Skip,
            DamageRect::Rect(_) => {
                if let Some(clip) = self.damage.to_physical_sk_rect() {
                    RetainedDrawPlan::Partial {
                        clip,
                        logical_damage: self.damage.to_logical_rect(scale),
                        fraction: self.damage.fraction(pixels),
                    }
                } else {
                    RetainedDrawPlan::Full {
                        reason: self.full_reason,
                    }
                }
            }
            DamageRect::Full => RetainedDrawPlan::Full {
                reason: self.full_reason,
            },
        }
    }
}

/// Timing, damage, and diagnostic payload produced by presenting one frame.
pub(crate) struct PresentOutcome {
    pub(crate) damage: Option<DamageRect>,
    pub(crate) render: RenderStats,
    pub(crate) encode: Duration,
    pub(crate) flush: Duration,
    pub(crate) queue_submit: Duration,
    pub(crate) submit_done: Option<Instant>,
    pub(crate) surface_present: Duration,
    pub(crate) effect_failures: Vec<EffectFailure>,
}

fn backing_texture_bytes(pixels: PixelSize) -> u64 {
    u64::from(pixels.width) * u64::from(pixels.height) * 4
}

impl Rasterizer {
    /// Renders any pending dynamic GPU views and offscreen canvases for the upcoming frame.
    pub(crate) fn prepare_frame_textures(&mut self, pixels: PixelSize) {
        self.render_gpu_views_for_frame(pixels);
        self.prepare_offscreen_canvases();
    }

    /// Validates surface usability, prepares dynamic textures, and verifies device generation.
    #[cfg_attr(
        not(any(target_os = "ios", target_os = "macos", target_os = "android")),
        expect(
            dead_code,
            reason = "window present preparation is used by GPU backends"
        )
    )]
    pub(crate) fn prepare_window_present(
        &mut self,
        surface: &RenderSurface,
        pixels: PixelSize,
    ) -> Result<u64, Status> {
        if !pixels.is_usable() {
            return Err(Status::AcquireMiss);
        }
        self.prepare_frame_textures(pixels);
        let generation = self.device.as_ref().ok_or(Status::NotReady)?.generation;
        if surface.device_id() != generation {
            return Err(Status::DeviceLost);
        }
        Ok(generation)
    }

    /// Computes conservative damage for a retained backing target against the installed frame.
    pub(crate) fn resolve_retained_damage(
        &self,
        backing: RetainedBackingState,
        recreated: bool,
        pixels: PixelSize,
    ) -> Option<RetainedDamagePlan> {
        let frame = self.frame.as_ref()?;
        let backing_usable = !recreated && backing.revision.is_some();
        let same_revision = backing_usable && backing.revision == Some(frame.revision);
        let contiguous_revision =
            backing_usable && backing.revision == Some(frame.previous_revision);

        let (damage, full_reason) = if same_revision || contiguous_revision {
            let tex_damage = self.texture_damage_since(backing.valid_texture_epoch);
            if matches!(tex_damage, TextureDamage::Unknown) {
                (DamageRect::Full, FullRedrawReason::DynamicContent)
            } else {
                let tex_bounds = match &tex_damage {
                    TextureDamage::None => PaintBounds::Empty,
                    TextureDamage::Sources(sources) => damage::compute_texture_damage_bounds(
                        &frame.tree,
                        &frame.compositor_overrides,
                        &frame.bounds,
                        sources,
                    ),
                    TextureDamage::Unknown => PaintBounds::Unbounded,
                };
                let (base_damage, base_reason) = if same_revision {
                    (LogicalDamage::Empty, FullRedrawReason::None)
                } else {
                    (frame.logical_damage, frame.full_redraw_reason)
                };
                let (merged_logical, merged_reason) = damage::merge_and_propagate_logical_damage(
                    &frame.tree,
                    &frame.compositor_overrides,
                    &frame.bounds,
                    base_damage,
                    base_reason,
                    frame.animated_shader_damage,
                    frame.animated_shader_reason,
                    tex_bounds,
                    FullRedrawReason::DynamicContent,
                );
                merged_logical.to_physical(frame.scale, pixels, merged_reason)
            }
        } else {
            let reason = if recreated {
                if frame.previous_revision == 0 {
                    FullRedrawReason::FirstFrame
                } else {
                    FullRedrawReason::ResizeOrDeviceChange
                }
            } else {
                FullRedrawReason::RevisionMismatch
            };
            (DamageRect::Full, reason)
        };
        Some(RetainedDamagePlan {
            damage,
            full_reason,
        })
    }

    /// Builds frame stats when a retained backing already matches the installed revision.
    pub(crate) fn retained_skip_output(
        &self,
        pixels: PixelSize,
        mode: BackingPresentMode,
    ) -> PlaybackOutput {
        let (picture_cache_bytes, picture_cache_peak_bytes, shadow_cache_bytes) =
            self.device.as_ref().map_or((0, 0, 0), |device| {
                let pic_cache = device.picture_cache.borrow();
                (
                    pic_cache.bytes() as u64,
                    pic_cache.peak_bytes() as u64,
                    device.shadow_cache.borrow().bytes() as u64,
                )
            });
        PlaybackOutput {
            stats: RenderStats {
                partial_redraw: true,
                damage_area_pct: 0.0,
                full_redraw_reason: FullRedrawReason::None,
                picture_cache_bytes,
                picture_cache_peak_bytes,
                shadow_cache_bytes,
                backing_texture_bytes: backing_texture_bytes(pixels),
                pooled_texture_bytes: picture_cache_bytes,
                direct_present: mode.is_direct(),
                ..Default::default()
            },
            effect_failures: Vec::new(),
        }
    }

    /// Encodes the installed frame into a retained backing surface according to `plan`.
    pub(crate) fn encode_retained_surface(
        &mut self,
        surface: &mut Surface,
        pixels: PixelSize,
        plan: RetainedDamagePlan,
        mode: BackingPresentMode,
    ) -> (PlaybackOutput, Duration) {
        let encode_start = Instant::now();
        let scale = self.frame.as_ref().map_or(1.0, |frame| frame.scale);
        let draw_plan = plan.into_draw_plan(pixels, scale);
        let backing_bytes = backing_texture_bytes(pixels);
        let out = match draw_plan {
            RetainedDrawPlan::Skip => self.retained_skip_output(pixels, mode),
            RetainedDrawPlan::Partial {
                clip,
                logical_damage,
                fraction,
            } => {
                let mut out =
                    self.encode_frame_slice(surface, pixels, None, Some(clip), logical_damage);
                out.stats.partial_redraw = true;
                #[expect(
                    clippy::cast_possible_truncation,
                    reason = "percentage in 0.0..=100.0 fits cleanly in f32"
                )]
                {
                    out.stats.damage_area_pct = (fraction * 100.0) as f32;
                }
                out.stats.full_redraw_reason = FullRedrawReason::None;
                out.stats.backing_texture_bytes = backing_bytes;
                out.stats.direct_present = mode.is_direct();
                out
            }
            RetainedDrawPlan::Full { reason } => {
                let mut out = self.encode_frame_slice(surface, pixels, None, None, None);
                out.stats.partial_redraw = false;
                out.stats.damage_area_pct = 100.0;
                out.stats.full_redraw_reason = reason;
                out.stats.backing_texture_bytes = backing_bytes;
                out.stats.direct_present = mode.is_direct();
                out
            }
        };
        (out, encode_start.elapsed())
    }

    /// Encodes the full installed frame directly onto a swapchain surface.
    #[cfg_attr(
        not(any(target_os = "ios", target_os = "macos", target_os = "android")),
        expect(dead_code, reason = "direct surface encoding is used by GPU backends")
    )]
    pub(crate) fn encode_direct_surface(
        &mut self,
        surface: &mut Surface,
        pixels: PixelSize,
    ) -> (PlaybackOutput, Duration) {
        let encode_start = Instant::now();
        let mut out = if self.frame.is_some() {
            self.encode_frame_slice(surface, pixels, None, None, None)
        } else {
            surface.canvas().clear(Color::TRANSPARENT);
            PlaybackOutput::default()
        };
        out.stats.direct_present = BackingPresentMode::Direct.is_direct();
        (out, encode_start.elapsed())
    }

    /// Encodes the installed frame (or a platform-view layer subset) into `surface`.
    pub(crate) fn encode_frame_slice(
        &mut self,
        surface: &mut Surface,
        pixels: PixelSize,
        subset: Option<&FxHashSet<LayerId>>,
        clip: Option<Rect>,
        damage_override: Option<Rect>,
    ) -> PlaybackOutput {
        let elapsed_secs = self.elapsed_shader_time_secs();
        let (Some(device), Some(frame)) = (self.device.as_ref(), self.frame.as_ref()) else {
            surface.canvas().clear(Color::TRANSPARENT);
            return PlaybackOutput::default();
        };
        let mut pic_cache = device.picture_cache.borrow_mut();
        pic_cache.begin_frame();
        let mut shadow_cache = device.shadow_cache.borrow_mut();
        let damage_logical =
            damage_override.or_else(|| damage::viewport_logical_rect(pixels, frame.scale));
        let saved = clip.map(|sk_clip| {
            let count = surface.canvas().save();
            surface
                .canvas()
                .clip_rect(sk_clip, ClipOp::Intersect, false);
            count
        });
        surface.canvas().clear(Color::TRANSPARENT);
        let out = playback::render_tree_slice(
            surface,
            &frame.tree,
            Some(&frame.picture_index),
            &self.fonts,
            &device.textures.entries,
            &mut self.effects,
            &mut self.path_cache,
            &mut self.text_cache,
            &mut shadow_cache,
            Some(&mut pic_cache),
            &frame.compositor_overrides,
            &frame.shader_uniform_overrides,
            subset,
            damage_logical,
            Some(&frame.bounds),
            frame.scale,
            pixels,
            elapsed_secs,
        );
        if let Some(count) = saved {
            surface.canvas().restore_to_count(count);
        }
        out
    }

    /// Marks `backing` valid for the currently installed frame revision and texture epoch.
    pub(crate) fn mark_backing_valid(&self, backing: &mut RetainedBackingState) {
        if let Some(frame) = self.frame.as_ref() {
            backing.revision = Some(frame.revision);
            backing.valid_texture_epoch = self.texture_mutation_epoch;
        }
    }

    /// Applies a submitted frame's GPU completion contract to the retirement queue.
    #[cfg_attr(
        not(any(target_os = "ios", target_os = "macos", target_os = "android", test)),
        expect(
            dead_code,
            reason = "GPU frame completion helper is used by GPU backends and tests"
        )
    )]
    pub(crate) fn finish_gpu_frame(&mut self, plan: CompletionPlan) {
        let Some(device) = self.device.as_mut() else {
            return;
        };
        match plan {
            CompletionPlan::Immediate => {
                device.finish_frame(FrameCompletion::Immediate);
            }
            CompletionPlan::Async(wait_fn) => {
                let done = device.retirements.schedule_wait(wait_fn);
                device.finish_frame(FrameCompletion::Async(done));
            }
            CompletionPlan::RequiresGpuDrain => {
                if !device.needs_async_frame_completion() {
                    device.finish_frame(FrameCompletion::Immediate);
                } else if device.try_sync_idle() {
                    device.retirements.note_device_drained();
                    device.finish_frame(FrameCompletion::Immediate);
                } else {
                    device.finish_frame(FrameCompletion::HoldUntilDeviceDrain);
                }
            }
        }
    }

    /// Records frame statistics and effect failures produced by a present pass.
    pub(crate) fn record_present_outcome(&mut self, outcome: PresentOutcome) {
        if let Some(damage) = outcome.damage {
            self.stats.damage = damage;
        }
        self.stats.render = outcome.render;
        self.stats.encode = outcome.encode;
        self.stats.flush = outcome.flush;
        self.stats.queue_submit = outcome.queue_submit;
        self.stats.submit_done = outcome.submit_done;
        self.stats.surface_present = outcome.surface_present;
        self.effect_failures = outcome.effect_failures;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;
    use crate::fonts::FontLibrary;
    use crate::status::RasterOptions;
    use crate::textures::GpuImage;

    struct FlagLease(Arc<AtomicBool>);

    impl Drop for FlagLease {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Release);
        }
    }

    #[test]
    fn requires_gpu_drain_without_backend_holds_lease_until_drain_note() {
        let mut raster = Rasterizer::headless(RasterOptions::default(), FontLibrary::default())
            .unwrap_or_else(|err| panic!("headless rasterizer: {err}"));
        let dropped = Arc::new(AtomicBool::new(false));
        let info = skia_safe::ImageInfo::new(
            (1, 1),
            skia_safe::ColorType::RGBA8888,
            skia_safe::AlphaType::Premul,
            Some(skia_safe::ColorSpace::new_srgb()),
        );
        let mut surf = skia_safe::surfaces::raster(&info, None, None)
            .unwrap_or_else(|| panic!("raster surface"));
        let generation = raster
            .device
            .as_ref()
            .map(|d| d.generation)
            .unwrap_or_else(|| panic!("device"));
        let img = GpuImage::from_external(
            generation,
            surf.image_snapshot(),
            1,
            1,
            4,
            Arc::new(FlagLease(Arc::clone(&dropped))),
        );
        raster.install_uploaded("ext://video-0", &img);
        drop(img);

        // No GPU backend is attached, so try_sync_idle() returns false and leases must stay held.
        raster.finish_gpu_frame(CompletionPlan::RequiresGpuDrain);
        raster.forget_texture("ext://video-0");
        assert!(
            !dropped.load(Ordering::Acquire),
            "lease must not drop when synchronous GPU drain failed"
        );
        assert!(raster.poll_retired_leases());

        // Subsequent immediate frame must not bypass the drain-blocked fence.
        raster.finish_gpu_frame(CompletionPlan::Immediate);
        assert!(
            !dropped.load(Ordering::Acquire),
            "immediate frame must not bypass HoldUntilDeviceDrain"
        );

        // Once the device is noted as drained, polling releases the lease.
        if let Some(device) = raster.device.as_mut() {
            device.retirements.note_device_drained();
        }
        assert!(!raster.poll_retired_leases());
        assert!(dropped.load(Ordering::Acquire));
    }

    #[test]
    fn async_completion_plan_releases_lease_when_wait_finishes() {
        let mut raster = Rasterizer::headless(RasterOptions::default(), FontLibrary::default())
            .unwrap_or_else(|err| panic!("headless rasterizer: {err}"));
        let dropped = Arc::new(AtomicBool::new(false));
        let info = skia_safe::ImageInfo::new(
            (1, 1),
            skia_safe::ColorType::RGBA8888,
            skia_safe::AlphaType::Premul,
            Some(skia_safe::ColorSpace::new_srgb()),
        );
        let mut surf = skia_safe::surfaces::raster(&info, None, None)
            .unwrap_or_else(|| panic!("raster surface"));
        let generation = raster
            .device
            .as_ref()
            .map(|d| d.generation)
            .unwrap_or_else(|| panic!("device"));
        let img = GpuImage::from_external(
            generation,
            surf.image_snapshot(),
            1,
            1,
            4,
            Arc::new(FlagLease(Arc::clone(&dropped))),
        );
        raster.install_uploaded("ext://video-1", &img);
        drop(img);

        let done = Arc::new(AtomicBool::new(false));
        let done_signal = Arc::clone(&done);
        raster.finish_gpu_frame(CompletionPlan::Async(Box::new(move || {
            done_signal.store(true, Ordering::Release);
        })));
        raster.forget_texture("ext://video-1");

        let deadline = Instant::now() + Duration::from_secs(2);
        // Poll until the background waiter has also flipped the retirement queue's
        // completion flag (which runs immediately after `wait_fn` returns).
        while raster.poll_retired_leases() && Instant::now() < deadline {
            std::thread::yield_now();
        }
        assert!(done.load(Ordering::Acquire));
        assert!(!raster.poll_retired_leases());
        assert!(dropped.load(Ordering::Acquire));
    }

    #[test]
    fn drawable_damage_history_unions_intervening_revisions_and_falls_back_safely() {
        let pixels = PixelSize::new(400, 300);
        let mut hist: DrawableDamageHistory<u32> = DrawableDamageHistory::new();

        // Frame 1: Full redraw into backing -> unknown drawable 0 must full-blit.
        hist.record_backing_write(DamageRect::Full);
        assert_eq!(hist.plan_blit(0, pixels), None);
        hist.mark_presented(0);

        // Frame 2: Partial rect [10, 20, 40, 30] -> unknown drawable 1 must full-blit.
        hist.record_backing_write(DamageRect::Rect([10, 20, 40, 30]));
        assert_eq!(hist.plan_blit(1, pixels), None);
        hist.mark_presented(1);

        // Frame 3: Partial rect [100, 50, 20, 40] -> drawable 0 missed frames 2 and 3,
        // so it must blit the union [10, 20]..[120, 90] = [10, 20, 110, 70].
        hist.record_backing_write(DamageRect::Rect([100, 50, 20, 40]));
        assert_eq!(hist.plan_blit(0, pixels), Some([10, 20, 110, 70]));
        hist.mark_presented(0);

        // Frame 4: Partial rect [10, 10, 20, 20] -> drawable 1 missed frames 3 and 4,
        // union of [100, 50, 20, 40] and [10, 10, 20, 20] = [10, 10, 110, 80].
        hist.record_backing_write(DamageRect::Rect([10, 10, 20, 20]));
        assert_eq!(hist.plan_blit(1, pixels), Some([10, 10, 110, 80]));
        hist.mark_presented(1);

        // If any intervening revision was Full, fallback to full blit.
        hist.record_backing_write(DamageRect::Full);
        hist.record_backing_write(DamageRect::Rect([0, 0, 10, 10]));
        assert_eq!(hist.plan_blit(0, pixels), None);
        hist.mark_presented(0);

        // Overflowing history ring (> 8 revisions) falls back to full blit for stale drawable 1.
        for i in 0..9i32 {
            hist.record_backing_write(DamageRect::Rect([i, 0, 5, 5]));
        }
        assert_eq!(hist.plan_blit(1, pixels), None);

        // Reset invalidates all drawables.
        hist.reset();
        hist.record_backing_write(DamageRect::Rect([10, 10, 20, 20]));
        assert_eq!(hist.plan_blit(0, pixels), None);
    }
}
