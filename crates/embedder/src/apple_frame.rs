//! Shared ownership transfer from Core Video into the Apple raster backend.

use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::Arc;

use crate::plugin::{FrameGeometry, MetalNv12Chroma, MetalTexture, SurfaceTransform, YuvMatrix};

/// Layout shared by the two Apple host headers. Swift transfers one retained
/// lease covering the pixel buffer and both CVMetalTexture objects.
#[repr(C)]
pub struct NativeMetalFrame {
    luma: *mut c_void,
    chroma: *mut c_void,
    width: u32,
    height: u32,
    transform: u32,
    aspect: f32,
    matrix: u32,
    full_range: bool,
    converted: bool,
    context: *mut c_void,
    release: Option<extern "C" fn(*mut c_void)>,
}

struct Lease {
    context: usize,
    release: extern "C" fn(*mut c_void),
}

impl Drop for Lease {
    fn drop(&mut self) {
        (self.release)(std::ptr::with_exposed_provenance_mut(self.context));
    }
}

impl NativeMetalFrame {
    /// # Safety
    /// The producer transfers the retained lease. Its pointers name immutable,
    /// ready Metal textures kept alive by that lease through final GPU use.
    #[expect(unsafe_code, reason = "the Core Video frame crosses the host ABI")]
    pub unsafe fn into_import(self) -> Option<crate::ImportExternalFrame> {
        let lease = Arc::new(Lease {
            context: self.context.expose_provenance(),
            release: self.release?,
        });
        let geometry = FrameGeometry {
            transform: SurfaceTransform::from_bits(self.transform)?,
            pixel_aspect_ratio: self.aspect,
        };
        if !geometry.is_valid() || self.width == 0 || self.height == 0 {
            return None;
        }
        let texture = |address| {
            let pointer = NonNull::new(address)?;
            let hold = Arc::clone(&lease);
            // SAFETY: the caller supplies a live texture retained by this shared lease.
            Some(unsafe { MetalTexture::from_raw(pointer, move || drop(hold)) })
        };
        let luma = texture(self.luma)?;
        let chroma = if self.chroma.is_null() {
            None
        } else {
            Some(MetalNv12Chroma {
                texture: texture(self.chroma)?,
                full_range: self.full_range,
                matrix: match self.matrix {
                    0 => YuvMatrix::Bt601,
                    1 => YuvMatrix::Bt709,
                    2 => YuvMatrix::Bt2020,
                    _ => return None,
                },
            })
        };
        Some(crate::metal_frame(
            luma,
            chroma,
            [self.width, self.height],
            geometry,
            self.converted,
        ))
    }
}
