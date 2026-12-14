//! Paint-ordered placement for a platform-owned view.

use std::sync::Arc;

use crate::scene::{CornerShape, PathVerb};
use kurbo::BezPath;

use super::hit::SubtreeHitPolicy;
use super::node::{LayoutFlags, PaintFlags};
use super::{NodeId, Rect, Tree};

#[derive(Clone, Debug, PartialEq)]
pub struct PlatformViewPlacement {
    pub node: NodeId,
    pub kind: Arc<str>,
    pub rect: Rect,
    pub clip: Rect,
    pub paint_order: u32,
    pub geometry: PlatformViewGeometry,
    pub occluders: Vec<Rect>,
    pub input_occluders: Vec<Rect>,
    pub interactive: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PlatformViewGeometry {
    pub width: f32,
    pub height: f32,
    /// Local points to scene points. Order matches CGAffineTransform.
    pub transform: [f32; 6],
    pub opacity: f32,
    pub clips: Vec<PlatformViewClip>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PlatformViewClip {
    pub width: f32,
    pub height: f32,
    pub radius: f32,
    pub transform: [f32; 6],
    pub path: Option<Arc<[PathVerb]>>,
}

#[derive(PartialEq)]
#[doc(hidden)]
pub struct PlatformViewSpec {
    kind: Arc<str>,
    path: Option<Arc<[PathVerb]>>,
}

impl PlatformViewSpec {
    pub fn parse(kind: &str, svg: Option<&str>) -> Result<Option<Self>, crate::Error> {
        if kind.is_empty() {
            return Ok(None);
        }
        if kind.len() > 128 {
            return Err(crate::Error::BadNumber);
        }
        Ok(Some(Self {
            kind: Arc::from(kind),
            path: svg.map(parse_path).transpose()?,
        }))
    }
}

impl PlatformViewPlacement {
    pub fn supports_rectangular_overlay(&self) -> bool {
        self.supports_rounded_overlay()
            && self.geometry.transform[..4] == [1.0, 0.0, 0.0, 1.0]
            && self
                .geometry
                .clips
                .iter()
                .all(|clip| clip.radius == 0.0 && clip.transform[..4] == [1.0, 0.0, 0.0, 1.0])
    }

    pub fn supports_rounded_overlay(&self) -> bool {
        let axis_aligned =
            |[a, b, c, d, _, _]: &[f32; 6]| *a > 0.0 && *d > 0.0 && *b == 0.0 && *c == 0.0;
        self.geometry.opacity == 1.0
            && axis_aligned(&self.geometry.transform)
            && self
                .geometry
                .clips
                .iter()
                .all(|clip| clip.path.is_none() && axis_aligned(&clip.transform))
    }
}

impl Tree {
    pub fn set_platform_view(&mut self, node: NodeId, kind: &str) -> Result<(), crate::Error> {
        self.set_platform_view_with_path(node, kind, None)
    }

    /// The optional SVG path clips a native slot in its local logical points.
    pub fn set_platform_view_with_path(
        &mut self,
        node: NodeId,
        kind: &str,
        svg: Option<&str>,
    ) -> Result<(), crate::Error> {
        self.node(node)?;
        self.install_platform_view(node, PlatformViewSpec::parse(kind, svg)?)
    }

    pub(super) fn install_platform_view(
        &mut self,
        node: NodeId,
        spec: Option<PlatformViewSpec>,
    ) -> Result<(), crate::Error> {
        if self.node(node)?.external() == spec.as_ref() {
            return Ok(());
        }
        let present = spec.is_some();
        self.node_mut(node)?.set_external(spec);
        let changed = if present {
            self.store.platform_views.insert(node);
            true
        } else {
            self.store.platform_views.remove(&node)
        };
        if changed {
            self.repaint_ancestors(node);
            self.mark_semantics_chain(node);
        }
        Ok(())
    }

    pub fn platform_views(&self) -> Vec<PlatformViewPlacement> {
        if self.store.platform_views.is_empty() || !self.layout.laid_out {
            return Vec::new();
        }
        let mut placements = Vec::with_capacity(self.store.platform_views.len());
        if let Some(root) = self.store.root {
            self.collect_platform_views(root, false, true, &mut placements);
        }
        placements
    }

    fn collect_platform_views(
        &self,
        id: NodeId,
        ancestor_transparent: bool,
        ancestor_interactive: bool,
        placements: &mut Vec<PlatformViewPlacement>,
    ) {
        let Some(node) = self.get(id) else {
            return;
        };
        if node
            .layout_flags()
            .intersects(LayoutFlags::HIDDEN | LayoutFlags::INLINE_HIDDEN | LayoutFlags::LIST_SPARE)
            || node.paint_flags().contains(PaintFlags::CULL_PAINT)
        {
            return;
        }
        let hidden = ancestor_transparent || node.alpha() == Some(0);
        let (blocks, children_interactive) = if ancestor_interactive {
            match self.node_hit_policy(id) {
                SubtreeHitPolicy::SkipSubtree => (false, false),
                SubtreeHitPolicy::SelfOnly => (true, false),
                SubtreeHitPolicy::SelfAndChildren(blocks) => (blocks, true),
            }
        } else {
            (false, false)
        };
        let placement = (!hidden)
            .then(|| self.platform_view_placement(id))
            .flatten();
        if (blocks || placement.is_some())
            && !placements.is_empty()
            && let Ok(bounds) = self.visible_scene_rect(id)
        {
            let visual = (!hidden).then_some(bounds);
            let input = blocks.then(|| self.platform_hit_bounds(id).unwrap_or(bounds));
            for view in &mut *placements {
                if let Some(overlap) = visual.and_then(|bounds| intersection(view.clip, bounds)) {
                    view.occluders.push(overlap);
                }
                if let Some(overlap) = input.and_then(|bounds| intersection(view.clip, bounds)) {
                    view.input_occluders.push(overlap);
                }
            }
        }
        if let Some(mut placement) = placement {
            placement.interactive = blocks;
            placement.paint_order = u32::try_from(placements.len()).unwrap_or(u32::MAX);
            placements.push(placement);
        }
        if let Some(ordered) = self.ordered_children(id, false) {
            for child in ordered {
                self.collect_platform_views(child, hidden, children_interactive, placements);
            }
        } else if let Some(order) = self.store.list_child_order.get(&id) {
            for &child in order {
                self.collect_platform_views(child, hidden, children_interactive, placements);
            }
        } else {
            let mut child = node.first_child();
            while let Some(id) = child {
                self.collect_platform_views(id, hidden, children_interactive, placements);
                child = self.get(id).and_then(|node| node.next());
            }
        }
    }

    fn platform_hit_bounds(&self, id: NodeId) -> Option<Rect> {
        let [top, right, bottom, left] = *self.interaction.hit_slop.get(&id)?;
        let node = self.get(id)?;
        if node.is_scroll() || node.paint_flags().contains(PaintFlags::CLIP) {
            return None;
        }
        let (x, y) = self.layout_point(id).ok()?;
        let mut bounds = [
            f32::INFINITY,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NEG_INFINITY,
        ];
        for point in [
            (x - left, y - top),
            (x + node.w() + right, y - top),
            (x - left, y + node.h() + bottom),
            (x + node.w() + right, y + node.h() + bottom),
        ] {
            let (px, py) = self.layout_to_scene(id, point.0, point.1)?;
            bounds[0] = bounds[0].min(px);
            bounds[1] = bounds[1].min(py);
            bounds[2] = bounds[2].max(px);
            bounds[3] = bounds[3].max(py);
        }
        let mut rect = Rect {
            x: bounds[0],
            y: bounds[1],
            w: bounds[2] - bounds[0],
            h: bounds[3] - bounds[1],
        };
        let mut parent = node.parent();
        while let Some(id) = parent {
            let node = self.get(id)?;
            if node.is_scroll() || node.paint_flags().contains(PaintFlags::CLIP) {
                rect = intersection(rect, self.scene_rect(id).ok()?)?;
            }
            parent = node.parent();
        }
        Some(rect)
    }

    fn platform_view_placement(&self, id: NodeId) -> Option<PlatformViewPlacement> {
        let spec = self.get(id)?.external()?;
        let rect = self.scene_rect(id).ok()?;
        let clip = self.visible_scene_rect(id).ok()?;
        if clip.w <= 0.0 || clip.h <= 0.0 {
            return None;
        }
        let node = self.get(id)?;
        let mut geometry = PlatformViewGeometry {
            width: node.w(),
            height: node.h(),
            transform: self.platform_transform(id)?,
            opacity: 1.0,
            clips: Vec::new(),
        };
        if let Some(path) = &spec.path {
            geometry.clips.push(PlatformViewClip {
                width: node.w(),
                height: node.h(),
                radius: 0.0,
                transform: geometry.transform,
                path: Some(Arc::clone(path)),
            });
        }
        let mut next = Some(id);
        while let Some(current) = next {
            let node = self.get(current)?;
            // Filters blending UIKit's contents with the raster backdrop need
            // a producer texture. A view still supports transforms and masks.
            if node.layout_flags().intersects(
                LayoutFlags::HIDDEN | LayoutFlags::INLINE_HIDDEN | LayoutFlags::LIST_SPARE,
            ) || node.paint_flags().contains(PaintFlags::CULL_PAINT)
                || node.alpha() == Some(0)
                || node.blur() > 0.0
                || node.backdrop() > 0.0
                || !node.drop_shadows().is_empty()
                || node.clip_shape().is_some()
                || !node.mask_images().is_empty()
                || node
                    .transform_geom()
                    .is_some_and(|t| t.matrix4.is_some() || t.backface_hidden)
                || node.blend() != crate::scene::BlendMode::SrcOver
            {
                return None;
            }
            geometry.opacity *= f32::from(node.alpha().unwrap_or(255)) / 255.0;
            if node.is_scroll() || node.paint_flags().contains(PaintFlags::CLIP) {
                let (radius, path) = node
                    .corners()
                    .map_or((node.corner_radius(), None), |shape| {
                        if shape.curve == 2.0
                            && shape.radii.iter().all(|&radius| radius == shape.radii[0])
                        {
                            (shape.radii[0], None)
                        } else {
                            (0.0, corner_path(shape, node.w(), node.h()))
                        }
                    });
                geometry.clips.push(PlatformViewClip {
                    width: node.w(),
                    height: node.h(),
                    radius,
                    transform: self.platform_transform(current)?,
                    path,
                });
            }
            next = node.parent();
        }
        Some(PlatformViewPlacement {
            node: id,
            kind: Arc::clone(&spec.kind),
            rect,
            clip,
            paint_order: 0,
            geometry,
            occluders: Vec::new(),
            input_occluders: Vec::new(),
            interactive: true,
        })
    }

    pub(super) fn records_platform_view(&self, id: NodeId) -> bool {
        self.platform_view_placement(id).is_some()
    }

    fn platform_transform(&self, id: NodeId) -> Option<[f32; 6]> {
        let (x, y) = self.layout_point(id).ok()?;
        let node = self.get(id)?;
        let w = node.w().max(1.0);
        let h = node.h().max(1.0);
        let (tx, ty) = self.layout_to_scene(id, x, y)?;
        let (ax, ay) = self.layout_to_scene(id, x + w, y)?;
        let (bx, by) = self.layout_to_scene(id, x, y + h)?;
        let a = (ax - tx) / w;
        let b = (ay - ty) / w;
        let c = (bx - tx) / h;
        let d = (by - ty) / h;
        let matrix = [a, b, c, d, tx, ty];
        (matrix.iter().all(|v| v.is_finite()) && (a * d - b * c).abs() > f32::EPSILON)
            .then_some(matrix)
    }
}

fn corner_path(shape: CornerShape, width: f32, height: f32) -> Option<Arc<[PathVerb]>> {
    let shape = shape.fitted(width, height);
    let [tl, tr, br, bl] = shape.radii;
    if shape.radii == [0.0; 4] {
        return None;
    }
    let quadrants = [
        ([tl, tl], tl, [-1.0, -1.0]),
        ([width - tr, tr], tr, [1.0, -1.0]),
        ([width - br, height - br], br, [1.0, 1.0]),
        ([bl, height - bl], bl, [-1.0, 1.0]),
    ];
    let mut path = Vec::with_capacity(101);
    let exponent = 2.0 / shape.curve;
    for (quadrant, ([x, y], radius, [sx, sy])) in quadrants.into_iter().enumerate() {
        let steps = if radius > 0.0 { 24 } else { 1 };
        for i in 0..=steps {
            let angle = std::f32::consts::FRAC_PI_2 * i as f32 / steps as f32;
            let (sin, cos) = angle.sin_cos();
            let (u, v) = if quadrant % 2 == 0 {
                (cos, sin)
            } else {
                (sin, cos)
            };
            let px = x + sx * radius * u.max(0.0).powf(exponent);
            let py = y + sy * radius * v.max(0.0).powf(exponent);
            if path.is_empty() {
                path.push(PathVerb::Move(px, py));
            } else {
                path.push(PathVerb::Line(px, py));
            }
        }
    }
    path.push(PathVerb::Close);
    Some(path.into())
}

fn parse_path(svg: &str) -> Result<Arc<[PathVerb]>, crate::Error> {
    if svg.len() > 16 * 1024 {
        return Err(crate::Error::BadNumber);
    }
    let path = BezPath::from_svg(svg).map_err(|_| crate::Error::BadNumber)?;
    if path.elements().is_empty() || path.elements().len() > 256 {
        return Err(crate::Error::BadNumber);
    }
    path.elements()
        .iter()
        .copied()
        .map(crate::canvas::path_verb)
        .collect::<Option<_>>()
        .ok_or(crate::Error::BadNumber)
}

fn intersection(a: Rect, b: Rect) -> Option<Rect> {
    let x = a.x.max(b.x);
    let y = a.y.max(b.y);
    let w = (a.x + a.w).min(b.x + b.w) - x;
    let h = (a.y + a.h).min(b.y + b.h) - y;
    (w > 0.0 && h > 0.0).then_some(Rect { x, y, w, h })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_native_slot_retains_its_path_if_a_replacement_is_invalid() -> Result<(), crate::Error> {
        let mut tree = Tree::new(crate::text::MonoShaper::new());
        let view = tree.column(0.0)?;
        tree.set_platform_view_with_path(view, "preview", Some("M0 0 L30 0 L30 30 Z"))?;
        assert!(
            tree.set_platform_view_with_path(view, "preview", Some("M1e1000 0"))
                .is_err()
        );
        assert_eq!(
            tree.node(view)?
                .external()
                .and_then(|spec| spec.path.as_deref()),
            Some(
                [
                    PathVerb::Move(0.0, 0.0),
                    PathVerb::Line(30.0, 0.0),
                    PathVerb::Line(30.0, 30.0),
                    PathVerb::Close
                ]
                .as_slice()
            ),
        );
        tree.set_platform_view(view, "preview")?;
        assert!(
            tree.node(view)?
                .external()
                .is_some_and(|spec| spec.path.is_none())
        );
        Ok(())
    }

    #[test]
    fn transparent_pointer_scrim_occludes_input_without_visual_occluder() -> Result<(), crate::Error>
    {
        let mut tree = Tree::new(crate::text::MonoShaper::new());
        tree.set_viewport(0.0, 0.0, 200.0, 200.0)?;
        let root = tree.column(0.0)?;
        tree.set_size(root, 200.0, 200.0)?;
        let web = tree.view()?;
        tree.set_size(web, 200.0, 200.0)?;
        tree.set_platform_view(web, "webview")?;
        tree.add_child(root, web)?;

        let non_pointer = tree.view()?;
        tree.set_size(non_pointer, 100.0, 100.0)?;
        tree.set_position(non_pointer, true)?;
        let transparent = Some(style::StylePatch::parse([(
            "opacity",
            style::StyleValue::Number(0.0),
        )])?);
        tree.set_inline_style(non_pointer, transparent.clone())?;
        tree.add_child(root, non_pointer)?;

        let scrim = tree.pointer_region()?;
        tree.set_size(scrim, 200.0, 200.0)?;
        tree.set_position(scrim, true)?;
        tree.set_inline_style(scrim, transparent)?;
        tree.add_child(root, scrim)?;

        tree.layout()?;

        let placements = tree.platform_views();
        assert_eq!(placements.len(), 1);
        assert_eq!(placements[0].paint_order, 0);
        assert!(placements[0].occluders.is_empty());
        assert_eq!(placements[0].input_occluders.len(), 1);
        assert_eq!(placements[0].input_occluders[0].w, 200.0);
        Ok(())
    }
}
