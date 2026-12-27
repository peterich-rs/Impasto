//! Passive cross-platform data types shared across embedder, engine, framework, and languages.

pub mod cursor;
pub mod event_kind;
pub mod geometry;
#[cfg(feature = "host")]
pub mod images;
pub mod io;
pub mod metrics;
pub mod platform_view;
pub mod platform_views;
pub mod platform_views_json;
pub mod pointer;
pub mod raster;
pub mod semantics_core;
pub mod semantics_project;
pub mod session_extra;
pub mod session_input;
pub mod text_edit;
pub mod window_region;

pub use cursor::Cursor;
pub use event_kind::*;
pub use geometry::{MAX_GENERATION, NodeId, Rect};
#[cfg(feature = "host")]
pub use images::*;
pub use io::{document_relative, read_asset_bytes};
pub use metrics::*;
pub use platform_views::*;
pub use pointer::*;
pub use raster::*;
pub use semantics_core::*;
pub use semantics_project::{ProjectedNode, content_extent, project, scroll_step};
pub use session_extra::*;
pub use session_input::*;
pub use text_edit::{Affinity, Edit, TextEditingValue, TextSelection, utf16_len};
