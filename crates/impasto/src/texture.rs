use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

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
}

impl fmt::Debug for ExternalTextureRegistry {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.debug_struct("ExternalTextureRegistry")
            .field(
                "available",
                &(self.post.is_some() && !self.closed.load(Ordering::Acquire)),
            )
            .finish_non_exhaustive()
    }
}

impl ExternalTextureRegistry {
    #[doc(hidden)]
    pub fn new(post: impl Fn(&str, ExternalTextureOp) -> bool + Send + Sync + 'static) -> Self {
        Self {
            post: Some(Arc::new(post)),
            closed: Arc::default(),
        }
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
