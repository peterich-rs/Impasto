//! Bounded GPU timing telemetry types reported to the host diagnostics hub.

use std::sync::Arc;

use engine::scene::ShaderProgramId;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuPassKind {
    Main,
    OffscreenEffect,
    BackdropBlur,
    CanvasMsaa,
    EarlyZ,
    ClipMask,
    ComputeBlur,
    Mipmap,
    Copy,
    ShaderEffect,
    GpuView,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GpuTimingStatus {
    #[default]
    Disabled,
    Unsupported,
    DroppedSlotFull,
    DroppedPassLimit,
    Pending,
    StaleDevice,
    ReadbackFailed,
    Ready,
}

impl GpuTimingStatus {
    pub fn name(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::Unsupported => "unsupported",
            Self::DroppedSlotFull => "droppedSlotFull",
            Self::DroppedPassLimit => "droppedPassLimit",
            Self::Pending => "pending",
            Self::StaleDevice => "staleDevice",
            Self::ReadbackFailed => "readbackFailed",
            Self::Ready => "ready",
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct GpuSample {
    pub frame_id: u64,
    pub device_generation: u64,
    pub status: GpuTimingStatus,
}

/// Application source of an independently timed pass.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GpuPassSource {
    ShaderEffect(ShaderProgramId),
    GpuView(Arc<str>),
}

#[derive(Clone, Debug)]
pub struct GpuPassTiming {
    pub kind: GpuPassKind,
    pub source: Option<GpuPassSource>,
    pub slice_index: Option<usize>,
    pub draws: u32,
    pub start_us: f64,
    pub duration_us: f64,
}

impl GpuPassTiming {
    /// The registered program associated with an application shader pass.
    pub fn shader_id(&self) -> Option<ShaderProgramId> {
        match self.source.as_ref()? {
            GpuPassSource::ShaderEffect(id) => Some(*id),
            _ => None,
        }
    }

    /// The producer name associated with a native GPU view pass.
    pub fn view_id(&self) -> Option<&str> {
        match self.source.as_ref()? {
            GpuPassSource::GpuView(source) => {
                source.strip_prefix(engine::scene::image::GPU_VIEW_TEXTURE_PREFIX)
            }
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct GpuFrameTiming {
    /// Timestamp clock origin for this sample. Only comparable within a device generation.
    pub clock_start_us: f64,
    pub frame_span_us: f64,
    pub passes_sum_us: f64,
    pub passes: Vec<GpuPassTiming>,
}

#[derive(Debug)]
pub struct GpuTimingUpdate {
    pub sample: GpuSample,
    pub timing: Option<GpuFrameTiming>,
}
