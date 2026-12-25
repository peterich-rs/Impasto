use super::{
    AlignItems, Alignment, Arc, AxisSize, Edges, Error, FlexDirection, FlexWrap, GridLine,
    GridTemplateComponent, Inset, Justify, Line, NodeId, PaintFlags, Position, Rc, Size, Style,
    Tree, align_axes, align_self, alpha_bucket, auto_points, axis_dimension, axis_size_of,
    edge_rect, fill_track, finite_number, finite_positive, grid_line_of, grid_placement,
    inset_edge, justify_content, length, margin_rect, percent, points_of,
};

fn edit_taffy_style(
    tree: &mut Tree,
    id: NodeId,
    edit: impl FnOnce(&mut Style) -> Result<(), Error>,
) -> Result<(), Error> {
    let mut style = tree.node(id)?.style().as_ref().clone();
    edit(&mut style)?;
    tree.write_style(id, style)
}

/// The foreground of text or the fill of a decorated box.
pub(in crate::tree) fn color(tree: &Tree, id: NodeId) -> Result<Option<[u8; 4]>, Error> {
    let node = tree.node(id)?;
    Ok(node.text().map(|text| text.color).or_else(|| node.fill()))
}

/// Foreground for text, fill for a decorated box.
pub(in crate::tree) fn set_color(tree: &mut Tree, id: NodeId, color: [u8; 4]) -> Result<(), Error> {
    if tree.node(id)?.is_text() {
        {
            let mut node = tree.node_mut(id)?;
            let Some(text) = node.text_mut() else {
                return Err(Error::NotText);
            };
            if text.color == color {
                return Ok(());
            }
            text.color = color;
        }
        // Color is paint. The measure key ignores it.
        tree.mark_repaint(id);
        return Ok(());
    }
    if let Some(previous) = tree.node(id)?.fill() {
        if previous == color {
            return Ok(());
        }
        tree.node_mut(id)?
            .write_paint(|paint| paint.fill = Some(color));
        if !crate::tree::record::update_retained_rect(tree, id) {
            tree.mark_repaint(id);
        }
        return Ok(());
    }
    Err(Error::WrongKind)
}

pub(in crate::tree) fn set_gap(tree: &mut Tree, id: NodeId, gap: f32) -> Result<(), Error> {
    finite_number(gap)?;
    if !tree.node(id)?.is_flex_line() || !tree.node(id)?.is_box() {
        return Err(Error::WrongKind);
    }
    edit_taffy_style(tree, id, |style| {
        style.gap = Size {
            width: length(gap),
            height: length(gap),
        };
        Ok(())
    })
}

pub(in crate::tree) fn set_layout_spec(
    tree: &mut Tree,
    id: NodeId,
    spec: Option<super::super::LayoutSpec>,
) -> Result<(), Error> {
    if !tree.node(id)?.is_box() {
        return Err(Error::WrongKind);
    }
    if let Some(super::super::LayoutSpec::Masonry {
        columns,
        column_gap,
        row_gap,
    }) = spec
        && (!(1..=super::super::MAX_MASONRY_COLUMNS).contains(&columns)
            || !column_gap.is_finite()
            || column_gap < 0.0
            || !row_gap.is_finite()
            || row_gap < 0.0)
    {
        return Err(Error::BadNumber);
    }
    let mut node = tree.node_mut(id)?;
    node.set_layout_spec(spec);
    let idx = node.idx;
    if tree.store.nodes.topo[idx.slot()].is_layout_active() {
        tree.layout.arena.invalidate_spec(&tree.store.nodes, idx);
    }
    tree.mark_layout_from(id);
    tree.dirty_every_picture();
    Ok(())
}

/// Sets flex grow on this node. The value must be zero or positive.
///
/// Marks the tree dirty and keeps the previous geometry until the next `layout`.
/// Free space exists when the flex parent has a definite main-axis size.
pub(in crate::tree) fn set_grow(tree: &mut Tree, id: NodeId, grow: f32) -> Result<(), Error> {
    if !grow.is_finite() {
        return Err(Error::BadNumber);
    }
    if grow < 0.0 {
        return Err(Error::NegativeGrow);
    }
    edit_taffy_style(tree, id, |style| {
        style.flex_grow = grow;
        Ok(())
    })
}

pub(in crate::tree) fn set_padding(tree: &mut Tree, id: NodeId, edges: f32) -> Result<(), Error> {
    set_padding_edges(tree, id, Edges::all(edges))
}

/// Padding on a container. A non-finite edge leaves the style unchanged.
pub(in crate::tree) fn set_padding_edges(
    tree: &mut Tree,
    id: NodeId,
    edges: Edges,
) -> Result<(), Error> {
    let padding = edge_rect(edges)?;
    if !tree.node(id)?.is_box() {
        return Err(Error::WrongKind);
    }
    edit_taffy_style(tree, id, |style| {
        style.padding = padding;
        Ok(())
    })
}

/// Replaces one padding edge. The other three stay as stored on the node.
pub(in crate::tree) fn set_padding_edge(
    tree: &mut Tree,
    id: NodeId,
    edge: super::super::BoxEdge,
    value: f32,
) -> Result<(), Error> {
    finite_number(value)?;
    let current = tree.node(id)?.style().padding;
    let mut edges = Edges {
        top: points_of(current.top),
        right: points_of(current.right),
        bottom: points_of(current.bottom),
        left: points_of(current.left),
    };
    match edge {
        super::super::BoxEdge::Top => edges.top = value,
        super::super::BoxEdge::Right => edges.right = value,
        super::super::BoxEdge::Bottom => edges.bottom = value,
        super::super::BoxEdge::Left => edges.left = value,
    }
    set_padding_edges(tree, id, edges)
}

/// Replaces one inset edge. `None` is auto.
pub(in crate::tree) fn set_inset_edge(
    tree: &mut Tree,
    id: NodeId,
    edge: super::super::BoxEdge,
    value: Option<f32>,
) -> Result<(), Error> {
    let current = tree.node(id)?.style().inset;
    let mut inset = Inset {
        top: auto_points(current.top),
        right: auto_points(current.right),
        bottom: auto_points(current.bottom),
        left: auto_points(current.left),
    };
    match edge {
        super::super::BoxEdge::Top => inset.top = value,
        super::super::BoxEdge::Right => inset.right = value,
        super::super::BoxEdge::Bottom => inset.bottom = value,
        super::super::BoxEdge::Left => inset.left = value,
    }
    set_inset(tree, id, inset)
}

/// Replaces one transform component. Scale stays uniform.
pub(in crate::tree) fn set_transform_component(
    tree: &mut Tree,
    id: NodeId,
    component: u8,
    value: f32,
) -> Result<(), Error> {
    let current = tree.node(id)?.transform();
    let (x, y, rotate, scale) = match component {
        0 => (
            value,
            current.translate_y,
            current.rotate_rad,
            current.scale_x,
        ),
        1 => (
            current.translate_x,
            value,
            current.rotate_rad,
            current.scale_x,
        ),
        2 => (
            current.translate_x,
            current.translate_y,
            value,
            current.scale_x,
        ),
        _ => (
            current.translate_x,
            current.translate_y,
            current.rotate_rad,
            value,
        ),
    };
    tree.set_transform(id, x, y, rotate, scale)
}

/// Margin on any node, in scene points.
pub(in crate::tree) fn set_margin(tree: &mut Tree, id: NodeId, edges: Edges) -> Result<(), Error> {
    let margin = margin_rect(edges)?;
    edit_taffy_style(tree, id, |style| {
        style.margin = margin;
        Ok(())
    })
}

pub(in crate::tree) fn set_min_size(
    tree: &mut Tree,
    id: NodeId,
    width: f32,
    height: f32,
) -> Result<(), Error> {
    let width = finite_positive(width)?;
    let height = finite_positive(height)?;
    {
        let style = tree.node(id)?.style();
        if style.min_size.width == length(width) && style.min_size.height == length(height) {
            return Ok(());
        }
    }
    edit_taffy_style(tree, id, |style| {
        style.min_size = Size {
            width: length(width),
            height: length(height),
        };
        Ok(())
    })
}

/// Min size where either axis may be a percentage of the parent.
/// `Fraction(0.5)` is `min-width: 50%`; `Auto` leaves that axis alone.
pub(in crate::tree) fn set_min_axis(
    tree: &mut Tree,
    id: NodeId,
    width: AxisSize,
    height: AxisSize,
) -> Result<(), Error> {
    edit_taffy_style(tree, id, |style| {
        if width != AxisSize::Auto {
            style.min_size.width = axis_dimension(width)?;
        }
        if height != AxisSize::Auto {
            style.min_size.height = axis_dimension(height)?;
        }
        Ok(())
    })
}

/// Max size where either axis may be a percentage of the parent.
/// `Fraction(0.8)` is `max-width: 80%`; `Auto` leaves that axis alone.
pub(in crate::tree) fn set_max_axis(
    tree: &mut Tree,
    id: NodeId,
    width: AxisSize,
    height: AxisSize,
) -> Result<(), Error> {
    edit_taffy_style(tree, id, |style| {
        if width != AxisSize::Auto {
            style.max_size.width = axis_dimension(width)?;
        }
        if height != AxisSize::Auto {
            style.max_size.height = axis_dimension(height)?;
        }
        Ok(())
    })
}

pub(in crate::tree) fn set_max_size(
    tree: &mut Tree,
    id: NodeId,
    width: f32,
    height: f32,
) -> Result<(), Error> {
    let width = finite_positive(width)?;
    let height = finite_positive(height)?;
    edit_taffy_style(tree, id, |style| {
        style.max_size = Size {
            width: length(width),
            height: length(height),
        };
        Ok(())
    })
}

pub(in crate::tree) fn set_shrink(tree: &mut Tree, id: NodeId, shrink: f32) -> Result<(), Error> {
    finite_number(shrink)?;
    if shrink < 0.0 {
        return Err(Error::BadNumber);
    }
    edit_taffy_style(tree, id, |style| {
        style.flex_shrink = shrink;
        Ok(())
    })
}

pub(in crate::tree) fn set_basis(tree: &mut Tree, id: NodeId, basis: f32) -> Result<(), Error> {
    let basis = finite_positive(basis)?;
    edit_taffy_style(tree, id, |style| {
        style.flex_basis = length(basis);
        Ok(())
    })
}

pub(in crate::tree) fn set_align_self(
    tree: &mut Tree,
    id: NodeId,
    alignment: Alignment,
) -> Result<(), Error> {
    edit_taffy_style(tree, id, |style| {
        style.align_self = Some(align_self(alignment));
        Ok(())
    })
}

/// Corner radius of a decorated box or a clip, in scene points.
pub(in crate::tree) fn set_radius(tree: &mut Tree, id: NodeId, radius: f32) -> Result<(), Error> {
    let radius = finite_positive(radius)?;
    let mut node = tree.node_mut(id)?;
    if !node.as_ref().is_box() {
        return Err(Error::WrongKind);
    }
    node.write_paint(|paint| paint.corner_radius = radius);
    let _ = node;
    if !crate::tree::record::update_retained_rect(tree, id)
        && !crate::tree::record::update_clip_radius(tree, id)
    {
        tree.mark_repaint(id);
    }
    Ok(())
}

/// When `cull` is set, record and hit testing skip this subtree.
/// The laid-out box does not change.
pub(in crate::tree) fn set_cull_paint(
    tree: &mut Tree,
    id: NodeId,
    cull: bool,
) -> Result<(), Error> {
    {
        let mut node = tree.node_mut(id)?;
        if node.as_ref().paint_flags().contains(PaintFlags::CULL_PAINT) == cull {
            return Ok(());
        }
        node.paint_flags_mut().set(PaintFlags::CULL_PAINT, cull);
    }
    if cull {
        let gestures = tree.conceal(id);
        tree.interaction.push_pending(gestures);
    }
    tree.mark_semantics_chain(id);
    tree.repaint_ancestors(id);
    Ok(())
}

/// Alpha of an opacity container, 0–255. Does not invalidate layout.
pub(in crate::tree) fn set_alpha(tree: &mut Tree, id: NodeId, alpha: u8) -> Result<(), Error> {
    if tree.node(id)?.alpha().is_none() {
        return Err(Error::WrongKind);
    }
    write_alpha(tree, id, alpha)
}

pub(in crate::tree) fn write_alpha(tree: &mut Tree, id: NodeId, alpha: u8) -> Result<(), Error> {
    if tree.node(id)?.alpha().unwrap_or(255) == alpha {
        return Ok(());
    }
    let previous = alpha_bucket(tree.node(id)?.alpha());
    tree.node_mut(id)?
        .write_paint(|paint| paint.alpha = Some(alpha));
    if tree.node(id)?.image().is_some() {
        if alpha == 0 {
            tree.scene.zero_alpha_images.insert(id);
        } else {
            tree.scene.zero_alpha_images.remove(&id);
        }
    }
    let next = alpha_bucket(tree.node(id)?.alpha());
    let persistent_layer = tree
        .scene
        .motion_layers
        .get(&id)
        .is_some_and(|layers| layers.transition_opacity);
    if previous == next || persistent_layer {
        if !crate::tree::record::update_opacity_slot(tree, id, alpha) {
            if previous == next {
                tree.paint_layer_value();
            } else {
                tree.repaint_ancestors(id);
            }
        }
    } else {
        tree.repaint_ancestors(id);
    }
    Ok(())
}

pub(in crate::tree) fn set_align(
    tree: &mut Tree,
    id: NodeId,
    alignment: Alignment,
) -> Result<(), Error> {
    if !tree.node(id)?.is_box() {
        return Err(Error::WrongKind);
    }
    let (cross, main) = align_axes(alignment);
    edit_taffy_style(tree, id, |style| {
        style.align_items = cross;
        style.justify_content = main;
        Ok(())
    })
}

/// `true` writes the reverse direction of a row or a column.
pub(in crate::tree) fn set_reverse(
    tree: &mut Tree,
    id: NodeId,
    reverse: bool,
) -> Result<(), Error> {
    let node = tree.node(id)?;
    if !node.is_box() || !node.is_flex_line() {
        return Err(Error::WrongKind);
    }
    let column = node.is_column_flex();
    edit_taffy_style(tree, id, |style| {
        style.flex_direction = match (column, reverse) {
            (true, true) => FlexDirection::ColumnReverse,
            (true, false) => FlexDirection::Column,
            (false, true) => FlexDirection::RowReverse,
            (false, false) => FlexDirection::Row,
        };
        Ok(())
    })
}

/// Content width and height from the last [`Tree::set_viewport`].
///
/// `(0, 0)` before the session receives metrics.
pub(in crate::tree) fn viewport_size(tree: &Tree) -> (f32, f32) {
    tree.viewport.viewport_size()
}

/// Cross-axis alignment of a row or column.
///
/// [`crate::tree::RowCrossAlign::Baseline`] on a column returns `Ok` and leaves the style
/// alone. [`crate::tree::RowCrossAlign::Stretch`] writes `AlignItems::STRETCH`.
pub(in crate::tree) fn set_row_cross(
    tree: &mut Tree,
    id: NodeId,
    align: super::super::RowCrossAlign,
) -> Result<(), Error> {
    let node = tree.node(id)?;
    if !node.is_box() || !node.is_flex_line() {
        return Err(Error::WrongKind);
    }
    if node.is_column_flex() && align == super::super::RowCrossAlign::Baseline {
        return Ok(());
    }
    let cross = match align {
        super::super::RowCrossAlign::Start => AlignItems::START,
        super::super::RowCrossAlign::Baseline => AlignItems::BASELINE,
        super::super::RowCrossAlign::Center => AlignItems::CENTER,
        super::super::RowCrossAlign::End => AlignItems::END,
        super::super::RowCrossAlign::Stretch => AlignItems::STRETCH,
    };
    edit_taffy_style(tree, id, |style| {
        style.align_items = cross;
        Ok(())
    })
}

/// Main-axis alignment of a row or column.
pub(in crate::tree) fn set_justify(
    tree: &mut Tree,
    id: NodeId,
    justify: Justify,
) -> Result<(), Error> {
    if !tree.node(id)?.is_box() || !tree.node(id)?.is_flex_line() {
        return Err(Error::WrongKind);
    }
    edit_taffy_style(tree, id, |style| {
        style.justify_content = justify_content(justify);
        Ok(())
    })
}

/// `true` lets a row or column wrap onto another line.
pub(in crate::tree) fn set_wrap(tree: &mut Tree, id: NodeId, wrap: bool) -> Result<(), Error> {
    if !tree.node(id)?.is_box() || !tree.node(id)?.is_flex_line() {
        return Err(Error::WrongKind);
    }
    edit_taffy_style(tree, id, |style| {
        style.flex_wrap = if wrap {
            FlexWrap::Wrap
        } else {
            FlexWrap::NoWrap
        };
        Ok(())
    })
}

/// Width and height become 100% of the parent, or of the viewport when this is the root.
///
/// Minimum size is zero and both flex factors are one. A row or column can
/// shrink this node to the space left after siblings, which is what keeps a
/// tab bar on screen. The factors are stored even when `fill` runs before
/// insert: JSX sets the prop at creation. An indefinite parent treats the
/// percentage as auto, so the node still sizes to its content. A filled
/// stack, clip, opacity, or transform uses `minmax(0, 1fr)`. A plain `1fr`
/// track is `minmax(auto, 1fr)` and grows with the child past the box.
pub(in crate::tree) fn set_fill(tree: &mut Tree, id: NodeId) -> Result<(), Error> {
    let is_stack = tree.node(id)?.is_stack();
    edit_taffy_style(tree, id, |style| {
        style.size = Size {
            width: percent(1.0_f32),
            height: percent(1.0_f32),
        };
        style.min_size = Size {
            width: length(0.0_f32),
            height: length(0.0_f32),
        };
        style.flex_grow = 1.0;
        style.flex_shrink = 1.0;
        if is_stack {
            style.grid_template_columns = vec![GridTemplateComponent::Single(fill_track())];
            style.grid_template_rows = vec![GridTemplateComponent::Single(fill_track())];
        }
        Ok(())
    })
}

pub(in crate::tree) fn set_size(
    tree: &mut Tree,
    id: NodeId,
    width: f32,
    height: f32,
) -> Result<(), Error> {
    if !tree.node(id)?.is_box() {
        return Err(Error::WrongKind);
    }
    let width = finite_positive(width)?;
    let height = finite_positive(height)?;
    let width = length(width);
    let height = length(height);
    {
        let style = tree.node(id)?.style();
        if style.size.width == width && style.size.height == height {
            return Ok(());
        }
    }
    edit_taffy_style(tree, id, |style| {
        style.size = Size { width, height };
        Ok(())
    })
}

/// Width and height for any styled node. Does not change [`Tree::set_size`].
pub(in crate::tree) fn set_axis_size(
    tree: &mut Tree,
    id: NodeId,
    width: AxisSize,
    height: AxisSize,
) -> Result<(), Error> {
    let width = axis_dimension(width)?;
    let height = axis_dimension(height)?;
    {
        let style = tree.node(id)?.style();
        if style.size.width == width && style.size.height == height {
            return Ok(());
        }
    }
    edit_taffy_style(tree, id, |style| {
        style.size = Size { width, height };
        Ok(())
    })
}

/// Replaces one size axis. The other axis stays as stored on the node.
pub(in crate::tree) fn set_size_axis(
    tree: &mut Tree,
    id: NodeId,
    axis: u8,
    size: AxisSize,
) -> Result<(), Error> {
    let current = tree.node(id)?.style().size;
    let width = if axis == 0 {
        size
    } else {
        axis_size_of(current.width)
    };
    let height = if axis == 0 {
        axis_size_of(current.height)
    } else {
        size
    };
    set_axis_size(tree, id, width, height)
}

/// Width divided by height. `None` clears it. Zero is not a clear.
pub(in crate::tree) fn set_aspect_ratio(
    tree: &mut Tree,
    id: NodeId,
    ratio: Option<f32>,
) -> Result<(), Error> {
    if let Some(ratio) = ratio
        && !(ratio.is_finite() && ratio > 0.0)
    {
        return Err(Error::BadNumber);
    }
    edit_taffy_style(tree, id, |style| {
        style.aspect_ratio = ratio;
        Ok(())
    })
}

/// `true` writes `Position::Absolute`. `false` restores `Relative`.
pub(in crate::tree) fn set_position(
    tree: &mut Tree,
    id: NodeId,
    absolute: bool,
) -> Result<(), Error> {
    edit_taffy_style(tree, id, |style| {
        style.position = if absolute {
            Position::Absolute
        } else {
            Position::Relative
        };
        Ok(())
    })
}

/// Four edges, in scene points. `None` is auto. A number may be negative.
pub(in crate::tree) fn set_inset(tree: &mut Tree, id: NodeId, inset: Inset) -> Result<(), Error> {
    let top = inset_edge(inset.top)?;
    let right = inset_edge(inset.right)?;
    let bottom = inset_edge(inset.bottom)?;
    let left = inset_edge(inset.left)?;
    edit_taffy_style(tree, id, |style| {
        style.inset = taffy::Rect {
            top,
            right,
            bottom,
            left,
        };
        Ok(())
    })
}

/// Places a child of an author grid. Stack-like grids return [`Error::WrongKind`].
pub(in crate::tree) fn set_grid_placement(
    tree: &mut Tree,
    id: NodeId,
    column_start: GridLine,
    column_end: GridLine,
    row_start: GridLine,
    row_end: GridLine,
) -> Result<(), Error> {
    let Some(parent) = tree.node(id)?.parent() else {
        return Err(Error::WrongKind);
    };
    if !tree.node(parent)?.is_author_grid() {
        return Err(Error::WrongKind);
    }
    let start_column = grid_placement(column_start)?;
    let end_column = grid_placement(column_end)?;
    let start_row = grid_placement(row_start)?;
    let end_row = grid_placement(row_end)?;
    edit_taffy_style(tree, id, |style| {
        style.grid_column = Line {
            start: start_column,
            end: end_column,
        };
        style.grid_row = Line {
            start: start_row,
            end: end_row,
        };
        Ok(())
    })
}

/// Replaces one grid line. The other three stay as stored on the node.
pub(in crate::tree) fn set_grid_line(
    tree: &mut Tree,
    id: NodeId,
    edge: u8,
    line: GridLine,
) -> Result<(), Error> {
    let style = Rc::clone(tree.node(id)?.style());
    let mut column_start = grid_line_of(style.grid_column.start.clone());
    let mut column_end = grid_line_of(style.grid_column.end.clone());
    let mut row_start = grid_line_of(style.grid_row.start.clone());
    let mut row_end = grid_line_of(style.grid_row.end.clone());
    match edge {
        0 => column_start = line,
        1 => column_end = line,
        2 => row_start = line,
        _ => row_end = line,
    }
    set_grid_placement(tree, id, column_start, column_end, row_start, row_end)
}

/// Replace the image resource. `intrinsic` is the measure fallback only.
///
/// `None` leaves the stored intrinsic size alone, including the zero
/// placeholder used before a resource is known. Author width and height
/// stay on the style sources.
pub(in crate::tree) fn set_image(
    tree: &mut Tree,
    id: NodeId,
    source: &str,
    intrinsic: Option<(f32, f32)>,
) -> Result<(), Error> {
    set_shared_image(tree, id, Arc::from(source), intrinsic)
}

pub(in crate::tree) fn set_shared_image(
    tree: &mut Tree,
    id: NodeId,
    source: Arc<str>,
    intrinsic: Option<(f32, f32)>,
) -> Result<(), Error> {
    if let Some((width, height)) = intrinsic {
        let _ = finite_positive(width)?;
        let _ = finite_positive(height)?;
    }
    let previous = {
        let mut node = tree.node_mut(id)?;
        let Some(image) = node.image_mut() else {
            return Err(Error::WrongKind);
        };
        let previous = Arc::clone(&image.source);
        image.source = Arc::clone(&source);
        if let Some((width, height)) = intrinsic {
            image.width = width;
            image.height = height;
        }
        previous
    };
    if previous != source {
        tree.note_image(&previous, -1);
        tree.note_image(&source, 1);
    }
    tree.mark_repaint(id);
    tree.touch_measure(id)
}

/// Fit mode and whether a missing decode fails the frame. The source string stays `asset:name`.
pub(in crate::tree) fn set_image_mode(
    tree: &mut Tree,
    id: NodeId,
    mode: crate::scene::ContentMode,
    required: bool,
) -> Result<(), Error> {
    let mut node = tree.node_mut(id)?;
    let Some(image) = node.image_mut() else {
        return Err(Error::WrongKind);
    };
    image.mode = mode;
    image.required = required;
    let _ = node;
    tree.mark_repaint(id);
    Ok(())
}
