//! 显示命令与合成层树。

mod canvas;
mod command;
mod compositor_program;
mod compositor_track;
mod scroll;
#[cfg(feature = "test-support")]
#[doc(hidden)]
pub use scroll::linear_color_bytes;
#[cfg(not(feature = "test-support"))]
pub(crate) use scroll::linear_color_bytes;
pub(crate) use scroll::srgb_bytes_to_linear;
pub use scroll::{
    Extrapolate, PiecewiseColorMap, PiecewiseMap, ScrollBinding, ScrollCurve, ScrollSource,
    ScrollTargetProp, ScrollThreshold, ScrollValue, ScrollValueSource,
};
mod corners;
pub mod image;
mod layer;
mod paint;
mod platform_view;
pub mod shader;
pub mod text;
mod window_region;

pub use crate::motion::{AnimChannel, TransformField, opacity_to_alpha_u8};
pub use canvas::{
    CanvasBody, CanvasBrush, CanvasComposite, CanvasImageOp, CanvasImageRef, CanvasIsolation,
    CanvasList, CanvasOp, CanvasPaint, CanvasPath, CanvasTextOp, DashPattern, FillRule, LineCap,
    LineJoin, OffscreenCanvasSpec, PathVerb, PatternRepeat, TextStrokeStyle,
};
pub use command::{Command, CommandAction, CommandScope, DrawList, RectPaint};
pub use compositor_program::{
    CompositorProgram, CompositorProgramRunner, CompositorProgramSample, CompositorScrollProgram,
    CompositorScrollProgramRunner, CompositorScrollProgramSample, ProgramBinding,
    ScrollProgramInput, apply_compositor_programs, apply_compositor_scroll_programs,
    apply_program_bindings_into, flush_program_transforms_into,
};
pub(crate) use compositor_track::list_scroll_prediction;
pub use compositor_track::{
    CompositorBlockReason, CompositorEligibility, CompositorProp, CompositorSample,
    CompositorSnapshot, CompositorTrack, CompositorTrackId, CompositorTransform,
    TransformAccumulator, apply_compositor_samples, compositor_layer_samples,
    compositor_layer_samples_into,
};
pub use corners::CornerShape;
pub use image::ContentMode;
pub use layer::{
    HiddenImageDemand, Layer, LayerId, LayerKind, LayerTree, LayerTreeError, PaintBounds, Picture,
    PictureCacheMeta, PictureFlags, PictureId, PictureUpdate, RetainedRect, SELF_PICTURE,
    SceneChanges, SceneDelta,
};
pub use paint::{
    BackdropMaterial, BlendMode, BoxShadow, ColorMatrix, ColorSpace, ColorStop, DropShadow,
    EdgeBorders, Gradient, Shadow, StrokeLineStyle,
};
pub use platform_view::{PlatformViewClip, PlatformViewGeometry, PlatformViewPlacement};
pub use shader::{
    BACKDROP_TEXTURE, MAX_SHADER_SOURCE_BYTES, MAX_SHADER_TEXTURES, MAX_SHADER_UNIFORM_BYTES,
    ShaderClock, ShaderEffect, ShaderError, ShaderProgram, ShaderProgramId,
};
pub use text::{
    DecorationLine, FontFaceId, FontSlant, PositionedGlyph, ShapedParagraph, ShapedRun, SpanPaint,
    TextAlign, TextDecorationStyle, TextOverflow, TextShadow, TextSpan, TextStyle, TextTransform,
};
pub use window_region::{DragRegionKind, WindowDragRegion};
