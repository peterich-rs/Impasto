//! Direct paint-property setters on [`Tree`] nodes.

use std::sync::Arc;

use super::record::positive_sigma;
use super::{NodeId, Tree};
use crate::Error;

impl Tree {
    /// Independent scale for a transform node. Non-finite values or values whose
    /// absolute value is below `1e-4` are rejected and leave the node unchanged.
    pub fn set_scale_xy(&mut self, id: NodeId, scale_x: f32, scale_y: f32) -> Result<(), Error> {
        if !scale_x.is_finite()
            || !scale_y.is_finite()
            || scale_x.abs() < 1.0e-4
            || scale_y.abs() < 1.0e-4
        {
            return Err(Error::BadNumber);
        }
        let was_identity = self.node(id)?.transform().is_identity();
        {
            let mut node = self.node_mut(id)?;
            let Some(geom) = node.transform_mut() else {
                return Err(Error::WrongKind);
            };
            geom.scale_x = scale_x;
            geom.scale_y = scale_y;
        }
        let is_identity = self.node(id)?.transform().is_identity();
        if was_identity == is_identity {
            if !self.update_transform_slot(id) {
                self.paint_layer_value();
            }
        } else {
            self.repaint_ancestors(id);
        }
        Ok(())
    }

    /// Center stroke on this node's fill rectangle. Non-positive width clears it.
    pub fn set_stroke(&mut self, id: NodeId, width: f32, color: [u8; 4]) -> Result<(), Error> {
        {
            let mut node = self.node_mut(id)?;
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
        if !self.update_rect_slot(id) {
            self.mark_repaint(id);
        }
        Ok(())
    }

    /// Unit-square gradient. Fewer than two legal stops records as a solid fill.
    pub fn set_gradient(
        &mut self,
        id: NodeId,
        gradient: Option<crate::scene::Gradient>,
    ) -> Result<(), Error> {
        self.node_mut(id)?
            .write_paint(|paint| paint.gradient = gradient);
        self.mark_repaint(id);
        Ok(())
    }

    /// Material shadow. Non-positive elevation records no shadow.
    pub fn set_shadow(
        &mut self,
        id: NodeId,
        shadow: Option<crate::scene::Shadow>,
    ) -> Result<(), Error> {
        self.node_mut(id)?
            .write_paint(|paint| paint.shadow = shadow);
        self.mark_repaint(id);
        Ok(())
    }

    /// Box shadows drawn before the rectangle, in the same picture.
    pub fn set_box_shadows(
        &mut self,
        id: NodeId,
        shadows: impl Into<Arc<[crate::scene::BoxShadow]>>,
    ) -> Result<(), Error> {
        let shadows = shadows.into();
        self.node_mut(id)?
            .write_paint(|paint| paint.box_shadows = shadows);
        self.mark_repaint(id);
        Ok(())
    }

    /// Foreground blur in scene points. Non-positive or non-finite sigma records nothing.
    pub fn set_blur(&mut self, id: NodeId, sigma: f32) -> Result<(), Error> {
        let previous = positive_sigma(self.node(id)?.blur()).is_some();
        self.node_mut(id)?.write_paint(|paint| paint.blur = sigma);
        self.stage_repaint(id, super::RepaintReason::EFFECT_LAYER);
        let next = positive_sigma(self.node(id)?.blur()).is_some();
        if previous == next {
            self.paint_layer_value();
        } else {
            self.repaint_ancestors(id);
        }
        Ok(())
    }

    /// Backdrop blur in scene points. Non-positive or non-finite sigma records nothing.
    pub fn set_backdrop_blur(&mut self, id: NodeId, sigma: f32) -> Result<(), Error> {
        let previous = positive_sigma(self.node(id)?.backdrop()).is_some();
        self.node_mut(id)?
            .write_paint(|paint| paint.backdrop = sigma);
        self.stage_repaint(id, super::RepaintReason::EFFECT_LAYER);
        let next = positive_sigma(self.node(id)?.backdrop()).is_some();
        if previous == next {
            self.paint_layer_value();
        } else {
            self.repaint_ancestors(id);
        }
        Ok(())
    }

    /// Composites the backdrop with a material inside this node's bounds.
    pub fn set_backdrop_material(
        &mut self,
        id: NodeId,
        material: Option<Arc<crate::scene::BackdropMaterial>>,
    ) -> Result<(), Error> {
        if material
            .as_ref()
            .is_some_and(|material| !material.is_valid())
        {
            return Err(Error::BadNumber);
        }
        let old = self.node(id)?.backdrop_material();
        if old == material.as_ref() {
            return Ok(());
        }
        let same_structure = old.is_some() == material.is_some();
        self.node_mut(id)?
            .write_paint(|paint| paint.backdrop_material = material);
        self.stage_repaint(id, super::RepaintReason::EFFECT_LAYER);
        if same_structure {
            self.paint_layer_value();
        } else {
            self.repaint_ancestors(id);
        }
        Ok(())
    }

    /// Filters this node and its descendants after they have been composited.
    pub fn set_color_filter(
        &mut self,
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
        let old = self.node(id)?.color_filter();
        if old == matrix.as_ref() {
            return Ok(());
        }
        let same_structure = old.is_some() == matrix.is_some();
        self.node_mut(id)?
            .write_paint(|paint| paint.color_filter = matrix);
        self.stage_repaint(id, super::RepaintReason::EFFECT_LAYER);
        if same_structure {
            self.paint_layer_value();
        } else {
            self.repaint_ancestors(id);
        }
        Ok(())
    }

    /// Layer blend. [`crate::scene::BlendMode::SrcOver`] records no push and no pop.
    pub fn set_blend(&mut self, id: NodeId, mode: crate::scene::BlendMode) -> Result<(), Error> {
        let previous = self.node(id)?.blend() != crate::scene::BlendMode::SrcOver;
        self.node_mut(id)?.write_paint(|paint| paint.blend = mode);
        self.stage_repaint(id, super::RepaintReason::EFFECT_LAYER);
        let next = self.node(id)?.blend() != crate::scene::BlendMode::SrcOver;
        if previous == next {
            self.paint_layer_value();
        } else {
            self.repaint_ancestors(id);
        }
        Ok(())
    }
}
