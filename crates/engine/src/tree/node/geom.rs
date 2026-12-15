use super::types::ScrollChainMode;
use crate::geometry::NodeId;

#[derive(Clone, Copy, Debug)]
pub(in crate::tree) struct ScrollGeom {
    pub(in crate::tree) page_anchor: Option<u32>,
    pub(in crate::tree) offset_x: f32,
    pub(in crate::tree) offset_y: f32,
    pub(in crate::tree) overscroll_x: f32,
    pub(in crate::tree) overscroll_y: f32,
    pub(in crate::tree) physics: crate::motion::ScrollPhysics,
    pub(in crate::tree) chain: bool,
    pub(in crate::tree) chain_mode: ScrollChainMode,
    pub(in crate::tree) pre_scroll_child: Option<NodeId>,
    pub(in crate::tree) phase: crate::motion::ScrollPhase,
    pub(in crate::tree) axis: crate::motion::ScrollAxis,
    /// Floor added to the content height when computing limits.
    pub(in crate::tree) content_min_x: f32,
    pub(in crate::tree) content_min_y: f32,
    pub(in crate::tree) pull_mode: crate::motion::PullMode,
    pub(in crate::tree) pull_threshold: f32,
    /// Edge-mode accumulator. Overscroll mode uses [`ScrollGeom::pull_armed`].
    pub(in crate::tree) pull: f32,
    pub(in crate::tree) pull_armed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::tree) struct TransformGeom {
    pub(in crate::tree) translate_x: f32,
    pub(in crate::tree) translate_y: f32,
    pub(in crate::tree) rotate_rad: f32,
    pub(in crate::tree) scale_x: f32,
    pub(in crate::tree) scale_y: f32,
    /// Scene pivot. `None` keeps the constructor origin at the canvas origin.
    /// `Some((points_x, points_y, ratio_x, ratio_y))` is the node border box.
    pub(in crate::tree) pivot: Option<(f32, f32, f32, f32)>,
    /// Row-vector 4x4 local transform around the pivot when skew, 3D rotation, or perspective is used.
    pub(in crate::tree) matrix4: Option<[f32; 16]>,
    pub(in crate::tree) backface_hidden: bool,
    pub(in crate::tree) child_perspective: Option<f32>,
}

impl ScrollGeom {
    pub(in crate::tree) fn fresh(axis: crate::motion::ScrollAxis) -> Self {
        Self {
            page_anchor: None,
            offset_x: 0.0,
            offset_y: 0.0,
            overscroll_x: 0.0,
            overscroll_y: 0.0,
            physics: crate::motion::ScrollPhysics::default(),
            chain: true,
            chain_mode: ScrollChainMode::Default,
            pre_scroll_child: None,
            phase: crate::motion::ScrollPhase::Idle,
            axis,
            content_min_x: 0.0,
            content_min_y: 0.0,
            pull_mode: crate::motion::PullMode::Off,
            pull_threshold: 64.0,
            pull: 0.0,
            pull_armed: false,
        }
    }
}

impl TransformGeom {
    pub(in crate::tree) fn centered() -> Self {
        Self {
            pivot: Some((0.0, 0.0, 0.5, 0.5)),
            ..Self::identity()
        }
    }

    pub(in crate::tree) fn identity() -> Self {
        Self {
            translate_x: 0.0,
            translate_y: 0.0,
            rotate_rad: 0.0,
            scale_x: 1.0,
            scale_y: 1.0,
            pivot: None,
            matrix4: None,
            backface_hidden: false,
            child_perspective: None,
        }
    }

    /// Fold `pivot` into the single translate the draw command can carry.
    ///
    /// A missing pivot leaves the constructor matrix alone. Ratios are of this
    /// node's border box, whose top-left is `(x, y)` in the same space as the
    /// commands being transformed.
    pub(in crate::tree) fn placed(&self, x: f32, y: f32, w: f32, h: f32) -> Self {
        let [translate_x, translate_y] = self.compositor_transform(x, y, w, h).placed();
        Self {
            translate_x,
            translate_y,
            pivot: None,
            ..*self
        }
    }

    /// Scene-space row-vector 4x4 matrix if this node requires 3D/skew/perspective rendering.
    pub(in crate::tree) fn placed_matrix4(
        &self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        parent_perspective: Option<(f32, f32, f32)>,
    ) -> Option<[f32; 16]> {
        if self.matrix4.is_none()
            && !self.backface_hidden
            && (parent_perspective.is_none() || self.is_identity())
        {
            return None;
        }
        let (px, py) = self.pivot.map_or((x, y), |(ox, oy, rx, ry)| {
            (x + ox + rx * w, y + oy + ry * h)
        });
        let local = self.matrix4.unwrap_or_else(|| {
            use crate::cast::f32_from_f64;
            let (sin, cos) = f64::from(self.rotate_rad).sin_cos();
            let (sx, sy) = (f64::from(self.scale_x), f64::from(self.scale_y));
            let (tx, ty) = (f64::from(self.translate_x), f64::from(self.translate_y));
            [
                f32_from_f64(sx * cos),
                f32_from_f64(sx * sin),
                0.0,
                0.0,
                f32_from_f64(-sy * sin),
                f32_from_f64(sy * cos),
                0.0,
                0.0,
                0.0,
                0.0,
                1.0,
                0.0,
                f32_from_f64(tx),
                f32_from_f64(ty),
                0.0,
                1.0,
            ]
        });
        let m = mul_row4(
            &mul_row4(&translate4(-px, -py), &local),
            &translate4(px, py),
        );
        let m = if let Some((d, pcx, pcy)) = parent_perspective
            && d.is_finite()
            && d > 0.0
        {
            let p = [
                1.0,
                0.0,
                0.0,
                0.0,
                0.0,
                1.0,
                0.0,
                0.0,
                0.0,
                0.0,
                1.0,
                -1.0 / d,
                0.0,
                0.0,
                0.0,
                1.0,
            ];
            let persp = mul_row4(
                &mul_row4(&translate4(-pcx, -pcy), &p),
                &translate4(pcx, pcy),
            );
            mul_row4(&m, &persp)
        } else {
            m
        };
        Some(m)
    }

    pub(in crate::tree) fn compositor_transform(
        &self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
    ) -> crate::scene::CompositorTransform {
        crate::scene::CompositorTransform {
            translate: [self.translate_x, self.translate_y],
            rotate_rad: self.rotate_rad,
            scale: [self.scale_x, self.scale_y],
            pivot: self
                .pivot
                .map(|(ox, oy, rx, ry)| [x + ox + rx * w, y + oy + ry * h]),
        }
    }

    pub(in crate::tree) fn is_identity(&self) -> bool {
        self.matrix4.is_none()
            && !self.backface_hidden
            && self.translate_x == 0.0
            && self.translate_y == 0.0
            && self.rotate_rad == 0.0
            && self.scale_x == 1.0
            && self.scale_y == 1.0
    }
}

fn translate4(tx: f32, ty: f32) -> [f32; 16] {
    [
        1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, tx, ty, 0.0, 1.0,
    ]
}

fn mul_row4(a: &[f32; 16], b: &[f32; 16]) -> [f32; 16] {
    let mut out = [0.0_f32; 16];
    for r in 0..4 {
        for c in 0..4 {
            out[r * 4 + c] = (0..4).map(|k| a[r * 4 + k] * b[k * 4 + c]).sum();
        }
    }
    out
}
