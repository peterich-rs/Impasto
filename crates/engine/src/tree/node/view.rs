use std::rc::Rc;
use std::sync::Arc;

use taffy::prelude::*;

use super::arena::{BehaviorData, GeomSlot, NodeArena, SlotIdx, TopoFlags, TopoSlot};
use super::geom::{ScrollGeom, TransformGeom};
use super::payload::{
    CanvasContent, Content, ExternalContent, ImagePayload, Kind, LayoutFlags, PaintFlags,
    PaintProps, TextPayload,
};
use super::types::DragClaim;
use crate::geometry::NodeId;

macro_rules! payload_accessors {
    ($lt:lifetime, $name:ident, $variant:ident, $ty:ty) => {
        pub(in crate::tree) fn $name(self) -> Option<&$lt $ty> {
            match self.arena.contents[self.idx.slot()].base() {
                Content::$variant(value) => Some(value),
                _ => None,
            }
        }
    };
}

macro_rules! payload_mut_accessors {
    ($name:ident, $variant:ident, $ty:ty) => {
        pub(in crate::tree) fn $name(&mut self) -> Option<&mut $ty> {
            match self.arena.contents[self.idx.slot()].$name() {
                Some(value) => Some(value),
                None => None,
            }
        }
    };
}

#[derive(Clone, Copy)]
pub(in crate::tree) struct NodeRef<'a> {
    pub(in crate::tree) arena: &'a NodeArena,
    pub(in crate::tree) idx: SlotIdx,
}

impl<'a> NodeRef<'a> {
    #[inline]
    pub(in crate::tree) fn topo(self) -> &'a TopoSlot {
        &self.arena.topo[self.idx.slot()]
    }

    #[inline]
    pub(in crate::tree) fn geom(self) -> &'a GeomSlot {
        &self.arena.geom[self.idx.slot()]
    }

    #[inline]
    pub(in crate::tree) fn style(self) -> &'a Rc<Style> {
        &self.arena.styles[self.idx.slot()]
    }

    #[inline]
    pub(in crate::tree) fn paint_props(self) -> Option<&'a PaintProps> {
        self.arena.paint.get(&self.idx).map(Box::as_ref)
    }

    #[inline]
    pub(in crate::tree) fn transform_geom(self) -> Option<&'a TransformGeom> {
        self.arena.transform.get(&self.idx)
    }

    #[inline]
    pub(in crate::tree) fn behavior(self) -> Option<&'a BehaviorData> {
        self.arena.behavior.get(&self.idx).map(Box::as_ref)
    }

    #[cfg(test)]
    #[inline]
    pub(in crate::tree) fn id(self) -> NodeId {
        self.arena.id_of(self.idx)
    }

    #[inline]
    pub(in crate::tree) fn parent(self) -> Option<NodeId> {
        self.topo().parent.map(|idx| self.arena.id_of(idx))
    }

    #[inline]
    pub(in crate::tree) fn first_child(self) -> Option<NodeId> {
        self.topo().first_child.map(|idx| self.arena.id_of(idx))
    }

    #[inline]
    pub(in crate::tree) fn last_child(self) -> Option<NodeId> {
        self.topo().last_child.map(|idx| self.arena.id_of(idx))
    }

    #[inline]
    pub(in crate::tree) fn next(self) -> Option<NodeId> {
        self.topo().next.map(|idx| self.arena.id_of(idx))
    }

    #[inline]
    pub(in crate::tree) fn prev(self) -> Option<NodeId> {
        self.topo().prev.map(|idx| self.arena.id_of(idx))
    }

    #[inline]
    pub(in crate::tree) fn child_count(self) -> u32 {
        self.topo().child_count
    }

    #[inline]
    pub(in crate::tree) fn z_index(self) -> i32 {
        self.topo().z_index
    }

    #[inline]
    pub(in crate::tree) fn kind(self) -> Kind {
        self.topo().kind()
    }

    #[inline]
    pub(in crate::tree) fn state(self) -> crate::tree::NodeState {
        self.topo().state
    }

    #[inline]
    pub(in crate::tree) fn pointer_events(self) -> crate::style::PointerEvents {
        self.topo().pointer_events()
    }

    #[inline]
    pub(in crate::tree) fn layout_flags(self) -> LayoutFlags {
        self.topo().layout_flags
    }

    #[inline]
    pub(in crate::tree) fn paint_flags(self) -> PaintFlags {
        self.topo().paint_flags
    }

    #[inline]
    pub(in crate::tree) fn semantics_dirty(self) -> bool {
        self.topo().flags().contains(TopoFlags::SEMANTICS_DIRTY)
    }

    #[inline]
    pub(in crate::tree) fn has_layout(self) -> bool {
        self.topo().is_layout_active()
    }

    #[inline]
    pub(in crate::tree) fn x(self) -> f32 {
        self.geom().x
    }

    #[inline]
    pub(in crate::tree) fn y(self) -> f32 {
        self.geom().y
    }

    #[inline]
    pub(in crate::tree) fn w(self) -> f32 {
        self.geom().w
    }

    #[inline]
    pub(in crate::tree) fn h(self) -> f32 {
        self.geom().h
    }

    #[inline]
    pub(in crate::tree) fn content_x(self) -> f32 {
        self.geom().content_x
    }

    #[inline]
    pub(in crate::tree) fn content_y(self) -> f32 {
        self.geom().content_y
    }

    #[inline]
    pub(in crate::tree) fn content_w(self) -> f32 {
        self.geom().content_w
    }

    #[inline]
    pub(in crate::tree) fn content_h(self) -> f32 {
        self.geom().content_h
    }

    pub(in crate::tree) fn canvas(self) -> Option<&'a crate::scene::CanvasList> {
        let content = match &self.arena.contents[self.idx.slot()] {
            Content::External(external) => &external.fallback,
            content => content,
        };
        if let Content::Canvas(canvas) = content {
            Some(&canvas.list)
        } else {
            None
        }
    }

    pub(in crate::tree) fn external(
        self,
    ) -> Option<&'a crate::tree::platform_view::PlatformViewSpec> {
        self.arena.contents[self.idx.slot()].external()
    }

    #[inline]
    pub(in crate::tree) fn is_text(self) -> bool {
        self.kind() == Kind::Text
    }

    #[inline]
    pub(in crate::tree) fn is_image(self) -> bool {
        self.kind() == Kind::Image
    }

    #[inline]
    pub(in crate::tree) fn is_scroll(self) -> bool {
        self.kind() == Kind::Scroll
    }

    #[inline]
    pub(in crate::tree) fn is_stack(self) -> bool {
        self.kind() == Kind::Stack
    }

    #[inline]
    pub(in crate::tree) fn is_view(self) -> bool {
        self.kind() == Kind::View
    }

    /// Text and image measure themselves. Every other kind is a box.
    #[inline]
    pub(in crate::tree) fn is_box(self) -> bool {
        self.is_view() || self.is_stack() || self.is_scroll()
    }

    pub(in crate::tree) fn recognizers(self) -> crate::input::RecognizerSet {
        self.behavior().map(|b| b.recognizers).unwrap_or_default()
    }

    pub(in crate::tree) fn semantics(self) -> Option<&'a crate::semantics::SemanticsHint> {
        self.behavior()?.semantics.as_ref()
    }

    pub(in crate::tree) fn drag_axis(self) -> Option<crate::input::DragAxis> {
        use crate::input::DragAxis;
        let behavior = self.behavior()?;
        behavior.recognizers.drag.or(match behavior.drag_claim {
            DragClaim::None => None,
            DragClaim::Free => Some(DragAxis::Free),
            DragClaim::Horizontal => Some(DragAxis::Horizontal),
        })
    }

    pub(in crate::tree) fn hidden_from_paint(self) -> bool {
        self.layout_flags()
            .intersects(LayoutFlags::HIDDEN | LayoutFlags::INLINE_HIDDEN | LayoutFlags::LIST_SPARE)
            || self.paint_flags().contains(PaintFlags::CULL_PAINT)
    }

    pub(in crate::tree) fn hidden_from_semantics(self) -> bool {
        self.hidden_from_paint() || self.behavior().is_some_and(|b| b.semantics_hidden)
    }

    pub(in crate::tree) fn is_pointer(self) -> bool {
        self.behavior()
            .is_some_and(|b| b.pointer || b.zoom || b.event_mask.has_any_pointer())
    }

    pub(in crate::tree) fn has_listener(
        self,
        kind: crate::input::EventKind,
        phase: crate::input::EventPhase,
    ) -> bool {
        self.behavior()
            .is_some_and(|b| b.event_mask.contains(kind, phase))
    }

    pub(in crate::tree) fn is_author_grid(self) -> bool {
        self.layout_flags().contains(LayoutFlags::GRID)
    }

    pub(in crate::tree) fn pushes_opacity(self) -> bool {
        self.alpha().is_some_and(|alpha| alpha != 255)
    }

    pub(in crate::tree) fn paints_transform(self) -> bool {
        self.transform_geom()
            .is_some_and(|geom| !geom.is_identity())
    }

    pub(in crate::tree) fn is_row_flex(self) -> bool {
        let style = self.style();
        style.display == Display::Flex
            && matches!(
                style.flex_direction,
                FlexDirection::Row | FlexDirection::RowReverse
            )
    }

    pub(in crate::tree) fn is_column_flex(self) -> bool {
        let style = self.style();
        style.display == Display::Flex
            && matches!(
                style.flex_direction,
                FlexDirection::Column | FlexDirection::ColumnReverse
            )
    }

    pub(in crate::tree) fn is_flex_line(self) -> bool {
        self.is_row_flex() || self.is_column_flex()
    }

    /// Debug label. Padding, align, and sized are views, so the name follows
    /// the computed flex direction rather than the constructor that made them.
    pub(in crate::tree) fn kind_name(self) -> &'static str {
        match self.kind() {
            Kind::Text => "text",
            Kind::Image => "image",
            Kind::Scroll => "scroll",
            Kind::Stack if self.paint_flags().contains(PaintFlags::CLIP) => "clip",
            Kind::Stack if self.paint_flags().contains(PaintFlags::TRANSFORM) => "transform",
            Kind::Stack if self.alpha().is_some() => "opacity",
            Kind::Stack => "stack",
            Kind::View if self.is_author_grid() => "grid",
            Kind::View if self.is_pointer() => "pointer",
            Kind::View if self.is_row_flex() => "row",
            Kind::View if self.is_column_flex() => "column",
            Kind::View => "view",
        }
    }

    payload_accessors!('a, text, Text, TextPayload);
    payload_accessors!('a, image, Image, ImagePayload);
    payload_accessors!('a, scroll_geom, Scroll, ScrollGeom);

    pub(in crate::tree) fn composites(self) -> bool {
        if self.is_scroll() || self.paints_transform() || self.pushes_opacity() {
            return true;
        }
        if self.paint_flags().contains(PaintFlags::CLIP) {
            return false;
        }
        self.paints_effect()
    }

    pub(in crate::tree) fn paints_effect(self) -> bool {
        let live = |sigma: f32| sigma.is_finite() && sigma > 0.0;
        live(self.blur())
            || live(self.backdrop())
            || self.backdrop_material().is_some()
            || self.color_filter().is_some()
            || !self.drop_shadows().is_empty()
            || self.clip_shape().is_some()
            || !self.mask_images().is_empty()
            || self.blend() != crate::scene::BlendMode::SrcOver
    }

    pub(in crate::tree) fn renders_layers(self, subtree: bool) -> bool {
        if self.alpha() == Some(0) {
            return false;
        }
        self.paints_effect()
            || self.composites()
            || (self.paint_flags().contains(PaintFlags::CLIP) && subtree)
    }

    pub(in crate::tree) fn caches_picture(self) -> bool {
        self.kind() == Kind::Scroll
    }

    pub(in crate::tree) fn accepts_press(self) -> bool {
        self.is_pointer()
            || self.is_focusable()
            || self.recognizers() != crate::input::RecognizerSet::default()
            || self
                .text()
                .is_some_and(|text| text.editor.is_some() || !text.links.is_empty())
    }

    /// True when primary mouse interaction on this node conflicts with desktop window dragging.
    ///
    /// Excludes focusable-only / keyboard nodes, hover/wheel/secondary-click listeners, and plain
    /// scroll containers so edge-to-edge roots and scrolling content do not disable titlebar drag.
    pub(in crate::tree) fn blocks_window_drag(self) -> bool {
        self.behavior()
            .is_some_and(|b| b.pointer || b.event_mask.blocks_window_drag())
            || self.recognizers() != crate::input::RecognizerSet::default()
            || self
                .text()
                .is_some_and(|text| text.editor.is_some() || !text.links.is_empty())
            || self.external().is_some()
    }

    pub(in crate::tree) fn is_focusable(self) -> bool {
        self.behavior().is_some_and(|b| b.focusable)
    }

    pub(in crate::tree) fn fill(self) -> Option<[u8; 4]> {
        self.paint_props().and_then(|paint| paint.fill)
    }

    pub(in crate::tree) fn corners(self) -> Option<crate::scene::CornerShape> {
        let paint = self.paint_props()?;
        (paint.corner_radii.is_some() || paint.corner_curve != 2.0).then(|| {
            crate::scene::CornerShape {
                radii: paint.corner_radii.unwrap_or([paint.corner_radius; 4]),
                curve: paint.corner_curve,
            }
        })
    }

    pub(in crate::tree) fn corner_radius(self) -> f32 {
        self.paint_props()
            .map(|paint| paint.corner_radius)
            .unwrap_or(0.0)
    }

    pub(in crate::tree) fn alpha(self) -> Option<u8> {
        self.paint_props().and_then(|paint| paint.alpha)
    }

    pub(in crate::tree) fn borders(self) -> crate::scene::EdgeBorders {
        self.paint_props()
            .map(|paint| paint.borders)
            .unwrap_or(crate::scene::EdgeBorders::NONE)
    }

    pub(in crate::tree) fn has_border(self) -> bool {
        !self.borders().is_empty()
    }

    pub(in crate::tree) fn gradient(self) -> Option<&'a crate::scene::Gradient> {
        self.paint_props().and_then(|paint| paint.gradient.as_ref())
    }

    pub(in crate::tree) fn box_shadows(self) -> Arc<[crate::scene::BoxShadow]> {
        self.paint_props()
            .map(|paint| Arc::clone(&paint.box_shadows))
            .unwrap_or_else(|| Arc::from([]))
    }

    pub(in crate::tree) fn drop_shadows(self) -> Arc<[crate::scene::DropShadow]> {
        self.paint_props()
            .map(|paint| Arc::clone(&paint.drop_shadows))
            .unwrap_or_else(|| Arc::from([]))
    }

    pub(in crate::tree) fn clip_shape(self) -> Option<&'a crate::style::effects::ClipShape> {
        self.paint_props()?
            .clip_shape
            .as_ref()
            .map(|compiled| &compiled.shape)
    }

    pub(in crate::tree) fn compiled_clip_path(
        self,
    ) -> Option<&'a crate::tree::node::CompiledClipPath> {
        self.paint_props()?.clip_shape.as_ref()
    }

    pub(in crate::tree) fn mask_images(self) -> Arc<[crate::scene::Gradient]> {
        self.paint_props()
            .map(|paint| Arc::clone(&paint.mask_images))
            .unwrap_or_else(|| Arc::from([]))
    }

    pub(in crate::tree) fn shadow(self) -> Option<crate::scene::Shadow> {
        self.paint_props().and_then(|paint| paint.shadow)
    }

    pub(in crate::tree) fn blur(self) -> f32 {
        self.paint_props().map(|paint| paint.blur).unwrap_or(0.0)
    }

    pub(in crate::tree) fn backdrop(self) -> f32 {
        self.paint_props()
            .map(|paint| paint.backdrop)
            .unwrap_or(0.0)
    }

    pub(in crate::tree) fn color_filter(self) -> Option<&'a Arc<crate::scene::ColorMatrix>> {
        self.paint_props()?.color_filter.as_ref()
    }

    pub(in crate::tree) fn backdrop_material(
        self,
    ) -> Option<&'a Arc<crate::scene::BackdropMaterial>> {
        self.paint_props()?.backdrop_material.as_ref()
    }

    pub(in crate::tree) fn blend(self) -> crate::scene::BlendMode {
        self.paint_props()
            .map(|paint| paint.blend)
            .unwrap_or(crate::scene::BlendMode::SrcOver)
    }

    pub(in crate::tree) fn scroll_offset(self) -> (f32, f32) {
        self.scroll_geom()
            .map(|geom| (geom.offset_x, geom.offset_y))
            .unwrap_or((0.0, 0.0))
    }

    /// Offset plus rubber-band. Record and hit testing use this pair.
    pub(in crate::tree) fn scroll_paint(self) -> (f32, f32) {
        self.scroll_geom()
            .map(|geom| {
                (
                    geom.offset_x + geom.overscroll_x,
                    geom.offset_y + geom.overscroll_y,
                )
            })
            .unwrap_or((0.0, 0.0))
    }

    pub(in crate::tree) fn overscroll(self) -> (f32, f32) {
        self.scroll_geom()
            .map(|geom| (geom.overscroll_x, geom.overscroll_y))
            .unwrap_or((0.0, 0.0))
    }

    pub(in crate::tree) fn transform(self) -> TransformGeom {
        self.transform_geom()
            .copied()
            .unwrap_or_else(TransformGeom::identity)
    }
}

pub(in crate::tree) struct NodeMut<'a> {
    pub(in crate::tree) arena: &'a mut NodeArena,
    pub(in crate::tree) idx: SlotIdx,
}

impl NodeMut<'_> {
    #[inline]
    pub(in crate::tree) fn as_ref(&self) -> NodeRef<'_> {
        NodeRef {
            arena: self.arena,
            idx: self.idx,
        }
    }

    #[inline]
    pub(in crate::tree) fn geom_mut(&mut self) -> &mut GeomSlot {
        &mut self.arena.geom[self.idx.slot()]
    }

    #[inline]
    pub(in crate::tree) fn layout_flags_mut(&mut self) -> &mut LayoutFlags {
        &mut self.arena.topo[self.idx.slot()].layout_flags
    }

    #[inline]
    pub(in crate::tree) fn paint_flags_mut(&mut self) -> &mut PaintFlags {
        &mut self.arena.topo[self.idx.slot()].paint_flags
    }

    #[inline]
    pub(in crate::tree) fn state_mut(&mut self) -> &mut crate::tree::NodeState {
        &mut self.arena.topo[self.idx.slot()].state
    }

    #[inline]
    pub(in crate::tree) fn set_pointer_events(&mut self, value: crate::style::PointerEvents) {
        self.arena.topo[self.idx.slot()].set_pointer_events(value);
    }

    #[inline]
    pub(in crate::tree) fn set_z_index(&mut self, value: i32) {
        let slot = &mut self.arena.topo[self.idx.slot()];
        if slot.z_index != value {
            slot.z_index = value;
            self.arena.invalidate_euler();
        }
    }

    #[inline]
    pub(in crate::tree) fn set_semantics_dirty(&mut self, dirty: bool) {
        self.arena.topo[self.idx.slot()].set_flag(TopoFlags::SEMANTICS_DIRTY, dirty);
    }

    #[inline]
    pub(in crate::tree) fn set_layout_spec(&mut self, spec: Option<crate::tree::LayoutSpec>) {
        if let Some(spec) = spec {
            self.arena.layout_spec.insert(self.idx, spec);
        } else {
            self.arena.layout_spec.remove(&self.idx);
        }
    }

    pub(in crate::tree) fn write_paint(&mut self, edit: impl FnOnce(&mut PaintProps)) {
        let entry = self
            .arena
            .paint
            .entry(self.idx)
            .or_insert_with(|| Box::new(PaintProps::default()));
        edit(entry);
        if entry.is_plain() {
            self.arena.paint.remove(&self.idx);
        }
    }

    pub(in crate::tree) fn behavior_mut(&mut self) -> &mut BehaviorData {
        self.arena.behavior.entry(self.idx).or_default()
    }

    pub(in crate::tree) fn set_focusable_flag(&mut self, focusable: bool) {
        if focusable || self.arena.behavior.contains_key(&self.idx) {
            self.behavior_mut().focusable = focusable;
        }
    }

    pub(in crate::tree) fn set_transform(&mut self, geom: Option<TransformGeom>) {
        if let Some(geom) = geom {
            self.arena.transform.insert(self.idx, geom);
        } else {
            self.arena.transform.remove(&self.idx);
        }
    }

    pub(in crate::tree) fn ensure_transform(
        &mut self,
        init: impl FnOnce() -> TransformGeom,
    ) -> &mut TransformGeom {
        self.arena.transform.entry(self.idx).or_insert_with(init)
    }

    pub(in crate::tree) fn transform_mut(&mut self) -> Option<&mut TransformGeom> {
        self.arena.transform.get_mut(&self.idx)
    }

    pub(in crate::tree) fn replace_canvas(
        &mut self,
        next: Option<crate::scene::CanvasList>,
    ) -> Option<crate::scene::CanvasList> {
        let slot = &mut self.arena.contents[self.idx.slot()];
        let content = match slot {
            Content::External(external) => &mut external.fallback,
            content => content,
        };
        let old = std::mem::replace(content, Content::Container);
        let (base, previous) = match old {
            Content::Canvas(canvas) => (canvas.underlying, Some(canvas.list)),
            Content::Container => (None, None),
            other => {
                if next.is_none() {
                    *content = other;
                    return None;
                }
                (Some(Box::new(other)), None)
            }
        };
        *content = match next {
            Some(list) => Content::Canvas(Box::new(CanvasContent {
                list,
                underlying: base,
            })),
            None => base.map_or(Content::Container, |content| *content),
        };
        previous
    }

    pub(in crate::tree) fn set_external(
        &mut self,
        spec: Option<crate::tree::platform_view::PlatformViewSpec>,
    ) {
        let slot = &mut self.arena.contents[self.idx.slot()];
        let old = std::mem::replace(slot, Content::Container);
        let fallback = match old {
            Content::External(view) => view.fallback,
            other => other,
        };
        *slot = match spec {
            Some(spec) => Content::External(Box::new(ExternalContent { spec, fallback })),
            None => fallback,
        };
    }

    payload_mut_accessors!(text_mut, Text, TextPayload);
    payload_mut_accessors!(image_mut, Image, ImagePayload);
    payload_mut_accessors!(scroll_mut, Scroll, ScrollGeom);
}

impl<'a> NodeMut<'a> {
    pub(in crate::tree) fn into_scroll_mut(self) -> Option<&'a mut ScrollGeom> {
        self.arena.contents[self.idx.slot()].scroll_mut()
    }
}
