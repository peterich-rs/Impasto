use std::rc::Rc;
use std::sync::Arc;

use taffy::prelude::*;

use crate::Error;
use crate::tree::layout::{
    align_axes, content_box, finite_number, flex_style, scroll_style_for, stack_style, tracks,
};
use crate::tree::node::{
    Content, ImagePayload, Kind, LayoutFlags, PaintFlags, SlotIdx, TextPayload, TransformGeom,
};
use crate::tree::ops::CreateKind;
use crate::tree::{Alignment, NodeId, TrackSize, Tree};

pub(super) fn row(tree: &mut Tree, gap: f32) -> Result<NodeId, Error> {
    finite_number(gap)?;
    if gap < 0.0 {
        return Err(Error::BadNumber);
    }
    tree.container(Kind::View, flex_style(FlexDirection::Row, gap))
}

pub(super) fn column(tree: &mut Tree, gap: f32) -> Result<NodeId, Error> {
    finite_number(gap)?;
    if gap < 0.0 {
        return Err(Error::BadNumber);
    }
    tree.container(Kind::View, flex_style(FlexDirection::Column, gap))
}

/// Column with min 0, shrink 0, and no parent max. Older constructors keep
/// all constructors use the same sizing defaults.
pub(super) fn view(tree: &mut Tree) -> Result<NodeId, Error> {
    tree.container(Kind::View, crate::tree::style_presets::view_style())
}

pub(super) fn grid(tree: &mut Tree, columns: u16) -> Result<NodeId, Error> {
    let tracks = (0..columns).map(|_| min_content()).collect();
    grid_with_style(
        tree,
        Style {
            display: Display::Grid,
            grid_template_columns: tracks,
            align_items: AlignItems::START,
            justify_items: AlignItems::START,
            flex_shrink: 0.0,
            min_size: crate::tree::style_presets::zero_min(),
            ..content_box()
        },
    )
}

/// Grid with explicit column and row tracks. An empty list is [`Error::BadNumber`].
pub(super) fn grid_tracks(
    tree: &mut Tree,
    columns: &[TrackSize],
    rows: &[TrackSize],
    gap: f32,
) -> Result<NodeId, Error> {
    finite_number(gap)?;
    if gap < 0.0 || columns.is_empty() || rows.is_empty() {
        return Err(Error::BadNumber);
    }
    let columns = tracks(columns)?;
    let rows = tracks(rows)?;
    grid_with_style(
        tree,
        Style {
            display: Display::Grid,
            grid_template_columns: columns,
            grid_template_rows: rows,
            gap: Size {
                width: length(gap),
                height: length(gap),
            },
            align_items: AlignItems::STRETCH,
            justify_items: AlignItems::STRETCH,
            flex_shrink: 0.0,
            min_size: crate::tree::style_presets::zero_min(),
            ..content_box()
        },
    )
}

/// Inset wrapper. A column, so several children stack and each one stretches
/// to the inner width. A row here laid siblings out sideways and left the
/// single child at its content width.
pub(super) fn padding(tree: &mut Tree, edges: f32) -> Result<NodeId, Error> {
    finite_number(edges)?;
    if edges < 0.0 {
        return Err(Error::BadNumber);
    }
    let edge = length(edges);
    tree.container(
        Kind::View,
        Style {
            display: Display::Flex,
            flex_direction: FlexDirection::Column,
            flex_shrink: 0.0,
            min_size: crate::tree::style_presets::zero_min(),
            align_items: AlignItems::STRETCH,
            padding: Rect {
                left: edge,
                right: edge,
                top: edge,
                bottom: edge,
            },
            ..content_box()
        },
    )
}

pub(super) fn align(tree: &mut Tree, alignment: Alignment) -> Result<NodeId, Error> {
    let (cross, main) = align_axes(alignment);
    tree.container(
        Kind::View,
        Style {
            display: Display::Flex,
            flex_shrink: 0.0,
            min_size: crate::tree::style_presets::zero_min(),
            align_items: cross,
            justify_content: main,
            ..content_box()
        },
    )
}

pub(super) fn create_list_cell(
    tree: &mut Tree,
    axis: crate::tree::list::ListAxis,
) -> Result<NodeId, Error> {
    let mut style = crate::tree::style_presets::view_style();
    let cross = Dimension::percent(1.0);
    match axis {
        crate::tree::list::ListAxis::Vertical => style.size.width = cross,
        crate::tree::list::ListAxis::Horizontal => style.size.height = cross,
    }
    let id = allocate_node(tree, Kind::View, style, Content::Container)?;
    let mut node = tree.node_mut(id)?;
    node.layout_flags_mut()
        .insert(LayoutFlags::LIST_CELL | LayoutFlags::LIST_SPARE | LayoutFlags::RELAYOUT_BOUNDARY);
    node.paint_flags_mut()
        .insert(PaintFlags::PICTURE_OWNER | PaintFlags::REPAINT_BOUNDARY);
    let idx = node.idx;
    tree.layout
        .arena
        .set_independent_root(&mut tree.store.nodes, idx);
    Ok(id)
}

pub(super) fn sized(tree: &mut Tree, width: f32, height: f32) -> Result<NodeId, Error> {
    finite_number(width)?;
    finite_number(height)?;
    if width < 0.0 || height < 0.0 {
        return Err(Error::BadNumber);
    }
    let id = tree.container(
        Kind::View,
        Style {
            flex_shrink: 0.0,
            min_size: crate::tree::style_presets::zero_min(),
            size: Size {
                width: length(width),
                height: length(height),
            },
            ..content_box()
        },
    )?;
    tree.node_mut(id)?
        .layout_flags_mut()
        .insert(LayoutFlags::RELAYOUT_BOUNDARY);
    Ok(id)
}

pub(super) fn stack(tree: &mut Tree) -> Result<NodeId, Error> {
    tree.container(Kind::Stack, stack_style())
}

/// Clips descendants to this border box. A radius of zero is a rectangle.
///
/// Hit testing uses the rounded outline. A point in the corner does not reach a child.
pub(super) fn clip(tree: &mut Tree, corner_radius: f32) -> Result<NodeId, Error> {
    finite_number(corner_radius)?;
    if corner_radius < 0.0 {
        return Err(Error::BadNumber);
    }
    let id = tree.container(Kind::Stack, stack_style())?;
    let mut node = tree.node_mut(id)?;
    node.paint_flags_mut().insert(PaintFlags::CLIP);
    node.paint_flags_mut().insert(PaintFlags::REPAINT_BOUNDARY);
    node.write_paint(|paint| paint.corner_radius = corner_radius);
    Ok(id)
}

/// Composites descendants as one layer. `alpha` is 0–255.
pub(super) fn opacity(tree: &mut Tree, alpha: u8) -> Result<NodeId, Error> {
    let id = tree.container(Kind::Stack, stack_style())?;
    let mut node = tree.node_mut(id)?;
    node.paint_flags_mut().insert(PaintFlags::REPAINT_BOUNDARY);
    node.write_paint(|paint| paint.alpha = Some(alpha));
    Ok(id)
}

/// A viewport. Children lay out at their full size and may overflow the box.
///
/// The border box is the viewport. `set_scroll_offset` moves paint and hit
/// testing only, so a scroll frame does not invalidate Taffy's layout cache.
/// The axis is [`crate::motion::ScrollAxis::Both`].
pub(super) fn scroll(tree: &mut Tree) -> Result<NodeId, Error> {
    tree.scroll_with(crate::motion::ScrollAxis::Both)
}

/// [`Tree::scroll`] locked to `axis` from the start.
pub(super) fn scroll_with(
    tree: &mut Tree,
    axis: crate::motion::ScrollAxis,
) -> Result<NodeId, Error> {
    let id = allocate_node(
        tree,
        Kind::Scroll,
        scroll_style_for(axis),
        Content::Container,
    )?;
    if let Some(geom) = tree.node_mut(id)?.scroll_mut() {
        geom.axis = axis;
    }
    Ok(id)
}

/// A paint transform around the current origin. Layout ignores it.
///
/// Hit testing inverts the same translate, clockwise rotate, and uniform scale
/// the recorder pushes.
///
/// The initial transform is identity: no translation, no rotation, scale 1.
pub(super) fn transform(tree: &mut Tree) -> Result<NodeId, Error> {
    let id = tree.container(Kind::Stack, stack_style())?;
    let mut node = tree.node_mut(id)?;
    node.paint_flags_mut().insert(PaintFlags::TRANSFORM);
    node.paint_flags_mut().insert(PaintFlags::REPAINT_BOUNDARY);
    node.set_transform(Some(TransformGeom::identity()));
    Ok(id)
}

pub(super) fn text(
    tree: &mut Tree,
    utf8: impl Into<String>,
    font_size: f32,
    color: [u8; 4],
) -> Result<NodeId, Error> {
    create_text_node(tree, Arc::from(utf8.into()), font_size, color)
}

pub(super) fn create_text_node(
    tree: &mut Tree,
    utf8: Arc<str>,
    font_size: f32,
    color: [u8; 4],
) -> Result<NodeId, Error> {
    finite_number(font_size)?;
    if font_size < 0.0 {
        return Err(Error::BadNumber);
    }
    let id = allocate_node(
        tree,
        Kind::Text,
        content_box(),
        Content::Text(Box::new(TextPayload::new(utf8, font_size, color))),
    )?;
    tree.note_text(id);
    Ok(id)
}

pub(super) fn image(
    tree: &mut Tree,
    source: impl Into<String>,
    width: f32,
    height: f32,
) -> Result<NodeId, Error> {
    create_image_node(tree, Arc::from(source.into()), width, height, false)
}

pub(super) fn create_image_node(
    tree: &mut Tree,
    source: Arc<str>,
    width: f32,
    height: f32,
    required: bool,
) -> Result<NodeId, Error> {
    let id = allocate_node(
        tree,
        Kind::Image,
        content_box(),
        Content::Image(Box::new(ImagePayload {
            source: Arc::clone(&source),
            width,
            height,
            mode: crate::scene::ContentMode::Fill,
            required,
        })),
    )?;
    tree.note_image(&source, 1);
    Ok(id)
}

/// Paints its border box and sizes itself to its children.
///
/// `corner_radius` is in scene points. Zero paints a sharp rectangle and does not
/// change hit testing.
pub(super) fn decorated(
    tree: &mut Tree,
    color: [u8; 4],
    corner_radius: f32,
) -> Result<NodeId, Error> {
    let id = tree.container(Kind::View, flex_style(FlexDirection::Column, 0.0))?;
    let mut node = tree.node_mut(id)?;
    node.write_paint(|paint| {
        paint.fill = Some(color);
        paint.corner_radius = corner_radius;
    });
    Ok(id)
}

/// A view with pointer listeners participates in target selection.
pub(super) fn set_event_listener(
    tree: &mut Tree,
    id: NodeId,
    kind: crate::input::EventKind,
    phase: crate::input::EventPhase,
    enabled: bool,
) -> Result<(), Error> {
    let mut node = tree.node_mut(id)?;
    let before = node.as_ref().is_pointer();
    if enabled {
        node.behavior_mut().event_mask.set(kind, phase, true);
    } else if let Some(b) = node.arena.behavior.get_mut(&node.idx) {
        b.event_mask.set(kind, phase, false);
    }
    if before != node.as_ref().is_pointer() {
        tree.interaction.mark_hit_dirty();
        tree.mark_semantics_text(id);
    }
    Ok(())
}

pub(super) fn set_pointer_target(tree: &mut Tree, id: NodeId) -> Result<(), Error> {
    tree.node_mut(id)?.behavior_mut().pointer = true;
    tree.mark_semantics_text(id);
    Ok(())
}

pub(super) fn set_zoom_target(tree: &mut Tree, id: NodeId, enabled: bool) -> Result<(), Error> {
    if enabled {
        tree.node_mut(id)?.behavior_mut().zoom = true;
    } else {
        let idx = tree.store.nodes.idx(id)?;
        if let Some(behavior) = tree.store.nodes.behavior.get_mut(&idx) {
            behavior.zoom = false;
        }
    }
    Ok(())
}

pub(super) fn pointer_region(tree: &mut Tree) -> Result<NodeId, Error> {
    let id = tree.container(
        Kind::View,
        Style {
            display: Display::Flex,
            flex_shrink: 0.0,
            min_size: crate::tree::style_presets::zero_min(),
            align_items: AlignItems::STRETCH,
            justify_content: JustifyContent::START,
            ..content_box()
        },
    )?;
    tree.set_pointer_target(id)?;
    Ok(id)
}

pub(super) fn grid_with_style(tree: &mut Tree, style: Style) -> Result<NodeId, Error> {
    let id = tree.container(Kind::View, style)?;
    tree.node_mut(id)?
        .layout_flags_mut()
        .insert(LayoutFlags::GRID);
    Ok(id)
}

pub(super) fn container(tree: &mut Tree, kind: Kind, style: Style) -> Result<NodeId, Error> {
    allocate_node(tree, kind, style, Content::Container)
}

#[doc(hidden)]
pub(super) fn create_node(tree: &mut Tree, kind: CreateKind) -> Result<NodeId, Error> {
    match kind {
        CreateKind::View => tree.container(Kind::View, crate::tree::style_presets::view_style()),
        CreateKind::ListCell(axis) => tree.create_list_cell(axis),
        CreateKind::Stack => tree.container(Kind::Stack, stack_style()),
        CreateKind::Scroll(axis) => {
            let id = tree.scroll_with(axis)?;
            tree.set_scroll_physics(
                id,
                crate::motion::ScrollPhysics {
                    accept: crate::motion::ScrollAccept::Overflow,
                    ..crate::motion::ScrollPhysics::BOUNCING
                },
            )?;
            Ok(id)
        }
        CreateKind::Image(image) => {
            let [width, height] = image.intrinsic;
            create_image_node(tree, image.source, width, height, image.required)
        }
        CreateKind::Paragraph(text) => {
            let id = create_text_node(tree, text, 16.0, [24, 24, 27, 255])?;
            tree.node_mut(id)?
                .text_mut()
                .ok_or(Error::NotText)?
                .paragraph = true;
            Ok(id)
        }
        CreateKind::Literal(text) => create_text_node(tree, text, 16.0, [24, 24, 27, 255]),
        CreateKind::Input => {
            let id = create_text_node(tree, Arc::from(""), 16.0, [24, 24, 27, 255])?;
            tree.text_edit(id, crate::text::Edit::Load(String::new()))?;
            tree.set_focusable(id, true)?;
            Ok(id)
        }
    }
}

pub(super) fn allocate_node(
    tree: &mut Tree,
    kind: Kind,
    style: Style,
    content: Content,
) -> Result<NodeId, Error> {
    let (id, idx) = if let Some(id) = tree.store.free_slots.pop()
        && let Some(idx) = SlotIdx::from_node(id)
    {
        (id, idx)
    } else {
        let idx = tree.store.nodes.allocate_slot()?;
        (
            NodeId {
                index: idx.index(),
                generation: 1,
            },
            idx,
        )
    };
    let style = Rc::new(style);
    let mut extra_layout = LayoutFlags::empty();
    let mut extra_paint = PaintFlags::empty();
    if tree.store.root.is_none() {
        tree.store.root = Some(id);
        extra_layout.insert(LayoutFlags::RELAYOUT_BOUNDARY);
        extra_paint.insert(PaintFlags::REPAINT_BOUNDARY);
    }
    tree.store
        .nodes
        .init_slot(idx, kind, style, content, extra_layout, extra_paint);
    tree.layout.arena.ensure_slot(idx);
    Ok(id)
}
