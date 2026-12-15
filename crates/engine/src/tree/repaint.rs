//! Opt-in accounting for scene recording and remote diagnostic overlays.

use rustc_hash::FxHashMap;

use super::{NodeId, Rect, Tree};
use crate::input::{Phase, PointerEvent};
use crate::scene::{Command, PictureId};

pub use crate::session::{
    FRAME_REPAINT_CAP, FrameRepaintBatch, FrameRepaintRecord, NodeRepaintStats, PaintPath,
    PickedViewEvent, RemoteOverlayConfig, RepaintReason,
};

#[derive(Default)]
pub(super) struct RemoteOverlayState {
    config: RemoteOverlayConfig,
    rainbow: Vec<RainbowBox>,
    picked: Option<PickedViewEvent>,
}

struct RainbowBox {
    rect: Rect,
    path: PaintPath,
    frames: u8,
}

const RAINBOW_FRAMES: u8 = 24;
pub(super) const OVERLAY_PICTURE_ID: PictureId = PictureId(u64::MAX - 1);

#[derive(Default)]
pub(super) struct RepaintTracker {
    frame: u64,
    nodes: FxHashMap<NodeId, NodeRepaintStats>,
    staged: FxHashMap<NodeId, RepaintReason>,
    events: FxHashMap<NodeId, (PaintPath, Option<PictureId>, usize)>,
    /// Nodes contributing commands to the current sequential picture run.
    pub(super) run_members: Vec<NodeId>,
    batch: Option<FrameRepaintBatch>,
}

impl RemoteOverlayState {
    pub(super) fn set_config(
        &mut self,
        config: RemoteOverlayConfig,
    ) -> Option<RemoteOverlayConfig> {
        let previous = self.config;
        if previous == config {
            return None;
        }
        self.config = config;
        if !config.repaint_rainbow {
            self.rainbow.clear();
        }
        Some(previous)
    }

    pub(super) fn is_animating(&self) -> bool {
        !self.rainbow.is_empty()
    }

    pub(super) fn is_visible(&self) -> bool {
        self.config.highlight.is_some() || self.config.repaint_rainbow
    }

    pub(super) fn take_picked(&mut self) -> Option<PickedViewEvent> {
        self.picked.take()
    }

    pub(super) fn emit_commands(
        &mut self,
        highlight: Option<Rect>,
        repaint_batch: Option<&FrameRepaintBatch>,
    ) -> Vec<Command> {
        if self.config.repaint_rainbow
            && let Some(batch) = repaint_batch
        {
            self.rainbow.extend(
                batch
                    .entries
                    .iter()
                    .filter(|entry| entry.rect.w > 0.0 && entry.rect.h > 0.0)
                    .take(32)
                    .map(|entry| RainbowBox {
                        rect: entry.rect,
                        path: entry.path,
                        frames: RAINBOW_FRAMES,
                    }),
            );
            let excess = self.rainbow.len().saturating_sub(64);
            self.rainbow.drain(..excess);
        }
        // Retain zero-frame markers until the next record clears their last outline.
        self.rainbow.retain(|marker| marker.frames > 0);
        let mut commands = Vec::new();
        for marker in &mut self.rainbow {
            if marker.frames > 0 {
                let mut stroke = match marker.path {
                    PaintPath::FastLayerPatch => [76, 201, 140, 255],
                    PaintPath::PicturePatch => [255, 195, 73, 255],
                    PaintPath::FullPictureRebuild => [255, 112, 98, 255],
                    PaintPath::CanvasRedraw => [188, 136, 255, 255],
                };
                stroke[3] =
                    u8::try_from(u16::from(marker.frames) * 255 / u16::from(RAINBOW_FRAMES))
                        .unwrap_or(255);
                commands.push(outline(marker.rect, [0; 4], stroke));
                marker.frames -= 1;
            }
        }
        if let Some(rect) = highlight {
            commands.push(outline(rect, [56, 139, 253, 41], [56, 139, 253, 255]));
        }
        commands
    }
}

impl RepaintTracker {
    pub(super) fn retire(&mut self, index: u32) {
        self.nodes.retain(|node, _| node.index != index);
        self.staged.retain(|node, _| node.index != index);
        self.events.retain(|node, _| node.index != index);
    }

    pub(super) fn stage(&mut self, node: NodeId, reason: RepaintReason) {
        let staged = self.staged.entry(node).or_default();
        let first_layout = reason.contains(RepaintReason::LAYOUT_GEOMETRY)
            && !staged.contains(RepaintReason::LAYOUT_GEOMETRY);
        *staged |= reason;
        if first_layout {
            self.stats(node).total_layouts += 1;
        }
    }

    pub(super) fn commit(
        &mut self,
        node: NodeId,
        path: PaintPath,
        picture: Option<PictureId>,
        commands: usize,
    ) {
        let entry = self.events.entry(node).or_insert((path, picture, commands));
        if path > entry.0 || (path == entry.0 && picture.is_some()) {
            *entry = (path, picture, commands);
        }
    }

    pub(super) fn finish_batch(
        &mut self,
        mut describe: impl FnMut(NodeId) -> Option<(&'static str, Option<Rect>)>,
    ) {
        let total_repainted_views = self.events.len();
        let mut path_counts = [0; 4];
        let frame = self.frame;
        let mut events = std::mem::take(&mut self.events);
        let mut ranked = Vec::with_capacity(events.len());
        for (node, (path, picture_id, command_count)) in events.drain() {
            let Some((kind, rect)) = describe(node) else {
                continue;
            };
            let reason = self.staged.remove(&node);
            let stats = self.stats(node);
            let reason = reason.unwrap_or({
                if stats.total_repaints == 0 {
                    RepaintReason::INITIAL_MOUNT
                } else {
                    RepaintReason::ANCESTOR_INVALIDATED
                }
            });
            let path = if reason.contains(RepaintReason::CANVAS_CALLBACK)
                && path != PaintPath::FastLayerPatch
            {
                PaintPath::CanvasRedraw
            } else {
                path
            };
            let elapsed = frame.saturating_sub(stats.last_frame);
            stats.recent_mask = if elapsed >= 64 {
                1
            } else {
                (stats.recent_mask << elapsed) | 1
            };
            stats.total_repaints += 1;
            stats.last_frame = frame;
            stats.last_path = Some(path);
            stats.last_reason = reason;
            stats.path_counts[path as usize] += 1;
            path_counts[path as usize] += 1;
            if let Some(rect) = rect {
                ranked.push((node, kind, rect, path, reason, picture_id, command_count));
            }
        }
        self.events = events;
        self.staged.clear();
        ranked.sort_unstable_by(|left, right| {
            right
                .3
                .cmp(&left.3)
                .then_with(|| (right.2.w * right.2.h).total_cmp(&(left.2.w * left.2.h)))
                .then_with(|| left.0.to_raw().cmp(&right.0.to_raw()))
        });
        self.batch = (total_repainted_views > 0).then(|| FrameRepaintBatch {
            frame_number: frame,
            total_repainted_views,
            overflow_count: total_repainted_views.saturating_sub(FRAME_REPAINT_CAP),
            path_counts,
            entries: ranked
                .into_iter()
                .take(FRAME_REPAINT_CAP)
                .map(
                    |(node, kind, rect, path, reason, picture_id, command_count)| {
                        FrameRepaintRecord {
                            node,
                            kind,
                            rect,
                            path,
                            reason,
                            picture_id,
                            command_count,
                            source: None,
                        }
                    },
                )
                .collect(),
        });
    }

    pub(super) fn leaderboard(&self, limit: usize) -> Vec<NodeRepaintStats> {
        let mut items: Vec<_> = self.nodes.values().cloned().collect();
        for item in &mut items {
            let elapsed = self.frame.saturating_sub(item.last_frame);
            item.recent_mask = if elapsed >= 64 {
                0
            } else {
                item.recent_mask << elapsed
            };
        }
        items.sort_unstable_by_key(|item| {
            (
                std::cmp::Reverse(item.recent_mask.count_ones()),
                std::cmp::Reverse(item.total_repaints),
                item.node.to_raw(),
            )
        });
        items.truncate(limit);
        items
    }

    pub(super) fn stats_of(&self, node: NodeId) -> Option<&NodeRepaintStats> {
        self.nodes.get(&node)
    }

    pub(super) fn take_batch(&mut self) -> Option<FrameRepaintBatch> {
        self.batch.take()
    }

    fn stats(&mut self, node: NodeId) -> &mut NodeRepaintStats {
        self.nodes.entry(node).or_insert(NodeRepaintStats {
            node,
            total_repaints: 0,
            total_layouts: 0,
            path_counts: [0; 4],
            last_frame: 0,
            last_path: None,
            last_reason: RepaintReason::empty(),
            recent_mask: 0,
        })
    }
}

impl Tree {
    /// Activates accounting at a UI frame boundary. Detached generations are discarded.
    pub fn begin_repaint_frame(&mut self, enabled: bool, frame_number: u64) {
        if enabled || self.debug.overlay.config.repaint_rainbow {
            let tracker = self.debug.repaint.get_or_insert_with(Box::default);
            tracker.frame = frame_number;
        } else {
            self.debug.repaint = None;
        }
    }

    pub(super) fn stage_repaint(&mut self, node: NodeId, reason: RepaintReason) {
        if self.debug.repaint.is_none() || self.is_debug_owned(node) {
            return;
        }
        if let Some(tracker) = self.debug.repaint.as_mut() {
            tracker.stage(node, reason);
        }
    }

    pub(super) fn commit_repaint(
        &mut self,
        node: NodeId,
        path: PaintPath,
        picture: Option<PictureId>,
        commands: usize,
    ) {
        if self.debug.repaint.is_none() || self.is_debug_owned(node) {
            return;
        }
        if let Some(tracker) = self.debug.repaint.as_mut() {
            tracker.commit(node, path, picture, commands);
        }
    }

    pub(super) fn commit_picture_repaint(
        &mut self,
        owner: NodeId,
        path: PaintPath,
        picture: PictureId,
        commands: usize,
    ) {
        let Some(tracker) = self.debug.repaint.as_ref() else {
            return;
        };
        let affected: Vec<_> = tracker
            .staged
            .keys()
            .copied()
            .filter(|node| *node != owner && self.recording_owner(*node) == Some(owner))
            .collect();
        self.commit_repaint(owner, path, Some(picture), commands);
        for node in affected {
            self.commit_repaint(node, path, Some(picture), commands);
        }
    }

    fn recording_owner(&self, mut node: NodeId) -> Option<NodeId> {
        loop {
            let parent = self.get(node)?.parent();
            if parent.is_none() || self.renders_layer_node(node) || self.is_picture_owner(node) {
                return Some(node);
            }
            node = parent?;
        }
    }

    pub(super) fn finish_repaints(&mut self) {
        let Some(mut tracker) = self.debug.repaint.take() else {
            return;
        };
        tracker.finish_batch(|node| {
            let kind = self.get(node)?.kind_name();
            Some((kind, self.scene_rect(node).ok()))
        });
        self.debug.repaint = Some(tracker);
    }

    /// Takes the completed recording batch for delivery to the host.
    pub fn take_repaints(&mut self) -> Option<FrameRepaintBatch> {
        self.debug.repaint.as_mut()?.take_batch()
    }

    /// Ranks live views by recent frequency, then lifetime frequency.
    pub fn repaint_leaderboard(&self, limit: usize) -> Vec<NodeRepaintStats> {
        self.debug
            .repaint
            .as_ref()
            .map_or_else(Vec::new, |tracker| tracker.leaderboard(limit))
    }

    pub(super) fn repaint_stats(&self, node: NodeId) -> Option<&NodeRepaintStats> {
        self.debug.repaint.as_ref()?.stats_of(node)
    }

    /// Replaces the diagnostic controls and requests a fresh scene if needed.
    pub fn set_remote_overlay(&mut self, config: RemoteOverlayConfig) {
        let Some(previous) = self.debug.overlay.set_config(config) else {
            return;
        };
        if previous.layout_scan != config.layout_scan {
            self.scan_overflow();
            if !self.debug_scan_enabled() {
                self.debug.issues.clear();
                self.debug.new_issues.clear();
                self.debug.seen_issues.clear();
            }
        }
        if previous.highlight != config.highlight
            || previous.repaint_rainbow != config.repaint_rainbow
        {
            self.paint_layer_value();
        }
    }

    pub(super) fn remote_scan_enabled(&self) -> bool {
        self.debug.overlay.config.layout_scan
    }

    /// True while diagnostic marks need a new opacity or removal frame.
    pub fn overlay_animating(&self) -> bool {
        self.debug.overlay.is_animating()
    }

    #[doc(hidden)]
    pub fn overlay_visible(&self) -> bool {
        #[cfg(debug_assertions)]
        if self.debug.dev_error.is_some() {
            return true;
        }
        self.debug.overlay.is_visible()
    }

    pub fn advance_overlay(&mut self) {
        if self.overlay_animating() {
            self.paint_layer_value();
        }
    }

    pub(super) fn pick_remote_pointer(&mut self, event: PointerEvent) -> bool {
        if !self.debug.overlay.config.pick_mode {
            return false;
        }
        if matches!(event.phase, Phase::Down | Phase::Move | Phase::Up) {
            let chain = self.debug_probe_chain(event.x, event.y);
            let next = RemoteOverlayConfig {
                highlight: chain.last().copied(),
                ..self.debug.overlay.config
            };
            self.set_remote_overlay(next);
            self.debug.overlay.picked = Some(PickedViewEvent {
                chain,
                x: event.x,
                y: event.y,
                final_pick: event.phase == Phase::Up,
            });
        }
        true
    }

    pub fn take_picked_view(&mut self) -> Option<PickedViewEvent> {
        self.debug.overlay.take_picked()
    }

    pub(super) fn overlay_commands(&mut self) -> Vec<Command> {
        let highlight = self
            .debug
            .overlay
            .config
            .highlight
            .filter(|node| !self.is_debug_owned(*node))
            .and_then(|node| self.scene_rect(node).ok());
        let batch = self
            .debug
            .repaint
            .as_ref()
            .and_then(|tracker| tracker.batch.as_ref());
        let mut commands = self.debug.overlay.emit_commands(highlight, batch);
        #[cfg(debug_assertions)]
        self.record_dev_error(&mut commands);
        commands
    }
}

fn outline(rect: Rect, color: [u8; 4], stroke_color: [u8; 4]) -> Command {
    Command::Rect {
        x: rect.x,
        y: rect.y,
        w: rect.w,
        h: rect.h,
        corner_radius: 0.0,
        color,
        stroke_width: 1.5,
        stroke_color,
        stroke_style: crate::scene::StrokeLineStyle::Solid,
        gradient: None,
        shadow: None,
        box_shadows: Default::default(),
    }
}
