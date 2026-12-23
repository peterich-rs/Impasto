//! Direct paint-property setters on [`Tree`] nodes.

use std::sync::Arc;

use super::record::{positive_sigma, update_retained_rect, update_transform_slot};
use super::{NodeId, Tree};
use crate::Error;

/// Independent scale for a transform node. Non-finite values or values whose
/// absolute value is below `1e-4` are rejected and leave the node unchanged.
pub(in crate::tree) fn set_scale_xy(
    tree: &mut Tree,
    id: NodeId,
    scale_x: f32,
    scale_y: f32,
) -> Result<(), Error> {
    if !scale_x.is_finite()
        || !scale_y.is_finite()
        || scale_x.abs() < 1.0e-4
        || scale_y.abs() < 1.0e-4
    {
        return Err(Error::BadNumber);
    }
    let was_identity = tree.node(id)?.transform().is_identity();
    {
        let mut node = tree.node_mut(id)?;
        let Some(geom) = node.transform_mut() else {
            return Err(Error::WrongKind);
        };
        geom.scale_x = scale_x;
        geom.scale_y = scale_y;
    }
    let is_identity = tree.node(id)?.transform().is_identity();
    if was_identity == is_identity {
        if !update_transform_slot(tree, id) {
            tree.paint_layer_value();
        }
    } else {
        tree.repaint_ancestors(id);
    }
    Ok(())
}

/// Center stroke on this node's fill rectangle. Non-positive width clears it.
pub(in crate::tree) fn set_stroke(
    tree: &mut Tree,
    id: NodeId,
    width: f32,
    color: [u8; 4],
) -> Result<(), Error> {
    {
        let mut node = tree.node_mut(id)?;
        node.write_paint(|paint| {
            paint.borders = crate::scene::EdgeBorders {
                widths: [if width.is_finite() && width > 0.0 {
                    width
                } else {
                    0.0
                }; 4],
                colors: [color; 4],
                style: crate::scene::StrokeLineStyle::Solid,
            };
        });
    }
    if !update_retained_rect(tree, id) {
        tree.mark_repaint(id);
    }
    Ok(())
}

/// Unit-square gradient. Fewer than two legal stops records as a solid fill.
pub(in crate::tree) fn set_gradient(
    tree: &mut Tree,
    id: NodeId,
    gradient: Option<crate::scene::Gradient>,
) -> Result<(), Error> {
    tree.node_mut(id)?
        .write_paint(|paint| paint.gradient = gradient);
    tree.mark_repaint(id);
    Ok(())
}

/// Material shadow. Non-positive elevation records no shadow.
pub(in crate::tree) fn set_shadow(
    tree: &mut Tree,
    id: NodeId,
    shadow: Option<crate::scene::Shadow>,
) -> Result<(), Error> {
    tree.node_mut(id)?
        .write_paint(|paint| paint.shadow = shadow);
    tree.mark_repaint(id);
    Ok(())
}

/// Box shadows drawn before the rectangle, in the same picture.
pub(in crate::tree) fn set_box_shadows(
    tree: &mut Tree,
    id: NodeId,
    shadows: Arc<[crate::scene::BoxShadow]>,
) -> Result<(), Error> {
    tree.node_mut(id)?
        .write_paint(|paint| paint.box_shadows = shadows);
    tree.mark_repaint(id);
    Ok(())
}

/// Foreground blur in scene points. Non-positive or non-finite sigma records nothing.
pub(in crate::tree) fn set_blur(tree: &mut Tree, id: NodeId, sigma: f32) -> Result<(), Error> {
    let previous = positive_sigma(tree.node(id)?.blur()).is_some();
    tree.node_mut(id)?.write_paint(|paint| paint.blur = sigma);
    super::repaint::stage_repaint(tree, id, super::RepaintReason::EFFECT_LAYER);
    let next = positive_sigma(tree.node(id)?.blur()).is_some();
    if previous == next {
        tree.paint_layer_value();
    } else {
        tree.repaint_ancestors(id);
    }
    Ok(())
}

/// Backdrop blur in scene points. Non-positive or non-finite sigma records nothing.
pub(in crate::tree) fn set_backdrop_blur(
    tree: &mut Tree,
    id: NodeId,
    sigma: f32,
) -> Result<(), Error> {
    let previous = positive_sigma(tree.node(id)?.backdrop()).is_some();
    tree.node_mut(id)?
        .write_paint(|paint| paint.backdrop = sigma);
    super::repaint::stage_repaint(tree, id, super::RepaintReason::EFFECT_LAYER);
    let next = positive_sigma(tree.node(id)?.backdrop()).is_some();
    if previous == next {
        tree.paint_layer_value();
    } else {
        tree.repaint_ancestors(id);
    }
    Ok(())
}

/// Composites the backdrop with a material inside this node's bounds.
pub(in crate::tree) fn set_backdrop_material(
    tree: &mut Tree,
    id: NodeId,
    material: Option<Arc<crate::scene::BackdropMaterial>>,
) -> Result<(), Error> {
    if material
        .as_ref()
        .is_some_and(|material| !material.is_valid())
    {
        return Err(Error::BadNumber);
    }
    let old = tree.node(id)?.backdrop_material();
    if old == material.as_ref() {
        return Ok(());
    }
    let same_structure = old.is_some() == material.is_some();
    tree.node_mut(id)?
        .write_paint(|paint| paint.backdrop_material = material);
    super::repaint::stage_repaint(tree, id, super::RepaintReason::EFFECT_LAYER);
    if same_structure {
        tree.paint_layer_value();
    } else {
        tree.repaint_ancestors(id);
    }
    Ok(())
}

/// Filters this node and its descendants after they have been composited.
pub(in crate::tree) fn set_color_filter(
    tree: &mut Tree,
    id: NodeId,
    matrix: Option<Arc<crate::scene::ColorMatrix>>,
) -> Result<(), Error> {
    if matrix.as_ref().is_some_and(|matrix| {
        matrix
            .iter()
            .flatten()
            .any(|coefficient| !coefficient.is_finite())
    }) {
        return Err(Error::BadNumber);
    }
    let old = tree.node(id)?.color_filter();
    if old == matrix.as_ref() {
        return Ok(());
    }
    let same_structure = old.is_some() == matrix.is_some();
    tree.node_mut(id)?
        .write_paint(|paint| paint.color_filter = matrix);
    super::repaint::stage_repaint(tree, id, super::RepaintReason::EFFECT_LAYER);
    if same_structure {
        tree.paint_layer_value();
    } else {
        tree.repaint_ancestors(id);
    }
    Ok(())
}

/// Layer blend. [`crate::scene::BlendMode::SrcOver`] records no push and no pop.
pub(in crate::tree) fn set_blend(
    tree: &mut Tree,
    id: NodeId,
    mode: crate::scene::BlendMode,
) -> Result<(), Error> {
    let previous = tree.node(id)?.blend() != crate::scene::BlendMode::SrcOver;
    tree.node_mut(id)?.write_paint(|paint| paint.blend = mode);
    super::repaint::stage_repaint(tree, id, super::RepaintReason::EFFECT_LAYER);
    let next = tree.node(id)?.blend() != crate::scene::BlendMode::SrcOver;
    if previous == next {
        tree.paint_layer_value();
    } else {
        tree.repaint_ancestors(id);
    }
    Ok(())
}
