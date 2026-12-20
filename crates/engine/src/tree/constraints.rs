//! Geometry relationships resolved after flow layout and scrolling.
use std::collections::{HashMap, VecDeque};

use crate::motion::{Simulation, Spring};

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
    vel: [f32; 4],
    target: Option<[f32; 4]>,
    started: f64,
    stiffness: f32,
    damping: f32,
}

impl BoundsMotion {
    fn spring(&self, axis: usize, target: f32) -> Spring {
        Spring {
            x0: self.from[axis],
            v0: self.vel[axis],
            target,
            stiffness: self.stiffness,
            damping: self.damping,
            threshold: crate::motion::RestThreshold::POINTS,
        }
    }

    fn position_velocity(&self, target: [f32; 4], clock: f64) -> ([f32; 4], [f32; 4]) {
        let elapsed = (clock - self.started).max(0.0);
        let mut pos = target;
        let mut vel = [0.0; 4];
        for (i, value) in pos.iter_mut().enumerate() {
            let spring = self.spring(i, *value);
            *value = spring.x(elapsed);
            vel[i] = spring.dx(elapsed);
        }
        (pos, vel)
    }

    fn sample(&mut self, target: [f32; 4], clock: f64) -> Option<[f32; 4]> {
        if let Some(previous) = self.target
            && previous != target
        {
            (self.from, self.vel) = self.position_velocity(previous, clock);
            self.started = clock;
        }
        self.target = Some(target);
        let elapsed = (clock - self.started).max(0.0);
        let mut values = target;
        let mut settled = true;
        for (i, value) in values.iter_mut().enumerate() {
            let spring = self.spring(i, *value);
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
    observed_epoch: Option<(u64, u64)>,
    constraints_structure_epoch: Option<u64>,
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
            if self.store.nodes.contains(marker, *scroll) {
                return Err(Error::NotAChild);
            }
            for target in targets {
                self.node(*target)?;
                if self.store.nodes.contains(marker, *target) {
                    return Err(Error::NotAChild);
                }
            }
        }
        if self.constraints.pagers.get(&marker) != pager.as_ref() {
            let mut next_pagers = self.constraints.pagers.clone();
            if let Some(binding) = pager {
                next_pagers.insert(marker, binding);
            } else {
                next_pagers.remove(&marker);
            }
            let ordered = self.order_constraints(&self.constraints.entries, &next_pagers)?;
            self.constraints.pagers = next_pagers;
            self.constraints.entries = ordered;
            self.constraints.constraints_structure_epoch = Some(self.store.structure_epoch);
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
    ) -> Result<Option<(Rect, bool)>, Error> {
        if let Some((pager, targets)) = self.constraints.pagers.get(&marker) {
            let width = self.node(*pager)?.w();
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
                if self.store.nodes.contains(link.space, targets[first])
                    && self.store.nodes.contains(link.space, targets[last])
                    && let Some(a) = self.relative_bounds(targets[first], parent)?
                {
                    if first == last {
                        return Ok(Some((a, true)));
                    }
                    if let Some(b) = self.relative_bounds(targets[last], parent)? {
                        let mix = |x: f32, y: f32| x + (y - x) * fraction;
                        return Ok(Some((
                            Rect {
                                x: mix(a.x, b.x),
                                y: mix(a.y, b.y),
                                w: mix(a.w, b.w),
                                h: mix(a.h, b.h),
                            },
                            true,
                        )));
                    }
                }
            }
        }
        Ok(self
            .relative_bounds(link.target, parent)?
            .map(|rect| (rect, false)))
    }

    pub fn set_constraint(
        &mut self,
        id: NodeId,
        constraint: Option<Constraint>,
    ) -> Result<(), Error> {
        self.node(id)?;
        if let Some(spec) = constraint {
            let valid = match spec {
                Constraint::Anchor(a) => {
                    let pt_ok = match a.anchor {
                        AnchorTarget::Node(_) => true,
                        AnchorTarget::Point { x, y } => x.is_finite() && y.is_finite(),
                    };
                    pt_ok && a.offset[0].is_finite() && a.offset[1].is_finite()
                }
                Constraint::Bounds(b) => {
                    let mode_ok = match b.mode {
                        BoundsLinkMode::Underline { height, inset_x } => {
                            height.is_finite() && inset_x.is_finite()
                        }
                        BoundsLinkMode::Fill { inset } => inset.is_finite(),
                        BoundsLinkMode::MatchRect => true,
                    };
                    let anim_ok = b
                        .animate
                        .is_none_or(|(s, d)| s.is_finite() && d.is_finite());
                    mode_ok && anim_ok
                }
            };
            if !valid {
                return Err(Error::BadNumber);
            }
        }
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
        let ordered = self.order_constraints(&pending, &self.constraints.pagers)?;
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
                let (from, vel) = self
                    .constraints
                    .bounds_motion
                    .get(&id)
                    .and_then(|motion| {
                        motion
                            .target
                            .map(|target| motion.position_velocity(target, self.motion.clock_ms))
                    })
                    .unwrap_or(([node.x(), node.y(), node.w(), node.h()], [0.0; 4]));
                next.animate
                    .filter(|(k, d)| k.is_finite() && *k > 0. && d.is_finite() && *d > 0.)
                    .map(|(stiffness, damping)| BoundsMotion {
                        from,
                        vel,
                        target: None,
                        started: self.motion.clock_ms,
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
        self.constraints.constraints_structure_epoch = Some(self.store.structure_epoch);
        self.constraints.measured.remove(&id);
        self.constraints.epoch = None;
        self.node_mut(id)?
            .layout_flags_mut()
            .insert(super::node::LayoutFlags::BOUNDARY_DIRTY);
        self.mark_layout_from(id);
        Ok(())
    }

    fn constraint_dependencies<'a>(
        &'a self,
        node: NodeId,
        spec: Constraint,
        pagers: &'a HashMap<NodeId, (NodeId, Vec<NodeId>)>,
    ) -> impl Iterator<Item = NodeId> + 'a {
        let pager = matches!(spec, Constraint::Bounds(_))
            .then(|| pagers.get(&node))
            .flatten();
        spec.dependencies().into_iter().flatten().chain(
            pager.into_iter().flat_map(|(scroll, targets)| {
                std::iter::once(*scroll).chain(targets.iter().copied())
            }),
        )
    }

    fn order_constraints(
        &self,
        entries: &[(NodeId, Constraint)],
        pagers: &HashMap<NodeId, (NodeId, Vec<NodeId>)>,
    ) -> Result<Vec<(NodeId, Constraint)>, Error> {
        if entries.iter().any(|(node, spec)| {
            self.constraint_dependencies(*node, *spec, pagers)
                .any(|dep| self.store.nodes.contains(*node, dep))
        }) {
            return Err(Error::NotAChild);
        }
        if entries.len() <= 1 {
            return Ok(entries.to_vec());
        }
        let mut edges = vec![Vec::new(); entries.len()];
        let mut incoming = vec![0; entries.len()];
        for (source, &(other, _)) in entries.iter().enumerate() {
            for (target, &(node, spec)) in entries.iter().enumerate() {
                if source != target
                    && (self.store.nodes.contains(other, node)
                        || self
                            .constraint_dependencies(node, spec, pagers)
                            .any(|dep| self.store.nodes.contains(other, dep)))
                {
                    edges[source].push(target);
                    incoming[target] += 1;
                }
            }
        }
        let mut ready: VecDeque<_> = incoming
            .iter()
            .enumerate()
            .filter_map(|(index, &count)| (count == 0).then_some(index))
            .collect();
        let mut ordered = Vec::with_capacity(entries.len());
        while let Some(index) = ready.pop_front() {
            ordered.push(entries[index]);
            for &target in &edges[index] {
                incoming[target] -= 1;
                if incoming[target] == 0 {
                    ready.push_back(target);
                }
            }
        }
        if ordered.len() != entries.len() {
            return Err(Error::NotAChild);
        }
        Ok(ordered)
    }

    pub fn solve_post_layout_constraints(&mut self) -> Result<(), Error> {
        for (id, page) in std::mem::take(&mut self.constraints.resized_pages) {
            let width = self.node(id)?.w();
            let (_, y) = self.scroll_offset(id)?;
            self.stop_scroll(id)?;
            self.set_scroll_offset(id, page as f32 * width, y)?;
        }
        if !self.constraints.entries.is_empty()
            && self.constraints.constraints_structure_epoch != Some(self.store.structure_epoch)
        {
            self.constraints.entries =
                self.order_constraints(&self.constraints.entries, &self.constraints.pagers)?;
            self.constraints.constraints_structure_epoch = Some(self.store.structure_epoch);
            self.constraints.epoch = None;
        }
        if !self.layout.laid_out
            || self.constraints.entries.is_empty()
            || (!self.constraints.animating()
                && self.constraints.epoch == Some(self.scene.canvas_geometry_epoch))
        {
            return Ok(());
        }
        for i in 0..self.constraints.entries.len() {
            let (id, constraint) = self.constraints.entries[i];
            let Some(parent) = self.node(id)?.parent() else {
                self.constraints.bounds_motion.remove(&id);
                continue;
            };
            let (local, pager_driven) = match constraint {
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
                    if self.constraints.measured.get(&id)
                        != Some(&(self.layout.metrics.layout_passes, width))
                    {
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
                            .insert(id, (self.layout.metrics.layout_passes, width));
                    }
                    let panel = self.node(id)?;
                    let scene = place_anchor(
                        spec,
                        anchor,
                        boundary,
                        if spec.match_width { width } else { panel.w() },
                        panel.h(),
                    );
                    (
                        self.pointer_local(parent, scene.x, scene.y)
                            .map(|(x, y)| Rect { x, y, ..scene }),
                        false,
                    )
                }
                Constraint::Bounds(link) => {
                    if !self.store.nodes.contains(link.space, link.target)
                        || !self.store.nodes.contains(link.space, id)
                    {
                        self.constraints.bounds_motion.remove(&id);
                        continue;
                    }
                    let Some((mut rect, pager_driven)) = self.indicator_bounds(id, link, parent)?
                    else {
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
                    (Some(rect), pager_driven)
                }
            };
            let Some(local) = local else {
                self.constraints.bounds_motion.remove(&id);
                continue;
            };
            let (sx, sy) = self.node(parent)?.scroll_paint();
            let mut rect = [local.x + sx, local.y + sy, local.w, local.h];
            if pager_driven {
                self.constraints.bounds_motion.remove(&id);
            } else if let Some(motion) = self.constraints.bounds_motion.get_mut(&id) {
                if let Some(sample) = motion.sample(rect, self.motion.clock_ms) {
                    rect = sample;
                } else {
                    self.constraints.bounds_motion.remove(&id);
                }
            }
            let rect = (rect[0], rect[1], rect[2].max(0.), rect[3].max(0.));
            let mut node = self.node_mut(id)?;
            let prev = *node.as_ref().geom();
            if (prev.x, prev.y, prev.w, prev.h) != rect {
                let geom = node.geom_mut();
                geom.content_w = (geom.content_w + rect.2 - geom.w).max(0.0);
                geom.content_h = (geom.content_h + rect.3 - geom.h).max(0.0);
                (geom.x, geom.y, geom.w, geom.h) = rect;
                self.layout.bump_geometry_epoch();
                self.repaint_ancestors(id);
                self.semantics_geometry_changed(Some(id));
            }
        }
        self.constraints.epoch = Some(self.scene.canvas_geometry_epoch);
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
            (x + node.w(), y),
            (x, y + node.h()),
            (x + node.w(), y + node.h()),
        ] {
            let Some((lx, ly)) = self
                .hit_ctx()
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
        Ok(self.viewport.anchor_boundary_rect(boundary))
    }

    pub(super) fn geometry_observer_below(&self, root: NodeId) -> Option<NodeId> {
        self.constraints
            .pagers
            .values()
            .filter(|(pager, targets)| {
                self.store.nodes.contains(root, *pager)
                    || targets
                        .iter()
                        .any(|id| self.store.nodes.contains(root, *id))
            })
            .map(|(pager, _)| *pager)
            .chain(
                self.constraints
                    .observed
                    .keys()
                    .copied()
                    .filter(|id| self.store.nodes.contains(root, *id)),
            )
            .chain(self.constraints.entries.iter().filter_map(|(id, spec)| {
                (self.store.nodes.contains(root, *id)
                    || spec
                        .dependencies()
                        .into_iter()
                        .flatten()
                        .any(|dep| self.store.nodes.contains(root, dep)))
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
        let epoch = (self.scene.canvas_geometry_epoch, self.layout.geometry_epoch);
        if !self.layout.laid_out
            || self.constraints.observed.is_empty()
            || self.constraints.observed_epoch == Some(epoch)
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
                x: node.x(),
                y: node.y(),
                w: node.w(),
                h: node.h(),
                scene_x: rect.x,
                scene_y: rect.y,
                content_w: node.content_w(),
                content_h: node.content_h(),
            };
            if Some(next) != *previous {
                changes.push((id, next));
            }
        }
        for &(id, next) in &changes {
            self.constraints.observed.insert(id, Some(next));
        }
        self.constraints.observed_epoch = Some(epoch);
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
