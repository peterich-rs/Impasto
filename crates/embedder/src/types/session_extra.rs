//! Shared session primitives, telemetry enums, and debug overlay DTOs.

use std::sync::{Arc, RwLock};

/// Maximum packaged font file size accepted by the engine and dev channel.
pub const MAX_APP_FONT_BYTES: usize = 4 * 1024 * 1024;

/// Shared synchronized slot used for launch URLs and restoration stores.
pub type Shared<T> = Arc<RwLock<T>>;

pub fn shared<T>(value: T) -> Shared<T> {
    Arc::new(RwLock::new(value))
}

pub fn shared_read<T: Clone>(slot: &Shared<T>) -> T {
    slot.read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

pub fn shared_write<T>(slot: &Shared<T>, value: T) {
    *slot
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = value;
}

/// Composition capabilities reported by the embedder for a platform view kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlatformViewCapabilities {
    pub rect_overlay: bool,
    pub scene_composited: bool,
    pub accessible: bool,
    pub interactive: bool,
}

impl Default for PlatformViewCapabilities {
    fn default() -> Self {
        Self {
            rect_overlay: true,
            scene_composited: false,
            accessible: true,
            interactive: true,
        }
    }
}

/// Closure returning embedder composition capabilities for a platform view kind.
pub type PlatformViewCapabilitiesFn = Arc<dyn Fn(&str) -> PlatformViewCapabilities + Send + Sync>;

/// Developer-selected or default frame rate preference for UI and compositor vsync scheduling.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum FrameRatePolicy {
    #[default]
    High = 0,
    Adaptive = 1,
    Hz60 = 2,
    Hz30 = 3,
    Hz24 = 4,
    Display = 5,
}

impl FrameRatePolicy {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "high" => Some(Self::High),
            "adaptive" => Some(Self::Adaptive),
            "60" => Some(Self::Hz60),
            "30" => Some(Self::Hz30),
            "24" => Some(Self::Hz24),
            _ => None,
        }
    }

    pub const fn priority(self) -> u8 {
        match self {
            Self::Hz24 => 0,
            Self::Hz30 => 1,
            Self::Hz60 => 2,
            Self::Adaptive => 3,
            Self::Display => 4,
            Self::High => 5,
        }
    }

    pub const fn to_u8(self) -> u8 {
        self as u8
    }

    pub const fn from_u8(raw: u8) -> Self {
        match raw {
            1 => Self::Adaptive,
            2 => Self::Hz60,
            3 => Self::Hz30,
            4 => Self::Hz24,
            5 => Self::Display,
            _ => Self::High,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageErrorCode {
    Missing,
    Network,
    Decode,
    TooLarge,
    Unsupported,
    Unauthorized,
    Cancelled,
    Provider,
}

impl ImageErrorCode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::Network => "network",
            Self::Decode => "decode",
            Self::TooLarge => "too-large",
            Self::Unsupported => "unsupported",
            Self::Unauthorized => "unauthorized",
            Self::Cancelled => "cancelled",
            Self::Provider => "provider",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageCacheScope {
    Memory,
    Disk,
    All,
}

/// Origin of an error displayed in a debug application.
#[cfg(debug_assertions)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DevErrorCategory {
    Build,
    Linker,
    Native,
    HmrRejected,
    Runtime,
}

/// Error details owned by the UI session and recorded in the existing overlay picture.
#[cfg(debug_assertions)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DevErrorOverlay {
    pub category: DevErrorCategory,
    pub title: String,
    pub message: String,
    pub location: Option<String>,
    pub stack: Vec<String>,
    pub snippet: Option<String>,
    pub collapsed: bool,
}

/// Telemetry sampling detail level.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum TelemetryProfile {
    #[default]
    Off,
    Counters,
    GpuAndTimeline,
    DeepInspect,
}

impl TelemetryProfile {
    pub fn resolve(
        explicit: Option<Self>,
        explicit_present: bool,
        devtools: bool,
        remote_enabled: bool,
    ) -> Self {
        let base = match explicit {
            Some(profile) => profile,
            None if devtools && cfg!(debug_assertions) => Self::Counters,
            None => Self::Off,
        };
        if remote_enabled && !explicit_present {
            base.max(Self::Counters)
        } else {
            base
        }
    }

    pub fn from_u8(raw: u8) -> Self {
        match raw {
            1 => Self::Counters,
            2 => Self::GpuAndTimeline,
            3 => Self::DeepInspect,
            _ => Self::Off,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Counters => "counters",
            Self::GpuAndTimeline => "gpu_timeline",
            Self::DeepInspect => "deep_inspect",
        }
    }
}

/// Timeline trace capture granularity.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum TraceDetail {
    #[default]
    Stages = 1,
    Detailed = 2,
}
