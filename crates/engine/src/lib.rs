//! 跨平台 UI 引擎，管理界面树、样式、着色器、输入、手势、Skia 光栅化与帧内更新。

pub use embedder;
pub use embedder::abi;
pub use embedder::plugin;

pub mod geometry {
    pub use embedder::types::geometry::*;
}

#[forbid(unsafe_code)]
pub mod canvas;
#[forbid(unsafe_code)]
#[doc(hidden)]
pub mod cast;
pub mod diagnostics;
#[forbid(unsafe_code)]
mod error;
#[forbid(unsafe_code)]
pub mod input;
#[forbid(unsafe_code)]
pub mod motion;
#[forbid(unsafe_code)]
pub mod scene;
#[forbid(unsafe_code)]
pub mod semantics;
#[forbid(unsafe_code)]
pub mod session;
#[forbid(unsafe_code)]
pub mod shader;
#[forbid(unsafe_code)]
pub mod style;
#[forbid(unsafe_code)]
pub mod text;
#[forbid(unsafe_code)]
pub mod tree;

#[cfg(feature = "raster")]
pub mod raster;

#[cfg(feature = "host")]
pub mod host;

pub use embedder::types::{NodeId, Rect};
pub use error::{Error, LayoutError};
