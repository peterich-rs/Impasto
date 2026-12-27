//! External Core Video / Metal BGRA and NV12 texture import helpers.

use std::any::Any;
use std::ffi::c_void;
use std::sync::Arc;

use objc2::rc::Retained;
use objc2_metal::{MTLPixelFormat, MTLTexture, MTLTextureUsage};
use skia_safe::gpu::{self, Mipmapped, SurfaceOrigin, ganesh, mtl};
use skia_safe::yuva_info::{PlaneConfig, Subsampling};
use skia_safe::{AlphaType, ColorSpace, ColorType, YUVAInfo, YUVColorSpace};

use super::{MetalContext, Texture};
use crate::raster::{GpuImage, PixelSize, Rasterizer};

struct MetalTextureLease {
    // Hold the retained Metal texture before invoking the producer release callback.
    _textures: Vec<Retained<Texture>>,
    release: Option<Box<dyn FnOnce() + Send + Sync>>,
}

#[expect(
    unsafe_code,
    reason = "Retained MTLTexture handles may be dropped from any thread after GPU completion"
)]
// SAFETY: `Retained<ProtocolObject<dyn MTLTexture>>` refers to an immutable thread-safe Metal object
// after producer writes finish, and `release` is `Send + Sync`.
unsafe impl Send for MetalTextureLease {}

#[expect(
    unsafe_code,
    reason = "MetalTextureLease is immutable after construction and synchronizes drop cleanly"
)]
// SAFETY: `MetalTextureLease` exposes no interior mutability across shared references.
unsafe impl Sync for MetalTextureLease {}

impl Drop for MetalTextureLease {
    fn drop(&mut self) {
        self._textures.clear();
        if let Some(release) = self.release.take() {
            release();
        }
    }
}

fn imported_bgra_color_space(format: MTLPixelFormat) -> Option<(MTLPixelFormat, ColorSpace)> {
    if format == MTLPixelFormat::BGRA8Unorm {
        Some((format, ColorSpace::new_srgb()))
    } else if format == MTLPixelFormat::BGRA8Unorm_sRGB {
        Some((format, ColorSpace::new_srgb_linear()))
    } else {
        None
    }
}

fn yuva_color_space(matrix: embedder::plugin::YuvMatrix, full_range: bool) -> YUVColorSpace {
    match (matrix, full_range) {
        (embedder::plugin::YuvMatrix::Bt601, true) => YUVColorSpace::JPEG_Full,
        (embedder::plugin::YuvMatrix::Bt601, false) => YUVColorSpace::Rec601_Limited,
        (embedder::plugin::YuvMatrix::Bt709, true) => YUVColorSpace::Rec709_Full,
        (embedder::plugin::YuvMatrix::Bt709, false) => YUVColorSpace::Rec709_Limited,
        (embedder::plugin::YuvMatrix::Bt2020, true) => YUVColorSpace::BT2020_8bit_Full,
        (embedder::plugin::YuvMatrix::Bt2020, false) => YUVColorSpace::BT2020_8bit_Limited,
    }
}

fn import_plane_texture(
    metal: &mut MetalContext,
    texture: &Texture,
    pixels: PixelSize,
    expected_format: MTLPixelFormat,
) -> Option<gpu::BackendTexture> {
    if !metal.matches_texture(texture, pixels)
        || texture.pixelFormat() != expected_format
        || !texture.usage().contains(MTLTextureUsage::ShaderRead)
        || texture.isFramebufferOnly()
    {
        return None;
    }
    let width = i32::try_from(pixels.width).ok()?;
    let height = i32::try_from(pixels.height).ok()?;
    let raw_ptr = std::ptr::from_ref(texture).cast_mut().cast::<c_void>();
    #[expect(
        unsafe_code,
        reason = "Skia retains the live MTLTexture pointer for TextureInfo"
    )]
    // SAFETY: `texture` is a validated live `MTLTexture` belonging to `metal.device`.
    let tex_info = unsafe { mtl::TextureInfo::new(raw_ptr) };
    #[expect(
        unsafe_code,
        reason = "BackendTexture wraps a validated Metal plane belonging to this device"
    )]
    // SAFETY: plane dimensions, format, and device membership were verified above.
    Some(unsafe {
        ganesh::mtl::backend_textures::make_mtl(
            (width, height),
            Mipmapped::No,
            &tex_info,
            "impasto metal plane",
        )
    })
}

impl Rasterizer {
    /// Imports a ready BGRA8 Core Video frame.
    ///
    /// # Safety
    ///
    /// `texture` must reference a live Metal texture. The producer must finish
    /// writing it before import and keep its backing storage stable until release.
    #[expect(
        unsafe_code,
        reason = "the Apple producer hands over a live Metal texture"
    )]
    pub unsafe fn import_metal_texture(
        &self,
        texture: *const c_void,
        size: [u32; 2],
        release: impl FnOnce() + Send + Sync + 'static,
    ) -> Option<GpuImage> {
        struct ReleaseOnDrop(Option<Box<dyn FnOnce() + Send + Sync>>);
        impl Drop for ReleaseOnDrop {
            fn drop(&mut self) {
                if let Some(release) = self.0.take() {
                    release();
                }
            }
        }
        let mut release_guard = ReleaseOnDrop(Some(Box::new(release)));
        let device = self.device.as_ref()?;
        let mut gpu_ref = device.gpu.borrow_mut();
        let Some(crate::raster::GpuBackend::Metal(metal)) = gpu_ref.as_mut() else {
            return None;
        };
        if metal.is_lost() {
            return None;
        }
        let pixels = PixelSize::new(size[0], size[1]);
        metal.check_size(pixels).ok()?;
        let width = i32::try_from(pixels.width).ok()?;
        let height = i32::try_from(pixels.height).ok()?;
        // SAFETY: the caller guarantees `texture` is a valid live `id<MTLTexture>`.
        let retained = unsafe { Retained::retain(texture.cast::<Texture>().cast_mut()) }?;
        let (_, color_space) = imported_bgra_color_space(retained.pixelFormat())?;
        if !metal.matches_texture(&retained, pixels)
            || !retained.usage().contains(MTLTextureUsage::ShaderRead)
            || retained.isFramebufferOnly()
        {
            return None;
        }
        let raw_ptr = Retained::as_ptr(&retained).cast_mut().cast::<c_void>();
        // SAFETY: `retained` is alive and will be kept alive by `MetalTextureLease`.
        let tex_info = unsafe { mtl::TextureInfo::new(raw_ptr) };
        // SAFETY: dimensions, format, and device membership were validated above.
        let backend_tex = unsafe {
            ganesh::mtl::backend_textures::make_mtl(
                (width, height),
                Mipmapped::No,
                &tex_info,
                "impasto metal external",
            )
        };
        let skia_image = ganesh::images::borrow_texture_from(
            &mut metal.direct_context,
            &backend_tex,
            SurfaceOrigin::TopLeft,
            ColorType::BGRA8888,
            AlphaType::Premul,
            Some(color_space),
        )?;
        let bytes = u64::from(pixels.width) * u64::from(pixels.height) * 4;
        let lease: Arc<dyn Any + Send + Sync> = Arc::new(MetalTextureLease {
            _textures: vec![retained],
            release: release_guard.0.take(),
        });
        Some(GpuImage::from_external(
            device.generation,
            skia_image,
            pixels.width,
            pixels.height,
            bytes,
            lease,
        ))
    }

    /// Imports immutable Core Video luma and chroma planes.
    pub fn import_metal_planes(
        &self,
        luma: &embedder::plugin::MetalTexture,
        chroma: &embedder::plugin::MetalNv12Chroma,
        size: [u32; 2],
    ) -> Option<GpuImage> {
        let device = self.device.as_ref()?;
        let mut gpu_ref = device.gpu.borrow_mut();
        let Some(crate::raster::GpuBackend::Metal(metal)) = gpu_ref.as_mut() else {
            return None;
        };
        if metal.is_lost() {
            return None;
        }
        let pixels = PixelSize::new(size[0], size[1]);
        metal.check_size(pixels).ok()?;
        let width = i32::try_from(pixels.width).ok()?;
        let height = i32::try_from(pixels.height).ok()?;

        #[expect(
            unsafe_code,
            reason = "impasto::MetalTexture holds a valid live Metal texture pointer"
        )]
        // SAFETY: `MetalTexture` owns a retain on the native texture.
        let y_tex = unsafe { Retained::retain(luma.as_ptr().cast::<Texture>().cast_mut()) }?;
        #[expect(
            unsafe_code,
            reason = "impasto::MetalTexture holds a valid live Metal texture pointer"
        )]
        // SAFETY: `MetalTexture` owns a retain on the native texture.
        let uv_tex =
            unsafe { Retained::retain(chroma.texture.as_ptr().cast::<Texture>().cast_mut()) }?;

        let y_bt = import_plane_texture(metal, &y_tex, pixels, MTLPixelFormat::R8Unorm)?;
        let uv_size = PixelSize::new(pixels.width.div_ceil(2), pixels.height.div_ceil(2));
        let uv_bt = import_plane_texture(metal, &uv_tex, uv_size, MTLPixelFormat::RG8Unorm)?;

        let yuva_info = YUVAInfo::new(
            (width, height),
            PlaneConfig::Y_UV,
            Subsampling::S420,
            yuva_color_space(chroma.matrix, chroma.full_range),
            None,
            None,
        )?;
        let yuva_textures =
            gpu::YUVABackendTextures::new(&yuva_info, &[y_bt, uv_bt], SurfaceOrigin::TopLeft)?;
        let skia_image = ganesh::images::texture_from_yuva_textures(
            &mut metal.direct_context,
            &yuva_textures,
            Some(ColorSpace::new_srgb()),
        )?;

        let y_lease = luma.clone();
        let uv_lease = chroma.texture.clone();
        let bytes = u64::from(pixels.width) * u64::from(pixels.height) * 3 / 2;
        let lease: Arc<dyn Any + Send + Sync> = Arc::new(MetalTextureLease {
            _textures: vec![y_tex, uv_tex],
            release: Some(Box::new(move || {
                drop(y_lease);
                drop(uv_lease);
            })),
        });
        Some(GpuImage::from_external(
            device.generation,
            skia_image,
            pixels.width,
            pixels.height,
            bytes,
            lease,
        ))
    }
}
