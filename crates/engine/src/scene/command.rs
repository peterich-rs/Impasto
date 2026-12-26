use std::sync::Arc;

use super::{
    BackdropMaterial, BlendMode, BoxShadow, CanvasPath, ColorMatrix, ContentMode, CornerShape,
    DropShadow, EdgeBorders, Gradient, ShaderProgramId, Shadow, ShapedParagraph, SpanPaint,
    StrokeLineStyle, TextShadow,
};

/// One paint operation. Coordinates are absolute scene points.
#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    Fill {
        color: [u8; 4],
    },
    Rect {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        /// Scene points. Zero is a sharp rectangle.
        corner_radius: f32,
        color: [u8; 4],
        /// Scene points. Zero, negative, or non-finite means no stroke.
        stroke_width: f32,
        stroke_color: [u8; 4],
        stroke_style: StrokeLineStyle,
        gradient: Option<Gradient>,
        shadow: Option<Shadow>,
        /// Drawn before the rectangle, in array order. Empty means no box shadow.
        box_shadows: Arc<[BoxShadow]>,
    },
    ShapedRect {
        bounds: [f32; 4],
        corners: CornerShape,
        paint: RectPaint,
    },
    BorderRect {
        bounds: [f32; 4],
        radius: f32,
        corners: Option<CornerShape>,
        borders: EdgeBorders,
    },
    Text {
        x: f32,
        y: f32,
        /// Frozen glyphs from the final layout. `None` draws nothing.
        shaped: Option<Arc<ShapedParagraph>>,
        color: [u8; 4],
        /// Foreground of each logical span. Empty means one run with `color`.
        span_paints: Arc<[SpanPaint]>,
        shadow: Option<TextShadow>,
    },
    Image {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        source: Arc<str>,
        mode: ContentMode,
        /// Natural logical size if the asset or the caller provided it.
        natural_size: Option<[f32; 2]>,
        /// Replace the source RGB while preserving its alpha as a coverage mask.
        tint: Option<[u8; 4]>,
        /// Missing required images fail the frame. Optional images are skipped.
        required: bool,
    },
    /// Later commands are clipped to this rounded rectangle until the matching [`Command::Pop`].
    PushClip {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        corner_radius: f32,
    },
    PushCornerClip {
        bounds: [f32; 4],
        corners: CornerShape,
    },
    PushClipPath {
        bounds: [f32; 4],
        corners: CornerShape,
    },
    PushPathClip {
        origin: [f32; 2],
        path: CanvasPath,
    },
    /// Later commands are composited offscreen and drawn back at `alpha` until [`Command::Pop`].
    ///
    /// The box is the layer bounds. `alpha` is 0–255, the same range as a color channel.
    PushOpacity {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        alpha: u8,
    },
    /// Later commands are scaled, rotated clockwise, then translated until [`Command::Pop`].
    ///
    /// `rotate_rad` is clockwise radians. The player still calls Translate, Rotate
    /// (degrees), Scale in that order.
    PushTransform {
        translate_x: f32,
        translate_y: f32,
        rotate_rad: f32,
        scale_x: f32,
        scale_y: f32,
    },
    PushTransformMatrix {
        matrix: [f32; 16],
        backface_hidden: bool,
    },
    /// Blur the layer contents. `sigma` is scene points. Non-positive or non-finite
    /// values are ignored: no push and no matching pop.
    PushBlur {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        sigma: f32,
    },
    /// Filters the composited subtree until the next pop.
    ///
    /// `bounds` is `Some([x, y, w, h])` when the color matrix does not tint transparent
    /// pixels (`matrix[3][4].abs() <= 1e-6`), allowing a bounded `saveLayer`.
    PushColorFilter {
        bounds: Option<[f32; 4]>,
        matrix: Arc<ColorMatrix>,
    },
    /// Applies filter drop shadows to the composited subtree until the next pop.
    PushDropShadow {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        shadows: Arc<[DropShadow]>,
    },
    /// Blur the backdrop behind this layer. `sigma` is scene points.
    PushBackdropBlur {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        sigma: f32,
    },
    PushBackdropMaterial {
        bounds: [f32; 4],
        corners: Option<CornerShape>,
        material: Arc<BackdropMaterial>,
    },
    /// Composite this layer with a CSS blend mode. [`BlendMode::SrcOver`] is a no-op.
    PushBlend {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        mode: BlendMode,
    },
    PushMask {
        bounds: [f32; 4],
        gradients: Arc<[Gradient]>,
    },
    /// Closes the most recent push. Invalid blur and SrcOver blend do not push,
    /// so they also do not consume a pop at record time.
    Pop,
    /// A canvas content box. `x` and `y` are the picture origin of that box.
    /// Verbs inside `list` stay in canvas-local coordinates.
    Canvas {
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        list: crate::scene::CanvasList,
    },
    /// Runs a registered fragment effect inside an absolute scene rectangle.
    ShaderEffect {
        bounds: [f32; 4],
        shader: ShaderProgramId,
        uniforms: Arc<[u8]>,
        textures: Arc<[Arc<str>]>,
    },
}

/// Rectangle paint independent of its bounds and corner geometry.
#[derive(Clone, Debug, PartialEq)]
pub struct RectPaint {
    pub color: [u8; 4],
    pub stroke_width: f32,
    pub stroke_color: [u8; 4],
    pub stroke_style: StrokeLineStyle,
    pub gradient: Option<Gradient>,
    pub shadow: Option<Shadow>,
    pub box_shadows: Arc<[BoxShadow]>,
}

impl Default for RectPaint {
    fn default() -> Self {
        Self {
            color: [0; 4],
            stroke_width: 0.0,
            stroke_color: [0; 4],
            stroke_style: StrokeLineStyle::Solid,
            gradient: None,
            shadow: None,
            box_shadows: Arc::from([]),
        }
    }
}

impl RectPaint {
    pub fn command(self, bounds: [f32; 4], radius: f32, corners: Option<CornerShape>) -> Command {
        if let Some(corners) = corners {
            Command::ShapedRect {
                bounds,
                corners,
                paint: self,
            }
        } else {
            let [x, y, w, h] = bounds;
            Command::Rect {
                x,
                y,
                w,
                h,
                corner_radius: radius,
                color: self.color,
                stroke_width: self.stroke_width,
                stroke_color: self.stroke_color,
                stroke_style: self.stroke_style,
                gradient: self.gradient,
                shadow: self.shadow,
                box_shadows: self.box_shadows,
            }
        }
    }
}

impl Command {
    /// Single source of truth for the command-stream stack invariant:
    /// returns `true` iff executing this command pushes a scope that consumes a matching [`Command::Pop`].
    #[must_use]
    pub fn pushes_scope(&self) -> bool {
        match self {
            Self::PushBlur { sigma, .. } => sigma.is_finite() && *sigma > 0.0,
            Self::PushBlend { mode, .. } => *mode != BlendMode::SrcOver,
            Self::PushClip { .. }
            | Self::PushCornerClip { .. }
            | Self::PushClipPath { .. }
            | Self::PushPathClip { .. }
            | Self::PushOpacity { .. }
            | Self::PushTransform { .. }
            | Self::PushTransformMatrix { .. }
            | Self::PushMask { .. }
            | Self::PushColorFilter { .. }
            | Self::PushDropShadow { .. }
            | Self::PushBackdropBlur { .. }
            | Self::PushBackdropMaterial { .. } => true,
            _ => false,
        }
    }

    pub fn clip(bounds: [f32; 4], radius: f32, corners: Option<CornerShape>) -> Self {
        if let Some(corners) = corners {
            Self::PushCornerClip { bounds, corners }
        } else {
            let [x, y, w, h] = bounds;
            Self::PushClip {
                x,
                y,
                w,
                h,
                corner_radius: radius,
            }
        }
    }
}

/// Flattened commands for tests and diagnostics.
#[derive(Clone, Debug, PartialEq)]
pub struct DrawList {
    pub commands: Vec<Command>,
}

#[cfg(test)]
mod tests {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    use super::{Command, DrawList};
    use crate::scene::{ColorStop, Gradient, SpanPaint, TextSpan};

    #[test]
    fn an_unbalanced_pop_is_stored_as_data() {
        let list = DrawList {
            commands: vec![Command::Pop],
        };
        assert_eq!(list.commands, vec![Command::Pop]);
    }

    fn bits(paint: &SpanPaint) -> u64 {
        let mut hasher = DefaultHasher::new();
        paint.hash(&mut hasher);
        hasher.finish()
    }

    #[test]
    fn a_gradient_span_hashes_negative_zero_with_zero() {
        let stops = vec![
            ColorStop::srgb(0.0, [0, 0, 0, 255]),
            ColorStop::srgb(1.0, [255, 0, 0, 255]),
        ];
        let left = TextSpan {
            utf8: "A".into(),
            color: [1, 2, 3, 4],
            gradient: Some(Gradient::Linear {
                start: [-0.0, 0.0],
                end: [1.0, 0.0],
                stops: stops.clone(),
            }),
            weight: 400,
            underline: false,
            line_through: false,
            family: None,
        };
        let right = TextSpan {
            gradient: Some(Gradient::Linear {
                start: [0.0, 0.0],
                end: [1.0, -0.0],
                stops,
            }),
            ..left.clone()
        };
        assert_eq!(left.paint(), right.paint());
        assert_eq!(bits(&left.paint()), bits(&right.paint()));
        let solid = TextSpan {
            gradient: None,
            ..left
        };
        assert_ne!(solid.paint(), right.paint());
    }
}
