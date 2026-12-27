//! Failure states and backend configuration of the Skia raster queue.

pub use embedder::types::raster::{
    ActiveSkiaArchitecture, RasterBackend, RasterOptions, SkiaArchitecture, Status, ValidationMode,
};

#[cfg(test)]
mod tests {
    use super::RasterBackend;

    #[test]
    fn candidates_start_with_the_platform_default() {
        let first = RasterBackend::candidates()[0];
        if cfg!(target_vendor = "apple") && !cfg!(target_os = "android") {
            assert_eq!(first, RasterBackend::Metal);
        } else if cfg!(target_os = "android") {
            assert_eq!(first, RasterBackend::Vulkan);
        }
    }
}
