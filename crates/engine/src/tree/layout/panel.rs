use super::{
    AvailableSpace, Error, FxHashMap, Instant, LayoutFlags, MeasureEnv, NodeId, Rect, Shaper, Size,
    SubtreeSpace, Tree, leaf_output, measure_leaf,
};
use crate::tree::store::NodeStore;
use crate::tree::viewport::ViewportState;

/// The pointer region wins a drag on the claimed axis before scrolling does.
pub(in crate::tree) fn set_drag_claim(
    tree: &mut Tree,
    id: NodeId,
    claim: super::super::DragClaim,
) -> Result<(), Error> {
    set_drag_claim_for(tree, id, claim, crate::input::PointerMask::ALL)
}

/// Limits a drag claim to the given pointer sources.
pub(in crate::tree) fn set_drag_claim_for(
    tree: &mut Tree,
    id: NodeId,
    claim: super::super::DragClaim,
    pointers: crate::input::PointerMask,
) -> Result<(), Error> {
    let mut node = tree.node_mut(id)?;
    let behavior = node.behavior_mut();
    behavior.drag_claim = claim;
    behavior.recognizers.drag_pointers = pointers;
    Ok(())
}

/// Mark `id` as a relayout boundary so its subtree lays out independently.
/// Popovers and dropdowns declare this before [`Tree::measure_panel`] so
/// the measurement does not dirty the rest of the tree.
pub(in crate::tree) fn set_panel(tree: &mut Tree, id: NodeId) -> Result<(), Error> {
    let mut style = tree.node(id)?.style().as_ref().clone();
    // A boundary needs definite inputs on the panel itself; pin its own
    // size so the subtree resolves against a stable box.
    style.overflow = taffy::Point {
        x: taffy::Overflow::Visible,
        y: taffy::Overflow::Visible,
    };
    tree.write_style(id, style)?;
    if let Ok(mut node) = tree.node_mut(id) {
        node.layout_flags_mut()
            .insert(LayoutFlags::RELAYOUT_BOUNDARY);
    }
    Ok(())
}

pub(in crate::tree) fn open_measure(tree: &mut Tree) {
    if tree.layout.measure_open {
        return;
    }
    tree.layout.shaper.begin_frame();
    tree.layout.measure_open = true;
}

pub(in crate::tree) fn finish_measure(tree: &mut Tree) {
    if !tree.layout.measure_open {
        return;
    }
    tree.layout.shaper.end_frame();
    tree.layout.measure_open = false;
}

fn measure_subtree(
    tree: &mut Tree,
    idx: super::super::node::SlotIdx,
    definite: Size<Option<f32>>,
    available: Size<AvailableSpace>,
    measured: &mut Vec<NodeId>,
) -> Result<Size<f32>, Error> {
    let _trace = tracing::trace_span!(target: "impasto::layout", "measure_subtree").entered();
    let saved = tree
        .layout
        .arena
        .begin_panel(&mut tree.store.nodes, idx, definite, available);
    let mut env = MeasureEnv {
        topo: &tree.store.nodes.topo,
        contents: &tree.store.nodes.contents,
        shaper: &mut *tree.layout.shaper,
        text_scale: tree.viewport.text_scale(),
        text_reused: &tree.layout.metrics.text_reused,
        text_shaped: &tree.layout.metrics.text_shaped,
        provisional: FxHashMap::default(),
    };
    tree.layout.arena.compute_layout_with_measure(
        &tree.store.nodes,
        idx,
        available,
        |inputs, context, style, needs_baseline, inline| {
            leaf_output(inputs, style, |known, available| {
                measure_leaf(
                    &mut env,
                    known,
                    available,
                    context,
                    measured,
                    needs_baseline,
                    inline,
                )
            })
        },
    );
    tree.layout
        .arena
        .end_panel(&mut tree.store.nodes, idx, saved);
    Ok(tree.layout.arena.layout(idx)?.size)
}

/// Lay out `id`'s subtree under `space` and return the content size.
///
/// The caller then pins the panel with [`Tree::set_axis_size`] so the
/// recorded frame uses the measured box. `MaxContent` measures naturally,
/// `CappedMax` re-lays out with the cap when the natural size exceeds it,
/// and `Definite` lays out with the given width.
pub(in crate::tree) fn measure_panel(
    tree: &mut Tree,
    id: NodeId,
    space: SubtreeSpace,
) -> Result<(f32, f32), Error> {
    let idx = tree
        .store
        .nodes
        .opt_idx(id)
        .filter(|idx| tree.store.nodes.topo[idx.slot()].is_layout_active())
        .ok_or(Error::NoRoot)?;
    let definite = match space {
        SubtreeSpace::Definite { width, height } => {
            if !width.is_finite() || width < 0.0 {
                return Err(Error::BadNumber);
            }
            if let Some(h) = height
                && (!h.is_finite() || h < 0.0)
            {
                return Err(Error::BadNumber);
            }
            Size {
                width: Some(width),
                height,
            }
        }
        SubtreeSpace::MaxContent => Size::NONE,
        SubtreeSpace::CappedMax(cap) => {
            if !cap.is_finite() || cap < 0.0 {
                return Err(Error::BadNumber);
            }
            Size::NONE
        }
    };
    let started = Instant::now();
    let mut measured = Vec::new();
    open_measure(tree);
    let available =
        definite.map(|size| size.map_or(AvailableSpace::MaxContent, AvailableSpace::Definite));
    let mut size = measure_subtree(tree, idx, definite, available, &mut measured)?;
    if let SubtreeSpace::CappedMax(cap) = space
        && size.width > cap
    {
        size = measure_subtree(
            tree,
            idx,
            Size::NONE,
            Size {
                width: AvailableSpace::Definite(cap),
                height: AvailableSpace::MaxContent,
            },
            &mut measured,
        )?;
    }
    for id in measured {
        tree.note_text(id);
    }
    if let Ok(mut node) = tree.node_mut(id) {
        node.layout_flags_mut().insert(LayoutFlags::BOUNDARY_DIRTY);
    }
    tree.place_boundary(id)?;
    tree.canvas_geometry_changed();
    tree.layout
        .metrics
        .add_layout_work_ms(started.elapsed().as_secs_f64() * 1000.0);
    Ok((size.width, size.height))
}

pub(in crate::tree) fn rect(tree: &Tree, id: NodeId) -> Result<Rect, Error> {
    let (x, y) = layout_point(&tree.store, &tree.viewport, id)?;
    let node = tree.node(id)?;
    Ok(Rect {
        x,
        y,
        w: node.w(),
        h: node.h(),
    })
}

/// Measures `panel` and writes only its transform so it sits outside `anchor`.
///
/// The anchor is read with [`Tree::scene_rect`]. Width is capped to the window
/// minus the always-on safe area. A panel that does not fit below flips above.
pub(in crate::tree) fn place_panel(
    tree: &mut Tree,
    panel: NodeId,
    anchor: NodeId,
    align: super::super::PanelAlign,
) -> Result<(), Error> {
    let safe = tree.viewport.safe_area();
    let (safe_l, safe_t, safe_r, safe_b) = (safe.left, safe.top, safe.right, safe.bottom);
    let (win_w, win_h) = tree.viewport.panel_window_size();
    let cap = (win_w - safe_l - safe_r).max(1.0);
    let (_, ph) = measure_panel(tree, panel, SubtreeSpace::CappedMax(cap))?;
    let pw = tree.node(panel)?.w();
    let anchor_box = tree.scene_rect(anchor)?;
    let (mut x, mut y) = match align {
        super::super::PanelAlign::BelowStart => (anchor_box.x, anchor_box.y + anchor_box.h),
        super::super::PanelAlign::BelowEnd => (
            anchor_box.x + anchor_box.w - pw,
            anchor_box.y + anchor_box.h,
        ),
        super::super::PanelAlign::BelowCenter => (
            anchor_box.x + (anchor_box.w - pw) * 0.5,
            anchor_box.y + anchor_box.h,
        ),
        super::super::PanelAlign::AboveStart => (anchor_box.x, anchor_box.y - ph),
    };
    let right = win_w - safe_r;
    let bottom = win_h - safe_b;
    if y + ph > bottom && anchor_box.y - ph >= safe_t {
        y = anchor_box.y - ph;
    }
    let max_x = (right - pw).max(safe_l);
    let max_y = (bottom - ph).max(safe_t);
    x = x.clamp(safe_l, max_x);
    y = y.clamp(safe_t, max_y);
    tree.set_transform(panel, x, y, 0.0, 1.0)
}

/// Scene position of the border box. Scroll and transform stay out of this sum.
pub(in crate::tree) fn layout_point(
    store: &NodeStore,
    viewport: &ViewportState,
    id: NodeId,
) -> Result<(f32, f32), Error> {
    let mut x = 0.0;
    let mut y = 0.0;
    let mut current = Some(id);
    while let Some(cid) = current {
        let node = store.nodes.node(cid)?;
        x += node.x();
        y += node.y();
        current = node.parent();
    }
    let origin = viewport.origin();
    Ok((x + origin.0, y + origin.1))
}
