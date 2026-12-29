//! Raster status, pixel dimensions, backend selection, and raw OS surface handles.

#[cfg(any(target_vendor = "apple", target_os = "android", target_env = "ohos"))]
use std::{ffi::c_void, ptr::NonNull};

use thiserror::Error;

/// Drawable size in physical pixels. A zero axis means the size is unknown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PixelSize {
    pub width: u32,
    pub height: u32,
}

impl PixelSize {
    pub fn new(width: u32, height: u32) -> Self {
        Self { width, height }
    }

    pub fn is_usable(&self) -> bool {
        self.width > 0 && self.height > 0
    }
}

/// Failure states of the GPU raster queue.
#[derive(Debug, Error, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    #[error("scene is not drawable")]
    BadScene,
    #[error("frame is not ready")]
    NotReady,
    #[error("present failed")]
    PresentFailed,
    #[error("the window surface was lost")]
    SurfaceLost,
    #[error("the graphics device was lost")]
    DeviceLost,
    /// The drawable was not acquired. Skip this present. The surface stays.
    #[error("acquire missed")]
    AcquireMiss,
    #[error("graphics memory exhausted")]
    OutOfMemory,
    /// Surface is occluded.
    #[error("surface is occluded")]
    Occluded,
    /// Frame glyph resources exceeded the synchronous budget and are preparing asynchronously.
    #[error("frame resources are preparing")]
    ResourcesPending,
    /// No adapter or device could be created for the requested backend.
    #[error("no graphics device: {0:?}")]
    NoDevice(RasterBackend),
}

impl Status {
    /// Errors that keep the surface and retry on a later frame.
    pub const fn is_retry(self) -> bool {
        matches!(
            self,
            Self::PresentFailed
                | Self::SurfaceLost
                | Self::NotReady
                | Self::AcquireMiss
                | Self::OutOfMemory
        )
    }
}

/// Graphics API behind one rasterizer instance.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RasterBackend {
    Metal,
    Vulkan,
    Gles,
    Dx12,
}

impl RasterBackend {
    /// Backends a platform tries when the caller did not force one, in order.
    pub fn candidates() -> &'static [Self] {
        #[cfg(any(target_os = "android", target_env = "ohos"))]
        {
            &[Self::Vulkan, Self::Gles]
        }
        #[cfg(all(
            target_vendor = "apple",
            not(any(target_os = "android", target_env = "ohos"))
        ))]
        {
            &[Self::Metal]
        }
        #[cfg(all(target_os = "windows", not(target_vendor = "apple")))]
        {
            &[Self::Dx12, Self::Vulkan]
        }
        #[cfg(not(any(
            target_os = "android",
            target_env = "ohos",
            target_vendor = "apple",
            target_os = "windows"
        )))]
        {
            &[Self::Gles, Self::Vulkan]
        }
    }
}

/// Skia GPU rendering architecture selection policy.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SkiaArchitecture {
    /// Prefer Skia Graphite on capable devices and fall back to Ganesh on older hardware.
    #[default]
    Auto,
    /// Require Skia Graphite (next-generation GPU architecture).
    Graphite,
    /// Use Skia Ganesh (legacy GPU architecture for maximum compatibility).
    Ganesh,
}

impl SkiaArchitecture {
    /// Parses a case-insensitive architecture name (`"auto"`, `"graphite"`, `"ganesh"`).
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "graphite" => Some(Self::Graphite),
            "ganesh" => Some(Self::Ganesh),
            _ => None,
        }
    }

    /// Stable lowercase identifier for logging and diagnostics.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Graphite => "graphite",
            Self::Ganesh => "ganesh",
        }
    }
}

/// Concrete Skia GPU architecture active on an initialized graphics device.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ActiveSkiaArchitecture {
    /// Skia Graphite (next-generation GPU backend).
    Graphite,
    /// Skia Ganesh (legacy GPU backend).
    Ganesh,
}

impl ActiveSkiaArchitecture {
    /// Stable lowercase identifier for logging and diagnostics.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Graphite => "graphite",
            Self::Ganesh => "ganesh",
        }
    }
}

/// Error handling for hot frame encoding and presentation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ValidationMode {
    #[default]
    Auto,
    Strict,
    AsyncOnly,
}

/// Current storage tier of a surface's retained eviction/detach snapshot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SnapshotTierKind {
    #[default]
    None,
    /// Tier 1: GPU-backed (or full-resolution offscreen) `SkImage`.
    GpuImage,
    /// Tier 2: Downscaled 0.5x CPU RGBA bitmap (GPU memory released).
    Bitmap05x,
    /// Tier 3: Theme backdrop fill color only (Critical pressure fallback).
    BackdropOnly,
}

/// Options for creating a rasterizer instance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RasterOptions {
    /// `None` tries the platform's default backends in order.
    pub backend: Option<RasterBackend>,
    /// Skia GPU architecture selection policy (`Auto` prefers Graphite when supported).
    pub architecture: SkiaArchitecture,
    /// Prefer a software or integrated context. Headless tests use this to
    /// avoid depending on a discrete GPU.
    pub force_fallback_adapter: bool,
    /// Request pass timestamp support when creating the device.
    pub enable_gpu_timing: bool,
    pub validation: ValidationMode,
    /// Dynamically bypass the retained offscreen backing during sustained full-screen
    /// updates (scrolling/animations) and recover cleanly on localized damage.
    pub adaptive_direct_present: bool,
    /// Attach `VK_KHR_incremental_present` damage regions to `vkQueuePresentKHR` when
    /// supported by the Vulkan driver and a partial swapchain blit region is proven exact.
    pub incremental_present: bool,
}

impl Default for RasterOptions {
    fn default() -> Self {
        Self {
            backend: None,
            architecture: SkiaArchitecture::Auto,
            force_fallback_adapter: false,
            enable_gpu_timing: false,
            validation: ValidationMode::Auto,
            adaptive_direct_present: true,
            incremental_present: true,
        }
    }
}

/// Cross-platform native GPU hardware buffer handle imported into Vulkan external memory.
#[cfg(any(target_os = "android", target_env = "ohos"))]
#[derive(Clone, Copy, Debug)]
pub enum HardwareBufferHandle {
    /// Android `AHardwareBuffer*` (`VK_ANDROID_external_memory_android_hardware_buffer`).
    #[cfg(target_os = "android")]
    AndroidAhb(NonNull<c_void>),
    /// OpenHarmony `OH_NativeBuffer*` (`VK_OHOS_external_memory`).
    #[cfg(target_env = "ohos")]
    OhosNativeBuffer(NonNull<c_void>),
}

/// A native surface handle retained by the host for the life of the surface.
#[derive(Clone, Copy, Debug)]
pub enum RawSurfaceHandle {
    #[cfg(target_vendor = "apple")]
    CoreAnimationLayer(NonNull<c_void>),
    Window {
        display: Option<raw_window_handle::RawDisplayHandle>,
        window: raw_window_handle::RawWindowHandle,
    },
}

impl RawSurfaceHandle {
    #[cfg(target_os = "android")]
    pub fn android(window: NonNull<c_void>) -> Self {
        Self::Window {
            display: Some(raw_window_handle::AndroidDisplayHandle::new().into()),
            window: raw_window_handle::AndroidNdkWindowHandle::new(window).into(),
        }
    }

    #[cfg(target_env = "ohos")]
    pub fn ohos(window: NonNull<c_void>) -> Self {
        Self::Window {
            display: Some(raw_window_handle::OhosDisplayHandle::new().into()),
            window: raw_window_handle::OhosNdkWindowHandle::new(window).into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::RasterBackend;

    #[test]
    fn candidates_start_with_the_platform_default() {
        let first = RasterBackend::candidates()[0];
        if cfg!(target_vendor = "apple") && !cfg!(any(target_os = "android", target_env = "ohos")) {
            assert_eq!(first, RasterBackend::Metal);
        } else if cfg!(any(target_os = "android", target_env = "ohos")) {
            assert_eq!(first, RasterBackend::Vulkan);
        }
    }
}
