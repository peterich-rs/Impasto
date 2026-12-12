//! Native producers draw into Skia surfaces on the current raster queue.

use std::collections::HashMap;
use std::sync::Arc;

use engine::scene::image::GPU_VIEW_TEXTURE_PREFIX;
use skia_safe::{AlphaType, Canvas, Color, ColorSpace, ColorType, ImageInfo, Surface, surfaces};

use crate::{GpuImage, PixelSize};

const MAX_PRODUCERS: usize = 32;

/// An application-scoped producer name used by an external GPU view.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct GpuViewId(Arc<str>);

impl GpuViewId {
    /// Creates a name using 1-64 ASCII letters, digits, dots, underscores, or dashes.
    ///
    /// # Errors
    /// Returns an error when the name is outside this grammar.
    pub fn new(id: &str) -> Result<Self, GpuViewError> {
        if id.is_empty()
            || id.len() > 64
            || !id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
        {
            return Err(GpuViewError::InvalidId);
        }
        Ok(Self(Arc::from(format!("{GPU_VIEW_TEXTURE_PREFIX}{id}"))))
    }

    /// The image address used by a scene sampling this producer.
    pub fn source(&self) -> &str {
        &self.0
    }
}

/// Working format for one producer's output.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GpuViewFormat {
    #[default]
    Srgb,
    LinearFloat,
}

/// Failure to register a native producer or render its next image.
#[derive(Debug, thiserror::Error)]
pub enum GpuViewError {
    #[error("invalid GPU view producer name")]
    InvalidId,
    #[error("this GPU view producer is already registered")]
    Duplicate,
    #[error("GPU view producer capacity reached")]
    Capacity,
    #[error("{0}")]
    Producer(String),
}

/// Device and Skia canvas borrowed for a native rendering callback.
pub struct GpuContext<'a> {
    generation: u64,
    canvas: &'a Canvas,
}

impl<'a> GpuContext<'a> {
    /// The generation to which all current device resources belong.
    pub fn device_generation(&self) -> u64 {
        self.generation
    }

    /// The Skia canvas where the producer records its frame.
    pub fn canvas(&self) -> &Canvas {
        self.canvas
    }
}

/// A native producer owned by the raster queue.
pub trait GpuViewProducer: Send + 'static {
    /// Selects the working format.
    fn format(&self) -> GpuViewFormat {
        GpuViewFormat::Srgb
    }

    /// Draws the next frame into the supplied Skia canvas.
    ///
    /// # Errors
    /// A producer error omits the view for this frame. The rest of the scene still renders.
    fn prepare_or_render(
        &mut self,
        ctx: &mut GpuContext<'_>,
        size: PixelSize,
        time_ms: f64,
    ) -> Result<(), GpuViewError>;

    /// Releases resources from the lost device before the next rendering callback.
    fn on_device_lost(&mut self) {}
}

struct Producer {
    backend: Box<dyn GpuViewProducer>,
    surface: Option<Surface>,
    surface_size: PixelSize,
    target: Option<GpuImage>,
}

#[derive(Default)]
pub(crate) struct GpuViews {
    producers: HashMap<Arc<str>, Producer>,
}

impl GpuViews {
    pub fn register(
        &mut self,
        id: GpuViewId,
        producer: impl GpuViewProducer,
    ) -> Result<(), GpuViewError> {
        if self.producers.contains_key(&id.0) {
            return Err(GpuViewError::Duplicate);
        }
        if self.producers.len() >= MAX_PRODUCERS {
            return Err(GpuViewError::Capacity);
        }
        self.producers.insert(
            id.0,
            Producer {
                backend: Box::new(producer),
                surface: None,
                surface_size: PixelSize::default(),
                target: None,
            },
        );
        Ok(())
    }

    pub fn device_lost(&mut self) {
        for entry in self.producers.values_mut() {
            entry.surface = None;
            entry.surface_size = PixelSize::default();
            entry.target = None;
            entry.backend.on_device_lost();
        }
    }

    pub fn contains(&self, source: &str) -> bool {
        self.producers.contains_key(source)
    }

    /// Renders requested GPU view producers and returns their current [`GpuImage`] snapshots.
    pub fn render_requested(
        &mut self,
        generation: u64,
        time_ms: f64,
        requests: &[(Arc<str>, PixelSize)],
    ) -> Vec<(Arc<str>, GpuImage)> {
        let mut out = Vec::new();
        for (source, size) in requests {
            if !size.is_usable() {
                continue;
            }
            let Some(entry) = self.producers.get_mut(source.as_ref()) else {
                continue;
            };
            let recreate = entry.surface.is_none() || entry.surface_size != *size;
            if recreate {
                let (Ok(w), Ok(h)) = (i32::try_from(size.width), i32::try_from(size.height)) else {
                    continue;
                };
                let cs = match entry.backend.format() {
                    GpuViewFormat::Srgb => ColorSpace::new_srgb(),
                    GpuViewFormat::LinearFloat => ColorSpace::new_srgb_linear(),
                };
                let info = ImageInfo::new((w, h), ColorType::RGBA8888, AlphaType::Premul, Some(cs));
                let Some(surface) = surfaces::raster(&info, None, None) else {
                    continue;
                };
                entry.surface = Some(surface);
                entry.surface_size = *size;
            }
            let Some(surface) = entry.surface.as_mut() else {
                continue;
            };
            surface.canvas().clear(Color::TRANSPARENT);
            let mut ctx = GpuContext {
                generation,
                canvas: surface.canvas(),
            };
            if entry
                .backend
                .prepare_or_render(&mut ctx, *size, time_ms)
                .is_ok()
            {
                let img = surface.image_snapshot();
                let bytes = u64::from(size.width) * u64::from(size.height) * 4;
                let gpu_img = GpuImage::from_skia_image(generation, img, bytes);
                entry.target = Some(gpu_img.clone());
                out.push((Arc::clone(source), gpu_img));
            }
        }
        out
    }
}
