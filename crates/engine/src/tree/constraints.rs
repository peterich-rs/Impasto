//! Geometry relationships resolved after flow layout and scrolling.
use std::collections::{VecDeque, hash_map::Entry};

use rustc_hash::FxHashMap;

use crate::motion::{Simulation, Spring};

use super::{NodeId, SubtreeSpace, Tree};
use crate::{Error, Rect};

bitflags::bitflags! {
    /// Fine-grained geometry fields subscribed for a node via [`Tree::set_rect_observation`].
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct ObservationMask: u8 {
        /// Border-box size `(w, h)`.
        const LAYOUT_SIZE  = 1 << 0;
        /// Parent-local layout rect `(x, y, w, h)`.
        const LOCAL_RECT   = 1 << 1;
        /// Scene-space rect `(scene_x, scene_y, w, h)`.
        const SCENE_RECT   = 1 << 2;
        /// Content box size `(content_w, content_h)`.
        const CONTENT_SIZE = 1 << 3;
        /// All geometry fields (matches legacy `onLayout`).
        const FULL_LAYOUT  = Self::LAYOUT_SIZE.bits()
                           | Self::LOCAL_RECT.bits()
                           | Self::SCENE_RECT.bits()
                           | Self::CONTENT_SIZE.bits();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::tree) enum GeometryImpact {
    /// Opacity, ShaderUniform, BackgroundColor, BorderColor, Color, BorderRadius, BlurSigma, BackdropBlurSigma.
    None,
    /// TranslateX/Y, Scale/ScaleX/ScaleY, Rotate.
    SceneTransform,
    /// ScrollX/Y, OverscrollX/Y.
    ScrollOffset,
}

impl GeometryImpact {
    pub(in crate::tree) const fn merge(self, other: Self) -> Self {
        match (self, other) {
            (Self::SceneTransform, _) | (_, Self::SceneTransform) => Self::SceneTransform,
            (Self::ScrollOffset, _) | (_, Self::ScrollOffset) => Self::ScrollOffset,
            (Self::None, Self::None) => Self::None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct ObservedEntry {
    mask: ObservationMask,
    delivered: ObservationMask,
    previous: Option<NodeRectChange>,
}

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
    pub(super) resized_pages: FxHashMap<NodeId, u32>,
    entries: Vec<(NodeId, Constraint)>,
    pagers: FxHashMap<NodeId, (NodeId, Vec<NodeId>)>,
    measured: FxHashMap<NodeId, (u64, f32)>,
    epoch: Option<u64>,
    observed: FxHashMap<NodeId, ObservedEntry>,
    observed_scene_count: usize,
    last_layout_epoch: Option<u64>,
    last_scene_epoch: Option<(u64, u64)>,
    order_dirty: bool,
    bounds_motion: FxHashMap<NodeId, BoundsMotion>,
}

impl Constraints {
    pub(super) fn mark_order_dirty(&mut self) {
        self.order_dirty = true;
    }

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
        if let Some(removed) = self.observed.remove(&node)
            && removed.mask.intersects(ObservationMask::SCENE_RECT)
        {
            self.observed_scene_count = self.observed_scene_count.saturating_sub(1);
        }
    }

    pub(in crate::tree) fn geometry_blocker_for(
        &self,
        store: &super::store::NodeStore,
        root: NodeId,
        impact: GeometryImpact,
    ) -> Option<NodeId> {
        match impact {
            GeometryImpact::None => None,
            GeometryImpact::SceneTransform => self
                .pagers
                .iter()
                .filter_map(|(&marker, (pager, targets))| {
                    let rigid_subtree = marker != root
                        && store.nodes.contains(root, marker)
                        && store.nodes.contains(root, *pager)
                        && targets.iter().all(|&id| store.nodes.contains(root, id));
                    if rigid_subtree {
                        return None;
                    }
                    (store.nodes.contains(root, *pager)
                        || store.nodes.contains(root, marker)
                        || targets.iter().any(|&id| store.nodes.contains(root, id)))
                    .then_some(*pager)
                })
                .chain(self.observed.iter().filter_map(|(&id, entry)| {
                    (entry.mask.intersects(ObservationMask::SCENE_RECT)
                        && store.nodes.contains(root, id))
                    .then_some(id)
                }))
                .chain(self.entries.iter().filter_map(|&(id, spec)| {
                    if let Constraint::Bounds(link) = spec
                        && store.nodes.contains(root, link.space)
                    {
                        return None;
                    }
                    (store.nodes.contains(root, id)
                        || spec
                            .dependencies()
                            .into_iter()
                            .flatten()
                            .any(|dep| store.nodes.contains(root, dep)))
                    .then_some(id)
                }))
                .min_by_key(|id| id.to_raw()),
            GeometryImpact::ScrollOffset => {
                let strict_descendant = |id: NodeId| id != root && store.nodes.contains(root, id);
                self.pagers
                    .values()
                    .filter_map(|(pager, targets)| {
                        (*pager == root
                            || strict_descendant(*pager)
                            || targets.iter().any(|&id| strict_descendant(id)))
                        .then_some(*pager)
                    })
                    .chain(self.observed.iter().filter_map(|(&id, entry)| {
                        (entry.mask.intersects(ObservationMask::SCENE_RECT)
                            && strict_descendant(id))
                        .then_some(id)
                    }))
                    .chain(self.entries.iter().filter_map(|&(id, spec)| {
                        if let Constraint::Bounds(link) = spec
                            && strict_descendant(link.space)
                        {
                            return None;
                        }
                        (strict_descendant(id)
                            || spec
                                .dependencies()
                                .into_iter()
                                .flatten()
                                .any(strict_descendant))
                        .then_some(id)
                    }))
                    .min_by_key(|id| id.to_raw())
            }
        }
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
                self.store
                    .nodes
                    .add_presence(marker.index, super::node::NodePresenceFlags::HAS_CONSTRAINT);
                self.store.nodes.mark_constraint_ancestors(marker);
                self.store.nodes.add_presence(
                    binding.0.index,
                    super::node::NodePresenceFlags::HAS_CONSTRAINT,
                );
                self.store.nodes.mark_constraint_ancestors(binding.0);
                for &target in &binding.1 {
                    self.store
                        .nodes
                        .add_presence(target.index, super::node::NodePresenceFlags::HAS_CONSTRAINT);
                    self.store.nodes.mark_constraint_ancestors(target);
                }
                next_pagers.insert(marker, binding);
            } else {
                next_pagers.remove(&marker);
            }
            let ordered = self.order_constraints(&self.constraints.entries, &next_pagers)?;
            self.constraints.pagers = next_pagers;
            self.constraints.entries = ordered;
            self.constraints.order_dirty = false;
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
        let rect_is_finite =
            |r: Rect| r.x.is_finite() && r.y.is_finite() && r.w.is_finite() && r.h.is_finite();
        if let Some((pager, targets)) = self.constraints.pagers.get(&marker) {
            let width = self.node(*pager)?.w();
            let scroll_x = self.scroll_offset(*pager)?.0;
            if width.is_finite() && width > 0. && scroll_x.is_finite() && !targets.is_empty() {
                let page = (scroll_x / width).clamp(0., (targets.len() - 1) as f32);
                if !page.is_finite() {
                    return Ok(None);
                }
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
                    if !rect_is_finite(a) {
                        return Ok(None);
                    }
                    if first == last {
                        return Ok(Some((a, true)));
                    }
                    if let Some(b) = self.relative_bounds(targets[last], parent)? {
                        if !rect_is_finite(b) {
                            return Ok(None);
                        }
                        let mix = |x: f32, y: f32| x + (y - x) * fraction;
                        let blended = Rect {
                            x: mix(a.x, b.x),
                            y: mix(a.y, b.y),
                            w: mix(a.w, b.w),
                            h: mix(a.h, b.h),
                        };
                        return Ok(rect_is_finite(blended).then_some((blended, true)));
                    }
                }
            }
        }
        Ok(self
            .relative_bounds(link.target, parent)?
            .filter(|rect| rect_is_finite(*rect))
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
        self.constraints.order_dirty = false;
        if let Some(spec) = constraint {
            self.store
                .nodes
                .add_presence(id.index, super::node::NodePresenceFlags::HAS_CONSTRAINT);
            self.store.nodes.mark_constraint_ancestors(id);
            for dep in spec.dependencies().into_iter().flatten() {
                self.store
                    .nodes
                    .add_presence(dep.index, super::node::NodePresenceFlags::HAS_CONSTRAINT);
                self.store.nodes.mark_constraint_ancestors(dep);
            }
        }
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
        pagers: &'a FxHashMap<NodeId, (NodeId, Vec<NodeId>)>,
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
        pagers: &FxHashMap<NodeId, (NodeId, Vec<NodeId>)>,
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
        let mut remaining = std::mem::take(&mut self.constraints.resized_pages).into_iter();
        while let Some((id, page)) = remaining.next() {
            let step = (|| -> Result<(), Error> {
                let width = self.node(id)?.w();
                let (_, y) = self.scroll_offset(id)?;
                self.stop_scroll(id)?;
                self.set_scroll_offset(id, page as f32 * width, y)?;
                Ok(())
            })();
            if let Err(err) = step {
                self.constraints.resized_pages.extend(remaining);
                return Err(err);
            }
        }
        if !self.constraints.entries.is_empty() && self.constraints.order_dirty {
            self.constraints.entries =
                self.order_constraints(&self.constraints.entries, &self.constraints.pagers)?;
            self.constraints.order_dirty = false;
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

    pub fn set_rect_observation(&mut self, id: NodeId, mask: ObservationMask) -> Result<(), Error> {
        if mask.is_empty() {
            if let Some(removed) = self.constraints.observed.remove(&id)
                && removed.mask.intersects(ObservationMask::SCENE_RECT)
            {
                self.constraints.observed_scene_count =
                    self.constraints.observed_scene_count.saturating_sub(1);
            }
            return Ok(());
        }
        self.node(id)?;
        self.store
            .nodes
            .add_presence(id.index, super::node::NodePresenceFlags::HAS_CONSTRAINT);
        match self.constraints.observed.entry(id) {
            Entry::Vacant(slot) => {
                slot.insert(ObservedEntry {
                    mask,
                    delivered: ObservationMask::empty(),
                    previous: None,
                });
                if mask.intersects(ObservationMask::SCENE_RECT) {
                    self.constraints.observed_scene_count += 1;
                }
                self.constraints.last_layout_epoch = None;
                self.constraints.last_scene_epoch = None;
                self.mark_paint();
            }
            Entry::Occupied(mut slot) => {
                let old = slot.get().mask;
                if old == mask {
                    return Ok(());
                }
                let added_bits = mask.difference(old);
                let had_scene = old.intersects(ObservationMask::SCENE_RECT);
                let has_scene = mask.intersects(ObservationMask::SCENE_RECT);
                if !had_scene && has_scene {
                    self.constraints.observed_scene_count += 1;
                } else if had_scene && !has_scene {
                    self.constraints.observed_scene_count =
                        self.constraints.observed_scene_count.saturating_sub(1);
                }
                let entry = slot.get_mut();
                entry.mask = mask;
                entry.delivered &= mask;
                if !added_bits.is_empty() {
                    self.constraints.last_layout_epoch = None;
                    self.constraints.last_scene_epoch = None;
                    self.mark_paint();
                }
            }
        }
        Ok(())
    }

    pub fn observe_rect(&mut self, id: NodeId) -> Result<(), Error> {
        self.set_rect_observation(id, ObservationMask::FULL_LAYOUT)
    }

    pub fn unobserve_rect(&mut self, id: NodeId) {
        let _ = self.set_rect_observation(id, ObservationMask::empty());
    }

    pub fn take_rect_changes(&mut self) -> Vec<(NodeId, ObservationMask, NodeRectChange)> {
        if !self.layout.laid_out || self.constraints.observed.is_empty() {
            return Vec::new();
        }
        let layout_ep = self.layout.geometry_epoch;
        let scene_ep = (self.scene.canvas_geometry_epoch, layout_ep);
        let layout_dirty = self.constraints.last_layout_epoch != Some(layout_ep);
        let scene_dirty = self.constraints.observed_scene_count > 0
            && self.constraints.last_scene_epoch != Some(scene_ep);
        if !layout_dirty && !scene_dirty {
            return Vec::new();
        }
        let mut changes = Vec::new();
        for (&id, entry) in &self.constraints.observed {
            let needs_scene = entry.mask.intersects(ObservationMask::SCENE_RECT);
            if !layout_dirty && !needs_scene {
                continue;
            }
            let Some(node) = self.get(id) else {
                continue;
            };
            let (scene_x, scene_y) = if needs_scene {
                let Ok(rect) = self.scene_rect(id) else {
                    continue;
                };
                (rect.x, rect.y)
            } else {
                (0.0, 0.0)
            };
            let next = NodeRectChange {
                x: node.x(),
                y: node.y(),
                w: node.w(),
                h: node.h(),
                scene_x,
                scene_y,
                content_w: node.content_w(),
                content_h: node.content_h(),
            };
            let changed =
                changed_observation_bits(entry.mask, entry.delivered, entry.previous, next);
            if !changed.is_empty() {
                changes.push((id, changed, next));
            }
        }
        for &(id, _, next) in &changes {
            if let Some(entry) = self.constraints.observed.get_mut(&id) {
                entry.previous = Some(next);
                entry.delivered = entry.mask;
            }
        }
        self.constraints.last_layout_epoch = Some(layout_ep);
        if self.constraints.observed_scene_count > 0 {
            self.constraints.last_scene_epoch = Some(scene_ep);
        }
        changes
    }
}

fn changed_observation_bits(
    mask: ObservationMask,
    delivered: ObservationMask,
    prev: Option<NodeRectChange>,
    next: NodeRectChange,
) -> ObservationMask {
    let Some(prev) = prev else {
        return mask;
    };
    let mut changed = mask.difference(delivered);
    if mask.contains(ObservationMask::LAYOUT_SIZE) && (prev.w != next.w || prev.h != next.h) {
        changed |= ObservationMask::LAYOUT_SIZE;
    }
    if mask.contains(ObservationMask::LOCAL_RECT)
        && (prev.x != next.x || prev.y != next.y || prev.w != next.w || prev.h != next.h)
    {
        changed |= ObservationMask::LOCAL_RECT;
    }
    if mask.contains(ObservationMask::SCENE_RECT)
        && (prev.scene_x != next.scene_x
            || prev.scene_y != next.scene_y
            || prev.w != next.w
            || prev.h != next.h)
    {
        changed |= ObservationMask::SCENE_RECT;
    }
    if mask.contains(ObservationMask::CONTENT_SIZE)
        && (prev.content_w != next.content_w || prev.content_h != next.content_h)
    {
        changed |= ObservationMask::CONTENT_SIZE;
    }
    changed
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::MonoShaper;

    #[test]
    fn solve_post_layout_constraints_preserves_remaining_resized_pages_on_early_error() {
        let mut tree = Tree::new(MonoShaper::default());
        let pager = tree
            .create_node(crate::tree::ops::CreateKind::Scroll(
                crate::motion::ScrollAxis::Horizontal,
            ))
            .expect("create pager");

        // Insert stale ID before `pager` in deterministic iteration order (HashMap may iterate
        // in either order, so assert `resized_pages` retains all unconsumed entries when the
        // stale ID triggers an error).
        let stale = NodeId::from_raw(u64::MAX);
        tree.constraints.resized_pages.insert(stale, 1);
        tree.constraints.resized_pages.insert(pager, 2);

        let err = tree.solve_post_layout_constraints();
        assert!(err.is_err(), "stale node id in resized_pages must error");
        // Either `pager` ran before `stale` (so its scroll was applied) OR `stale` failed first
        // and `pager` was restored into `resized_pages` — in neither case is `pager` lost!
        let pager_preserved_or_applied = tree.constraints.resized_pages.get(&pager) == Some(&2)
            || tree.constraints.resized_pages.is_empty();
        assert!(pager_preserved_or_applied);

        // Deterministic verification: with only stale + 32 valid pagers, at least one valid pager
        // is guaranteed to come after `stale` in HashMap iteration and must be preserved!
        tree.constraints.resized_pages.clear();
        let mut valid_pagers = Vec::new();
        for i in 0..32 {
            let p = tree
                .create_node(crate::tree::ops::CreateKind::Scroll(
                    crate::motion::ScrollAxis::Horizontal,
                ))
                .expect("create pager");
            tree.constraints.resized_pages.insert(p, i);
            valid_pagers.push(p);
        }
        tree.constraints.resized_pages.insert(stale, 99);
        assert!(tree.solve_post_layout_constraints().is_err());
        assert!(
            !tree.constraints.resized_pages.is_empty(),
            "remaining valid resized_pages entries after an early error must not be dropped"
        );
        assert!(
            !tree.constraints.resized_pages.contains_key(&stale),
            "failing entry itself is consumed while remaining entries are restored"
        );
    }
}
