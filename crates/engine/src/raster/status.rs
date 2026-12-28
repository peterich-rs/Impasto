//! Failure states and backend configuration of the Skia raster queue.

pub use embedder::types::raster::{
    ActiveSkiaArchitecture, RasterBackend, RasterOptions, SkiaArchitecture, Status, ValidationMode,
};

/// Pure policy mapping `(backend, requested, device_supports_graphite)` to the concrete
/// Skia GPU architecture (`Graphite` or `Ganesh`).
#[cfg(any(
    target_os = "ios",
    target_os = "macos",
    target_os = "android",
    target_env = "ohos",
    test
))]
pub(crate) fn select_skia_architecture(
    backend: RasterBackend,
    requested: SkiaArchitecture,
    device_supports_graphite: bool,
) -> Result<ActiveSkiaArchitecture, Status> {
    match (requested, device_supports_graphite) {
        (SkiaArchitecture::Auto | SkiaArchitecture::Graphite, true) => {
            Ok(ActiveSkiaArchitecture::Graphite)
        }
        (SkiaArchitecture::Auto | SkiaArchitecture::Ganesh, false)
        | (SkiaArchitecture::Ganesh, true) => Ok(ActiveSkiaArchitecture::Ganesh),
        (SkiaArchitecture::Graphite, false) => Err(Status::NoDevice(backend)),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ActiveSkiaArchitecture, RasterBackend, SkiaArchitecture, Status, select_skia_architecture,
    };

    #[test]
    fn candidates_start_with_the_platform_default() {
        let first = RasterBackend::candidates()[0];
        if cfg!(target_vendor = "apple") && !cfg!(any(target_os = "android", target_env = "ohos")) {
            assert_eq!(first, RasterBackend::Metal);
        } else if cfg!(any(target_os = "android", target_env = "ohos")) {
            assert_eq!(first, RasterBackend::Vulkan);
        }
    }

    #[test]
    fn skia_architecture_policy_aligns_across_metal_and_vulkan() {
        for backend in [RasterBackend::Metal, RasterBackend::Vulkan] {
            assert_eq!(
                select_skia_architecture(backend, SkiaArchitecture::Auto, true),
                Ok(ActiveSkiaArchitecture::Graphite)
            );
            assert_eq!(
                select_skia_architecture(backend, SkiaArchitecture::Auto, false),
                Ok(ActiveSkiaArchitecture::Ganesh)
            );
            assert_eq!(
                select_skia_architecture(backend, SkiaArchitecture::Graphite, true),
                Ok(ActiveSkiaArchitecture::Graphite)
            );
            assert_eq!(
                select_skia_architecture(backend, SkiaArchitecture::Graphite, false),
                Err(Status::NoDevice(backend))
            );
            assert_eq!(
                select_skia_architecture(backend, SkiaArchitecture::Ganesh, true),
                Ok(ActiveSkiaArchitecture::Ganesh)
            );
            assert_eq!(
                select_skia_architecture(backend, SkiaArchitecture::Ganesh, false),
                Ok(ActiveSkiaArchitecture::Ganesh)
            );
        }
    }
}
