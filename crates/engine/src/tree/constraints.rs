//! Geometry relationships resolved after flow layout and scrolling.
use std::collections::HashMap;

use super::{NodeId, SubtreeSpace, Tree};
use crate::{Error, Rect};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Top,
    Bottom,
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnchorAlign {
    Start,
    Center,
    End,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AnchorBoundary {
    Viewport,
    SafeArea,
    Node(NodeId),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AnchorTarget {
    Node(NodeId),
    Point { x: f32, y: f32 },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AnchorConstraint {
    pub anchor: AnchorTarget,
    pub side: Side,
    pub align: AnchorAlign,
    pub offset: [f32; 2],
    pub flip: bool,
    pub shift: bool,
    pub match_width: bool,
    pub boundary: AnchorBoundary,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BoundsLinkMode {
    Underline { height: f32, inset_x: f32 },
    Fill { inset: f32 },
    MatchRect,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BoundsLink {
    pub target: NodeId,
    pub space: NodeId,
    pub mode: BoundsLinkMode,
    pub animate: Option<(f32, f32)>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Constraint {
    Anchor(AnchorConstraint),
    Bounds(BoundsLink),
}

impl Constraint {
    fn dependencies(self) -> [Option<NodeId>; 2] {
        match self {
            Self::Anchor(spec) => [
                match spec.anchor {
                    AnchorTarget::Node(id) => Some(id),
                    AnchorTarget::Point { .. } => None,
                },
                if let AnchorBoundary::Node(id) = spec.boundary {
                    Some(id)
                } else {
                    None
                },
            ],
            Self::Bounds(spec) => [Some(spec.target), Some(spec.space)],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NodeRectChange {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub scene_x: f32,
    pub scene_y: f32,
    pub content_w: f32,
    pub content_h: f32,
}

struct BoundsMotion {
    from: [f32; 4],
    target: Option<[f32; 4]>,
    started: f64,
    stiffness: f32,
    damping: f32,
}

impl BoundsMotion {
    fn sample(&mut self, target: [f32; 4], clock: f64) -> Option<[f32; 4]> {
        use crate::motion::{Simulation, Spring};
        if self
            .target
            .replace(target)
            .is_some_and(|previous| previous != target)
        {
            return None;
        }
        let elapsed = (clock - self.started).max(0.);
        let mut values = target;
        let mut settled = true;
        for (i, value) in values.iter_mut().enumerate() {
            let spring = Spring {
                x0: self.from[i],
                v0: 0.,
                target: *value,
                stiffness: self.stiffness,
                damping: self.damping,
            };
            if !spring.done(elapsed) {
                *value = spring.x(elapsed);
                settled = false;
            }
        }
        (!settled).then_some(values)
    }
}

#[derive(Default)]
pub(super) struct Constraints {
    pub(super) resized_pages: HashMap<NodeId, u32>,
    entries: Vec<(NodeId, Constraint)>,
    pagers: HashMap<NodeId, (NodeId, Vec<NodeId>)>,
    measured: HashMap<NodeId, (u64, f32)>,
    epoch: Option<u64>,
    observed: HashMap<NodeId, Option<NodeRectChange>>,
    observed_epoch: Option<u64>,
    bounds_motion: HashMap<NodeId, BoundsMotion>,
}

impl Constraints {
    pub(super) fn animating(&self) -> bool {
        !self.bounds_motion.is_empty()
    }
    pub(super) fn finish_motions(&mut self) {
        if self.animating() {
            self.bounds_motion.clear();
            self.epoch = None;
        }
    }
    pub(super) fn forget(&mut self, node: NodeId) {
        self.entries.retain(|(id, c)| {
            let keep = *id != node && !c.dependencies().contains(&Some(node));
            if !keep {
                self.bounds_motion.remove(id);
            }
            keep
        });
        self.pagers.retain(|id, (pager, targets)| {
            *id != node && *pager != node && !targets.contains(&node)
        });
        self.resized_pages.remove(&node);
        self.measured.remove(&node);
        self.observed.remove(&node);
    }
}

impl Tree {
    /// Bind page fractions to the ordered target rectangles of a bounds indicator.
    pub fn set_bounds_pager(
        &mut self,
        marker: NodeId,
        pager: Option<(NodeId, Vec<NodeId>)>,
    ) -> Result<(), Error> {
        self.node(marker)?;
        if let Some((scroll, targets)) = &pager {
            self.scroll_offset(*scroll)?;
            for target in targets {
                self.node(*target)?;
            }
        }
        if self.constraints.pagers.get(&marker) != pager.as_ref() {
            if let Some(binding) = pager {
                self.constraints.pagers.insert(marker, binding);
            } else {
                self.constraints.pagers.remove(&marker);
            }
            self.constraints.epoch = None;
            self.mark_paint();
        }
        Ok(())
    }

    fn indicator_bounds(
        &self,
        marker: NodeId,
        link: BoundsLink,
        parent: NodeId,
    ) -> Result<Option<Rect>, Error> {
        if let Some((pager, targets)) = self.constraints.pagers.get(&marker) {
            let width = self.node(*pager)?.w;
            if width > 0. && !targets.is_empty() {
                let page =
                    (self.scroll_offset(*pager)?.0 / width).clamp(0., (targets.len() - 1) as f32);
                #[allow(
                    clippy::cast_possible_truncation,
                    reason = "The bounded nonnegative page fraction indexes adjacent rectangles."
                )]
                let first = (page as usize).min(targets.len() - 1);
                let last = (first + usize::from(page.fract() > 0.)).min(targets.len() - 1);
                let fraction = page.fract();
                if self.contains(link.space, targets[first])
                    && self.contains(link.space, targets[last])
                    && let Some(a) = self.relative_bounds(targets[first], parent)?
                {
                    if first == last {
                        return Ok(Some(a));
                    }
                    if let Some(b) = self.relative_bounds(targets[last], parent)? {
                        let mix = |x: f32, y: f32| x + (y - x) * fraction;
                        return Ok(Some(Rect {
                            x: mix(a.x, b.x),
                            y: mix(a.y, b.y),
                            w: mix(a.w, b.w),
                            h: mix(a.h, b.h),
                        }));
                    }
                }
            }
        }
        self.relative_bounds(link.target, parent)
    }

    pub fn set_constraint(
        &mut self,
        id: NodeId,
        constraint: Option<Constraint>,
    ) -> Result<(), Error> {
        self.node(id)?;
        if self
            .constraints
            .entries
            .iter()
            .find(|(n, _)| *n == id)
            .map(|(_, c)| *c)
            == constraint
        {
            return Ok(());
        }
        let mut pending = self.constraints.entries.clone();
        pending.retain(|(node, _)| *node != id);
        if let Some(spec) = constraint {
            for dep in spec.dependencies().into_iter().flatten() {
                self.node(dep)?;
            }
            pending.push((id, spec));
        }
        let mut ordered = Vec::with_capacity(pending.len());
        while !pending.is_empty() {
            let ready = pending
                .iter()
                .position(|(node, spec)| {
                    !pending.iter().any(|(other, _)| {
                        (*node != *other && self.contains(*other, *node))
                            || spec
                                .dependencies()
                                .into_iter()
                                .flatten()
                                .any(|dep| self.contains(*other, dep))
                    })
                })
                .ok_or(Error::NotAChild)?;
            ordered.push(pending.remove(ready));
        }
        let old = self
            .constraints
            .entries
            .iter()
            .find_map(|(n, c)| if *n == id { Some(*c) } else { None });
        let motion = match (old, constraint) {
            (Some(Constraint::Bounds(previous)), Some(Constraint::Bounds(next)))
                if previous.target != next.target =>
            {
                let node = self.node(id)?;
                next.animate
                    .filter(|(k, d)| k.is_finite() && *k > 0. && d.is_finite() && *d > 0.)
                    .map(|(stiffness, damping)| BoundsMotion {
                        from: [node.x, node.y, node.w, node.h],
                        target: None,
                        started: self.clock_ms,
                        stiffness,
                        damping,
                    })
            }
            _ => None,
        };
        if let Some(motion) = motion {
            self.constraints.bounds_motion.insert(id, motion);
        } else {
            self.constraints.bounds_motion.remove(&id);
        }
        self.constraints.entries = ordered;
        self.constraints.measured.remove(&id);
        self.constraints.epoch = None;
        self.node_mut(id)?
            .layout_flags
            .insert(super::node::LayoutFlags::BOUNDARY_DIRTY);
        self.mark_layout_from(id);
        Ok(())
    }

    pub fn solve_post_layout_constraints(&mut self) -> Result<(), Error> {
        for (id, page) in std::mem::take(&mut self.constraints.resized_pages) {
            let width = self.node(id)?.w;
            let (_, y) = self.scroll_offset(id)?;
            self.stop_scroll(id)?;
            self.set_scroll_offset(id, page as f32 * width, y)?;
        }
        if !self.laid_out
            || self.constraints.entries.is_empty()
            || (!self.constraints.animating()
                && self.constraints.epoch == Some(self.canvas_geometry_epoch))
        {
            return Ok(());
        }
        for i in 0..self.constraints.entries.len() {
            let (id, constraint) = self.constraints.entries[i];
            let Some(parent) = self.node(id)?.parent else {
                self.constraints.bounds_motion.remove(&id);
                continue;
            };
            let local = match constraint {
                Constraint::Anchor(spec) => {
                    let anchor = match spec.anchor {
                        AnchorTarget::Node(id) => self.scene_rect(id)?,
                        AnchorTarget::Point { x, y } => Rect { x, y, w: 0., h: 0. },
                    };
                    let boundary = self.anchor_boundary(spec.boundary)?;
                    let width = if spec.match_width {
                        anchor.w
                    } else {
                        boundary.w
                    };
                    if self.constraints.measured.get(&id) != Some(&(self.layout_passes, width)) {
                        let space = if spec.match_width {
                            SubtreeSpace::Definite {
                                width,
                                height: None,
                            }
                        } else {
                            SubtreeSpace::CappedMax(width.max(1.0))
                        };
                        self.measure_panel(id, space)?;
                        self.constraints
                            .measured
                            .insert(id, (self.layout_passes, width));
                    }
                    let panel = self.node(id)?;
                    let scene = place_anchor(
                        spec,
                        anchor,
                        boundary,
                        if spec.match_width { width } else { panel.w },
                        panel.h,
                    );
                    self.pointer_local(parent, scene.x, scene.y)
                        .map(|(x, y)| Rect { x, y, ..scene })
                }
                Constraint::Bounds(link) => {
                    if !self.contains(link.space, link.target) || !self.contains(link.space, id) {
                        self.constraints.bounds_motion.remove(&id);
                        continue;
                    }
                    let Some(mut rect) = self.indicator_bounds(id, link, parent)? else {
                        self.constraints.bounds_motion.remove(&id);
                        continue;
                    };
                    match link.mode {
                        BoundsLinkMode::Underline { height, inset_x } => {
                            rect.y += rect.h - height;
                            rect.h = height;
                            rect.x += inset_x;
                            rect.w = (rect.w - inset_x * 2.0).max(0.0);
                        }
                        BoundsLinkMode::Fill { inset } => {
                            rect.x += inset;
                            rect.y += inset;
                            rect.w = (rect.w - inset * 2.0).max(0.0);
                            rect.h = (rect.h - inset * 2.0).max(0.0);
                        }
                        BoundsLinkMode::MatchRect => {}
                    }
                    Some(rect)
                }
            };
            let Some(local) = local else {
                self.constraints.bounds_motion.remove(&id);
                continue;
            };
            let (sx, sy) = self.node(parent)?.scroll_paint();
            let mut rect = [local.x + sx, local.y + sy, local.w, local.h];
            if let Some(motion) = self.constraints.bounds_motion.get_mut(&id) {
                if let Some(sample) = motion.sample(rect, self.clock_ms) {
                    rect = sample;
                } else {
                    self.constraints.bounds_motion.remove(&id);
                }
            }
            let rect = (rect[0], rect[1], rect[2].max(0.), rect[3].max(0.));
            let node = self.node_mut(id)?;
            if (node.x, node.y, node.w, node.h) != rect {
                node.content_w = (node.content_w + rect.2 - node.w).max(0.0);
                node.content_h = (node.content_h + rect.3 - node.h).max(0.0);
                (node.x, node.y, node.w, node.h) = rect;
                self.layout_geometry_epoch = self.layout_geometry_epoch.wrapping_add(1);
                self.repaint_ancestors(id);
                self.semantics_geometry_changed(Some(id));
            }
        }
        self.constraints.epoch = Some(self.canvas_geometry_epoch);
        Ok(())
    }

    fn relative_bounds(&self, target: NodeId, parent: NodeId) -> Result<Option<Rect>, Error> {
        let node = self.node(target)?;
        let (x, y) = self.layout_point(target)?;
        let mut left = f32::INFINITY;
        let mut top = f32::INFINITY;
        let mut right = f32::NEG_INFINITY;
        let mut bottom = f32::NEG_INFINITY;
        for (cx, cy) in [
            (x, y),
            (x + node.w, y),
            (x, y + node.h),
            (x + node.w, y + node.h),
        ] {
            let Some((lx, ly)) = self
                .layout_to_scene(target, cx, cy)
                .and_then(|(sx, sy)| self.pointer_local(parent, sx, sy))
            else {
                return Ok(None);
            };
            left = left.min(lx);
            top = top.min(ly);
            right = right.max(lx);
            bottom = bottom.max(ly);
        }
        Ok(Some(Rect {
            x: left,
            y: top,
            w: right - left,
            h: bottom - top,
        }))
    }

    fn anchor_boundary(&self, boundary: AnchorBoundary) -> Result<Rect, Error> {
        if let AnchorBoundary::Node(node) = boundary {
            return self.scene_rect(node);
        }
        let (vw, vh) = self.viewport.unwrap_or(self.window);
        let (x, y, w, h) = if boundary == AnchorBoundary::SafeArea && self.window.0 > 0.0 {
            let (l, t, r, b) = self.safe;
            (l, t, self.window.0 - l - r, self.window.1 - t - b)
        } else {
            (self.origin.0, self.origin.1, vw, vh)
        };
        Ok(Rect {
            x,
            y,
            w: w.max(0.0),
            h: h.max(0.0),
        })
    }

    pub(super) fn geometry_observer_below(&self, root: NodeId) -> Option<NodeId> {
        self.constraints
            .pagers
            .values()
            .filter(|(pager, targets)| {
                self.contains(root, *pager) || targets.iter().any(|id| self.contains(root, *id))
            })
            .map(|(pager, _)| *pager)
            .chain(
                self.constraints
                    .observed
                    .keys()
                    .copied()
                    .filter(|id| self.contains(root, *id)),
            )
            .chain(self.constraints.entries.iter().filter_map(|(id, spec)| {
                (self.contains(root, *id)
                    || spec
                        .dependencies()
                        .into_iter()
                        .flatten()
                        .any(|dep| self.contains(root, dep)))
                .then_some(*id)
            }))
            .min_by_key(|id| id.to_raw())
    }

    pub fn observe_rect(&mut self, id: NodeId) -> Result<(), Error> {
        self.node(id)?;
        self.constraints.observed.entry(id).or_insert(None);
        self.constraints.observed_epoch = None;
        self.mark_paint();
        Ok(())
    }

    pub fn unobserve_rect(&mut self, id: NodeId) {
        self.constraints.observed.remove(&id);
    }

    pub fn take_rect_changes(&mut self) -> Vec<(NodeId, NodeRectChange)> {
        if !self.laid_out
            || self.constraints.observed.is_empty()
            || self.constraints.observed_epoch == Some(self.canvas_geometry_epoch)
        {
            return Vec::new();
        }
        let mut changes = Vec::new();
        for (&id, previous) in &self.constraints.observed {
            let Some(node) = self.get(id) else {
                continue;
            };
            let Ok(rect) = self.scene_rect(id) else {
                continue;
            };
            let next = NodeRectChange {
                x: node.x,
                y: node.y,
                w: node.w,
                h: node.h,
                scene_x: rect.x,
                scene_y: rect.y,
                content_w: node.content_w,
                content_h: node.content_h,
            };
            if Some(next) != *previous {
                changes.push((id, next));
            }
        }
        for &(id, next) in &changes {
            self.constraints.observed.insert(id, Some(next));
        }
        self.constraints.observed_epoch = Some(self.canvas_geometry_epoch);
        changes
    }
}

fn place_anchor(spec: AnchorConstraint, a: Rect, b: Rect, w: f32, h: f32) -> Rect {
    let factor = match spec.align {
        AnchorAlign::Start => 0.0,
        AnchorAlign::Center => 0.5,
        AnchorAlign::End => 1.0,
    };
    let vertical = matches!(spec.side, Side::Top | Side::Bottom);
    let (before, after, size, start, end, offset) = if vertical {
        (a.y - h, a.y + a.h, h, b.y, b.y + b.h, spec.offset[1])
    } else {
        (a.x - w, a.x + a.w, w, b.x, b.x + b.w, spec.offset[0])
    };
    let (first, opposite) = if matches!(spec.side, Side::Top | Side::Left) {
        (before, after)
    } else {
        (after, before)
    };
    let overflow = |v: f32| (start - v).max(0.0) + (v + size - end).max(0.0);
    let primary = if spec.flip && overflow(opposite - offset) < overflow(first + offset) {
        opposite - offset
    } else {
        first + offset
    };
    let (mut x, mut y) = if vertical {
        (a.x + (a.w - w) * factor + spec.offset[0], primary)
    } else {
        (primary, a.y + (a.h - h) * factor + spec.offset[1])
    };
    if spec.shift {
        x = x.clamp(b.x, (b.x + b.w - w).max(b.x));
        y = y.clamp(b.y, (b.y + b.h - h).max(b.y));
    }
    Rect { x, y, w, h }
}
