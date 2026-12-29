use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// Clockwise quarter turns from producer storage to display.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Rotation {
    #[default]
    Deg0,
    Deg90,
    Deg180,
    Deg270,
}

impl Rotation {
    pub const fn from_quarter_turns(turns: u32) -> Self {
        match turns % 4 {
            0 => Self::Deg0,
            1 => Self::Deg90,
            2 => Self::Deg180,
            _ => Self::Deg270,
        }
    }
}

/// Rotate clockwise, then mirror in the top-left-origin display coordinate system.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct SurfaceTransform {
    pub rotation: Rotation,
    pub flip_x: bool,
    pub flip_y: bool,
}

impl SurfaceTransform {
    pub const IDENTITY: Self = Self {
        rotation: Rotation::Deg0,
        flip_x: false,
        flip_y: false,
    };

    pub const fn canonical(self) -> Self {
        Self {
            rotation: Rotation::from_quarter_turns(
                self.rotation as u32 + if self.flip_y { 2 } else { 0 },
            ),
            flip_x: self.flip_x != self.flip_y,
            flip_y: false,
        }
    }

    pub const fn swaps_axes(self) -> bool {
        matches!(self.rotation, Rotation::Deg90 | Rotation::Deg270)
    }

    pub const fn to_bits(self) -> u32 {
        let c = self.canonical();
        c.rotation as u32 | ((c.flip_x as u32) << 2)
    }

    pub fn from_bits(bits: u32) -> Option<Self> {
        (bits < 8).then_some(Self {
            rotation: Rotation::from_quarter_turns(bits),
            flip_x: bits & 4 != 0,
            flip_y: false,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameGeometry {
    pub transform: SurfaceTransform,
    /// Pixel width divided by height in the source buffer coordinate system.
    pub pixel_aspect_ratio: f32,
}

impl Default for FrameGeometry {
    fn default() -> Self {
        Self {
            transform: SurfaceTransform::IDENTITY,
            pixel_aspect_ratio: 1.0,
        }
    }
}

impl FrameGeometry {
    pub fn is_valid(self) -> bool {
        self.pixel_aspect_ratio.is_finite() && self.pixel_aspect_ratio > 0.0
    }

    pub fn display_size(self, width: u32, height: u32) -> (f32, f32) {
        let width = width as f32 * self.pixel_aspect_ratio;
        let height = height as f32;
        if self.transform.swaps_axes() {
            (height, width)
        } else {
            (width, height)
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum YuvMatrix {
    Bt601,
    Bt709,
    Bt2020,
}

#[cfg(any(target_os = "ios", target_os = "macos"))]
#[derive(Debug)]
pub struct MetalNv12Chroma {
    pub texture: MetalTexture,
    pub matrix: YuvMatrix,
    pub full_range: bool,
}

/// Versioned snapshot of the host GPU's Android `AHardwareBuffer` import
/// capabilities.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HardwareBufferCapabilities {
    pub generation: u64,
    pub rgba8: bool,
    pub yuv: bool,
    pub native_fence: bool,
}

/// Outcome delivered to a native hardware buffer producer (`AHardwareBuffer` / `OH_NativeBuffer`)
/// when Impasto releases its lease on a published frame.
///
/// Release callbacks must remain lightweight and non-blocking: update atomic
/// slot state or notify the producer's render thread rather than destroying
/// GL/Vulkan objects or synchronously calling back into [`ExternalTexture`].
#[cfg(any(target_os = "android", target_env = "ohos"))]
#[derive(Debug)]
pub enum HardwareBufferRelease {
    /// The frame was never sampled by the consumer GPU (for example, it was
    /// evicted during queue coalescing, rejected on import, or cleared before
    /// drawing). The producer must still ensure its own write completed before
    /// overwriting the buffer.
    Unused,
    /// The consumer finished its last GPU read and released external ownership
    /// back to the foreign queue family; the producer may reuse the buffer.
    Completed,
    /// The consumer submitted its last GPU read and external ownership release
    /// with the attached native sync_file fence fd. The producer must wait for
    /// this fence before overwriting the buffer.
    Fence(std::os::fd::OwnedFd),
    /// The consumer GPU device or context was lost. Normal synchronization
    /// cannot be guaranteed; the producer must verify its own write finished or
    /// reallocate the slot.
    DeviceLost,
}

#[doc(hidden)]
#[derive(Debug)]
pub enum ExternalTextureOp {
    Publish(TextureFrame),
    UpdateGeometry(FrameGeometry),
    Clear,
}

/// Straight-alpha, tightly packed sRGB RGBA8 pixels.
#[derive(Debug)]
pub struct ExternalFrame {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
    pub geometry: FrameGeometry,
}

#[doc(hidden)]
#[derive(Debug)]
pub enum TextureFrame {
    Rgba(ExternalFrame),
    #[cfg(any(target_os = "ios", target_os = "macos"))]
    Metal {
        texture: MetalTexture,
        chroma: Option<MetalNv12Chroma>,
        size: [u32; 2],
        geometry: FrameGeometry,
    },
    #[cfg(any(target_os = "android", target_env = "ohos"))]
    HardwareBuffer {
        buffer: NativeHardwareBuffer,
        acquire_fence: Option<Arc<std::os::fd::OwnedFd>>,
        size: [u32; 2],
        geometry: FrameGeometry,
    },
}

#[cfg(any(target_os = "android", target_env = "ohos"))]
#[derive(Clone)]
pub struct NativeHardwareBuffer(Arc<HardwareBufferOwner>);

#[cfg(target_os = "android")]
pub type AndroidHardwareBuffer = NativeHardwareBuffer;

#[cfg(target_env = "ohos")]
pub type OhosNativeBuffer = NativeHardwareBuffer;

#[cfg(any(target_os = "android", target_env = "ohos"))]
struct HardwareBufferReleaseState {
    outcome: HardwareBufferRelease,
    callback: Option<Box<dyn FnOnce(HardwareBufferRelease) + Send + Sync>>,
}

#[cfg(any(target_os = "android", target_env = "ohos"))]
struct HardwareBufferOwner {
    address: usize,
    release: Mutex<HardwareBufferReleaseState>,
}

#[cfg(any(target_os = "android", target_env = "ohos"))]
impl Drop for HardwareBufferOwner {
    fn drop(&mut self) {
        let (callback, outcome) = {
            let mut state = self
                .release
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            (
                state.callback.take(),
                std::mem::replace(&mut state.outcome, HardwareBufferRelease::Unused),
            )
        };
        if let Some(callback) = callback {
            callback(outcome);
        }
    }
}

#[cfg(any(target_os = "android", target_env = "ohos"))]
impl NativeHardwareBuffer {
    /// Wraps a producer-owned native hardware buffer (`AHardwareBuffer` / `OH_NativeBuffer`)
    /// published to Impasto.
    ///
    /// # Safety
    ///
    /// `buffer` must name a live, GPU-sampleable, non-protected platform hardware buffer.
    /// All producer writes must be submitted before publication (synchronized by any
    /// supplied acquire fence) and the backing storage must remain immutable until `release` runs.
    #[expect(
        unsafe_code,
        reason = "the platform producer establishes the hardware buffer lifetime and synchronization contract"
    )]
    pub unsafe fn from_raw(
        buffer: std::ptr::NonNull<std::ffi::c_void>,
        release: impl FnOnce(HardwareBufferRelease) + Send + Sync + 'static,
    ) -> Self {
        Self(Arc::new(HardwareBufferOwner {
            address: buffer.as_ptr().expose_provenance(),
            release: Mutex::new(HardwareBufferReleaseState {
                outcome: HardwareBufferRelease::Unused,
                callback: Some(Box::new(release)),
            }),
        }))
    }

    #[doc(hidden)]
    pub fn as_ptr(&self) -> *const std::ffi::c_void {
        std::ptr::with_exposed_provenance(self.0.address)
    }

    #[doc(hidden)]
    pub fn set_release(&self, next: HardwareBufferRelease) {
        let mut state = self
            .0
            .release
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let terminal = matches!(
            state.outcome,
            HardwareBufferRelease::Completed | HardwareBufferRelease::Fence(_)
        );
        if !terminal {
            state.outcome = next;
        }
    }
}

#[cfg(any(target_os = "android", target_env = "ohos"))]
impl fmt::Debug for NativeHardwareBuffer {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.debug_struct("NativeHardwareBuffer")
            .finish_non_exhaustive()
    }
}

#[cfg(any(target_os = "ios", target_os = "macos"))]
#[derive(Clone)]
pub struct MetalTexture(Arc<MetalOwner>);

#[cfg(any(target_os = "ios", target_os = "macos"))]
struct MetalOwner {
    address: usize,
    release: Option<Box<dyn FnOnce() + Send + Sync>>,
}

#[cfg(any(target_os = "ios", target_os = "macos"))]
impl Drop for MetalOwner {
    fn drop(&mut self) {
        if let Some(release) = self.release.take() {
            release();
        }
    }
}

#[cfg(any(target_os = "ios", target_os = "macos"))]
impl MetalTexture {
    /// Wraps a ready Metal texture published by a platform producer.
    ///
    /// # Safety
    /// The address must name a live Metal texture. The producer must
    /// finish all writes before publication and keep the texture and its
    /// backing storage immutable until the owned release callback runs.
    #[expect(
        unsafe_code,
        reason = "the platform producer establishes the Metal lifetime and synchronization contract"
    )]
    pub unsafe fn from_raw(
        texture: std::ptr::NonNull<std::ffi::c_void>,
        release: impl FnOnce() + Send + Sync + 'static,
    ) -> Self {
        Self(Arc::new(MetalOwner {
            address: texture.as_ptr().expose_provenance(),
            release: Some(Box::new(release)),
        }))
    }

    #[doc(hidden)]
    pub fn as_ptr(&self) -> *const std::ffi::c_void {
        std::ptr::with_exposed_provenance(self.0.address)
    }
}

#[cfg(any(target_os = "ios", target_os = "macos"))]
impl fmt::Debug for MetalTexture {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.debug_struct("MetalTexture").finish_non_exhaustive()
    }
}

type Post = Arc<dyn Fn(&str, ExternalTextureOp) -> bool + Send + Sync>;

#[derive(Clone, Default)]
pub struct ExternalTextureRegistry {
    post: Option<Post>,
    closed: Arc<AtomicBool>,
    capabilities: Arc<Mutex<HardwareBufferCapabilities>>,
}

impl fmt::Debug for ExternalTextureRegistry {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.debug_struct("ExternalTextureRegistry")
            .field(
                "available",
                &(self.post.is_some() && !self.closed.load(Ordering::Acquire)),
            )
            .field("capabilities", &self.hardware_buffer_capabilities())
            .finish_non_exhaustive()
    }
}

impl ExternalTextureRegistry {
    #[doc(hidden)]
    pub fn new(post: impl Fn(&str, ExternalTextureOp) -> bool + Send + Sync + 'static) -> Self {
        Self {
            post: Some(Arc::new(post)),
            closed: Arc::default(),
            capabilities: Arc::default(),
        }
    }

    #[cfg(feature = "host")]
    pub(crate) fn forward(&self, name: &str, op: ExternalTextureOp) -> bool {
        if let Some(post) = &self.post
            && !self.closed.load(Ordering::Acquire)
        {
            post(name, op)
        } else {
            false
        }
    }

    pub fn hardware_buffer_capabilities(&self) -> HardwareBufferCapabilities {
        *self
            .capabilities
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn supports_hardware_buffers(&self) -> bool {
        self.hardware_buffer_capabilities().rgba8
    }

    #[doc(hidden)]
    pub fn update_hardware_buffer_capabilities(&self, capabilities: HardwareBufferCapabilities) {
        *self
            .capabilities
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = capabilities;
    }

    pub fn allocate(&self) -> Result<ExternalTexture, TextureError> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        if self.post.is_none() || self.closed.load(Ordering::Acquire) {
            return Err(TextureError::Unavailable);
        }
        let id = NEXT
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .map_err(|_| TextureError::Unavailable)?;
        Ok(ExternalTexture {
            name: format!("native_{id:x}"),
            registry: self.clone(),
        })
    }

    #[doc(hidden)]
    pub fn close(&self) {
        self.closed.store(true, Ordering::Release);
    }
}

#[derive(Debug)]
pub struct ExternalTexture {
    name: String,
    registry: ExternalTextureRegistry,
}

impl ExternalTexture {
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn publish_rgba(&self, frame: ExternalFrame) -> Result<(), TextureError> {
        Self::validate(&frame)?;
        self.publish(ExternalTextureOp::Publish(TextureFrame::Rgba(frame)))
    }

    #[cfg(any(target_os = "ios", target_os = "macos"))]
    pub fn publish_metal(
        &self,
        texture: MetalTexture,
        size: [u32; 2],
        geometry: FrameGeometry,
    ) -> Result<(), TextureError> {
        self.publish_native(texture, None, size, geometry)
    }

    #[cfg(any(target_os = "ios", target_os = "macos"))]
    pub fn publish_metal_nv12(
        &self,
        luma: MetalTexture,
        chroma: MetalNv12Chroma,
        size: [u32; 2],
        geometry: FrameGeometry,
    ) -> Result<(), TextureError> {
        self.publish_native(luma, Some(chroma), size, geometry)
    }

    #[cfg(any(target_os = "ios", target_os = "macos"))]
    fn publish_native(
        &self,
        texture: MetalTexture,
        chroma: Option<MetalNv12Chroma>,
        size: [u32; 2],
        geometry: FrameGeometry,
    ) -> Result<(), TextureError> {
        if !geometry.is_valid() || size.contains(&0) || size.iter().any(|d| *d > 16384) {
            return Err(TextureError::InvalidFrame);
        }
        self.publish(ExternalTextureOp::Publish(TextureFrame::Metal {
            texture,
            chroma,
            size,
            geometry,
        }))
    }

    #[cfg(any(target_os = "android", target_env = "ohos"))]
    pub fn publish_hardware_buffer(
        &self,
        buffer: NativeHardwareBuffer,
        acquire_fence: Option<std::os::fd::OwnedFd>,
        size: [u32; 2],
        geometry: FrameGeometry,
    ) -> Result<(), TextureError> {
        if !geometry.is_valid() || size.contains(&0) || size.iter().any(|d| *d > 16384) {
            return Err(TextureError::InvalidFrame);
        }
        self.publish(ExternalTextureOp::Publish(TextureFrame::HardwareBuffer {
            buffer,
            acquire_fence: acquire_fence.map(Arc::new),
            size,
            geometry,
        }))
    }

    pub fn set_geometry(&self, geometry: FrameGeometry) -> Result<(), TextureError> {
        if !geometry.is_valid() {
            return Err(TextureError::InvalidFrame);
        }
        self.publish(ExternalTextureOp::UpdateGeometry(geometry))
    }

    fn validate(frame: &ExternalFrame) -> Result<(), TextureError> {
        let size = u64::from(frame.width) * u64::from(frame.height);
        if size == 0
            || frame.width.max(frame.height) > 4096
            || !frame.geometry.is_valid()
            || u64::try_from(frame.pixels.len()) != Ok(size * 4)
        {
            Err(TextureError::InvalidFrame)
        } else {
            Ok(())
        }
    }

    fn publish(&self, frame: ExternalTextureOp) -> Result<(), TextureError> {
        if let Some(post) = &self.registry.post
            && !self.registry.closed.load(Ordering::Acquire)
            && post(&self.name, frame)
        {
            Ok(())
        } else {
            Err(TextureError::Unavailable)
        }
    }

    pub fn clear(&self) {
        if let Some(post) = &self.registry.post
            && !self.registry.closed.load(Ordering::Acquire)
        {
            post(&self.name, ExternalTextureOp::Clear);
        }
    }
}

impl Drop for ExternalTexture {
    fn drop(&mut self) {
        self.clear();
    }
}

#[derive(Debug)]
pub enum TextureError {
    Unavailable,
    InvalidFrame,
}

impl fmt::Display for TextureError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable => out.write_str("the texture host is unavailable"),
            Self::InvalidFrame => out.write_str("invalid texture frame or geometry"),
        }
    }
}

impl std::error::Error for TextureError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hardware_buffer_capabilities_default_disabled_and_update_across_clones() {
        let registry = ExternalTextureRegistry::new(|_, _| true);
        let peer = registry.clone();

        assert_eq!(
            registry.hardware_buffer_capabilities(),
            HardwareBufferCapabilities::default()
        );
        assert!(!registry.supports_hardware_buffers());

        let caps = HardwareBufferCapabilities {
            generation: 3,
            rgba8: true,
            yuv: true,
            native_fence: true,
        };
        registry.update_hardware_buffer_capabilities(caps);
        assert_eq!(peer.hardware_buffer_capabilities(), caps);
        assert!(peer.supports_hardware_buffers());
    }
}
