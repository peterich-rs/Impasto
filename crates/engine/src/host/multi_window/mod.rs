//! Orthogonal multi-window host core:
//! - [`RuntimeCore`] (`ImpastoRuntime`)
//! - [`WindowCore`] (`ImpastoWindow`)
//! - `SurfaceCore` (`ImpastoSurface`)
//! - [`ScriptCore`] (`ImpastoScriptContext`)
//! - [`SharedRasterEngine`] (shared single-thread GPU rasterizer across N surfaces)
//! - [`SharedImageService`] (runtime-shared image decode/disk cache + GPU upload)
//! - [`SharedFontRegistry`] & [`ScriptLanePool`]
//! - [`EvictionController`] (tiered memory reclamation & optional LRU eviction)

mod compositor;
mod eviction;
mod plugin_router;
mod runtime_core;
mod script_core;
mod shared_images;
mod shared_raster;
mod shared_resources;
mod surface_core;
mod window_core;

#[cfg(test)]
mod tests;

pub use eviction::EvictionController;
pub use runtime_core::{HostEngineBackendFactory, RuntimeCore};
pub use script_core::ScriptCore;
pub use shared_images::SharedImageService;
pub use shared_raster::SharedRasterEngine;
pub use shared_resources::{ScriptLanePool, SharedFontRegistry};
pub use window_core::WindowCore;

#[cfg(test)]
pub(super) use embedder::host_helpers::MAX_INBOUND_URL_BYTES;
pub(super) use embedder::host_helpers::validate_inbound_url;
