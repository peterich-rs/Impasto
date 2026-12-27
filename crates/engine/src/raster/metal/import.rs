//! External Core Video / Metal BGRA and NV12 texture import helpers.

use std::any::Any;
use std::ffi::c_void;
use std::sync::Arc;

use objc2::rc::Retained;
use objc2_metal::{MTLPixelFormat, MTLTexture, MTLTextureUsage};
use skia_safe::gpu::{self, Mipmapped, SurfaceOrigin, ganesh, graphite, mtl};
use skia_safe::runtime_effect::RuntimeShaderBuilder;
use skia_safe::yuva_info::{PlaneConfig, Subsampling};
use skia_safe::{
    AlphaType, BlendMode, ColorSpace, ColorType, FilterMode, ImageInfo, Matrix, MipmapMode, Paint,
    Rect, RuntimeEffect, SamplingOptions, TileMode, YUVAInfo, YUVColorSpace,
};

use super::{GraphiteMetalState, MetalContext, MetalEngine, Texture};
use crate::raster::{GpuImage, PixelSize, Rasterizer};

const NV12_TO_RGB_SKSL: &str = r#"
uniform shader y_tex;
uniform shader uv_tex;
uniform float4 row_r;
uniform float4 row_g;
uniform float4 row_b;
half4 main(float2 coord) {
    float y = y_tex.eval(coord).r;
    float2 uv = uv_tex.eval(coord * 0.5).rg;
    float4 yuv = float4(y, uv.x, uv.y, 1.0);
    return half4(
        clamp(dot(row_r, yuv), 0.0, 1.0),
        clamp(dot(row_g, yuv), 0.0, 1.0),
        clamp(dot(row_b, yuv), 0.0, 1.0),
        1.0
    );
}
"#;

fn yuv_to_rgb_rows(
    matrix: embedder::plugin::YuvMatrix,
    full_range: bool,
) -> ([f32; 4], [f32; 4], [f32; 4]) {
    let (kr, kb): (f32, f32) = match matrix {
        embedder::plugin::YuvMatrix::Bt601 => (0.299, 0.114),
        embedder::plugin::YuvMatrix::Bt709 => (0.2126, 0.0722),
        embedder::plugin::YuvMatrix::Bt2020 => (0.2627, 0.0593),
    };
    let kg = 1.0 - kr - kb;
    let (y_scale, y_bias, uv_scale) = if full_range {
        (1.0_f32, 0.0_f32, 1.0_f32)
    } else {
        (
            255.0_f32 / 219.0_f32,
            16.0_f32 / 255.0_f32,
            255.0_f32 / 224.0_f32,
        )
    };
    let uv_bias = 128.0_f32 / 255.0_f32;

    let r_v = 2.0 * (1.0 - kr) * uv_scale;
    let g_u = -2.0 * kb * (1.0 - kb) / kg * uv_scale;
    let g_v = -2.0 * kr * (1.0 - kr) / kg * uv_scale;
    let b_u = 2.0 * (1.0 - kb) * uv_scale;

    let row_r = [y_scale, 0.0, r_v, -y_scale * y_bias - r_v * uv_bias];
    let row_g = [y_scale, g_u, g_v, -y_scale * y_bias - (g_u + g_v) * uv_bias];
    let row_b = [y_scale, b_u, 0.0, -y_scale * y_bias - b_u * uv_bias];
    (row_r, row_g, row_b)
}

fn validate_plane_texture(
    metal: &MetalContext,
    texture: &Texture,
    pixels: PixelSize,
    expected_format: MTLPixelFormat,
) -> Option<(i32, i32, *mut c_void)> {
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
    Some((width, height, raw_ptr))
}

fn convert_nv12_graphite(
    state: &mut GraphiteMetalState,
    y_raw: *mut c_void,
    y_dims: (i32, i32),
    uv_raw: *mut c_void,
    uv_dims: (i32, i32),
    matrix: embedder::plugin::YuvMatrix,
    full_range: bool,
) -> Option<skia_safe::Image> {
    #[expect(
        unsafe_code,
        reason = "Graphite BackendTexture wraps validated live Metal NV12 planes"
    )]
    // SAFETY: plane pointers, dimensions, formats, and device membership were validated by caller.
    let (y_bt, uv_bt) = unsafe {
        (
            graphite::mtl::backend_textures::make_metal(y_dims, y_raw),
            graphite::mtl::backend_textures::make_metal(uv_dims, uv_raw),
        )
    };
    let y_img = graphite::images::wrap_texture(
        &mut state.recorder,
        &y_bt,
        ColorType::R8UNorm,
        AlphaType::Opaque,
        None,
    )?;
    let uv_img = graphite::images::wrap_texture(
        &mut state.recorder,
        &uv_bt,
        ColorType::R8G8UNorm,
        AlphaType::Opaque,
        None,
    )?;

    let effect = match state.nv12_effect.as_ref() {
        Some(effect) => effect.clone(),
        None => {
            let compiled = RuntimeEffect::make_for_shader(NV12_TO_RGB_SKSL, None).ok()?;
            state.nv12_effect = Some(compiled.clone());
            compiled
        }
    };

    let linear = SamplingOptions::new(FilterMode::Linear, MipmapMode::None);
    let y_shader = y_img.to_shader((TileMode::Clamp, TileMode::Clamp), linear, None)?;
    let uv_shader = uv_img.to_shader((TileMode::Clamp, TileMode::Clamp), linear, None)?;
    let (row_r, row_g, row_b) = yuv_to_rgb_rows(matrix, full_range);

    let mut builder = RuntimeShaderBuilder::new(effect);
    builder.set_child("y_tex", y_shader).ok()?;
    builder.set_child("uv_tex", uv_shader).ok()?;
    builder.set_uniform_float("row_r", &row_r).ok()?;
    builder.set_uniform_float("row_g", &row_g).ok()?;
    builder.set_uniform_float("row_b", &row_b).ok()?;
    let shader = builder.make_shader(&Matrix::new_identity())?;

    let info = ImageInfo::new(
        y_dims,
        ColorType::BGRA8888,
        AlphaType::Premul,
        Some(ColorSpace::new_srgb()),
    );
    let mut surface =
        graphite::surfaces::render_target(&mut state.recorder, &info, Mipmapped::No, None, None)?;
    let mut paint = Paint::default();
    paint.set_shader(shader);
    paint.set_blend_mode(BlendMode::Src);
    #[expect(
        clippy::cast_precision_loss,
        reason = "video plane dimensions fit within f32 precision"
    )]
    let rect = Rect::from_wh(y_dims.0 as f32, y_dims.1 as f32);
    surface.canvas().draw_rect(rect, &paint);
    Some(surface.image_snapshot())
}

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

fn import_ganesh_plane_texture(
    metal: &MetalContext,
    texture: &Texture,
    pixels: PixelSize,
    expected_format: MTLPixelFormat,
) -> Option<gpu::BackendTexture> {
    let (width, height, raw_ptr) = validate_plane_texture(metal, texture, pixels, expected_format)?;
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
        let skia_image = match &mut metal.engine {
            MetalEngine::Graphite(state) => {
                // SAFETY: `retained` is alive and will be kept alive by `MetalTextureLease`.
                let backend_tex = unsafe {
                    graphite::mtl::backend_textures::make_metal((width, height), raw_ptr)
                };
                graphite::images::wrap_texture(
                    &mut state.recorder,
                    &backend_tex,
                    ColorType::BGRA8888,
                    AlphaType::Premul,
                    Some(color_space),
                )?
            }
            MetalEngine::Ganesh(state) => {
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
                ganesh::images::borrow_texture_from(
                    &mut state.direct_context,
                    &backend_tex,
                    SurfaceOrigin::TopLeft,
                    ColorType::BGRA8888,
                    AlphaType::Premul,
                    Some(color_space),
                )?
            }
        };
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

        let uv_size = PixelSize::new(pixels.width.div_ceil(2), pixels.height.div_ceil(2));
        let skia_image = match metal.engine {
            MetalEngine::Graphite(_) => {
                let (yw, yh, y_raw) =
                    validate_plane_texture(metal, &y_tex, pixels, MTLPixelFormat::R8Unorm)?;
                let (uvw, uvh, uv_raw) =
                    validate_plane_texture(metal, &uv_tex, uv_size, MTLPixelFormat::RG8Unorm)?;
                let MetalEngine::Graphite(ref mut state) = metal.engine else {
                    return None;
                };
                convert_nv12_graphite(
                    state,
                    y_raw,
                    (yw, yh),
                    uv_raw,
                    (uvw, uvh),
                    chroma.matrix,
                    chroma.full_range,
                )?
            }
            MetalEngine::Ganesh(_) => {
                let y_bt =
                    import_ganesh_plane_texture(metal, &y_tex, pixels, MTLPixelFormat::R8Unorm)?;
                let uv_bt =
                    import_ganesh_plane_texture(metal, &uv_tex, uv_size, MTLPixelFormat::RG8Unorm)?;

                let yuva_info = YUVAInfo::new(
                    (width, height),
                    PlaneConfig::Y_UV,
                    Subsampling::S420,
                    yuva_color_space(chroma.matrix, chroma.full_range),
                    None,
                    None,
                )?;
                let yuva_textures = gpu::YUVABackendTextures::new(
                    &yuva_info,
                    &[y_bt, uv_bt],
                    SurfaceOrigin::TopLeft,
                )?;
                let MetalEngine::Ganesh(ref mut state) = metal.engine else {
                    return None;
                };
                ganesh::images::texture_from_yuva_textures(
                    &mut state.direct_context,
                    &yuva_textures,
                    Some(ColorSpace::new_srgb()),
                )?
            }
        };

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
