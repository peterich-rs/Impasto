//! 跨平台 UI 引擎，管理界面树、样式、输入、手势与帧内更新。
//! 使用 Taffy 完成布局，将绘制操作录制为供光栅后端消费的层树。
#![forbid(unsafe_code)]

pub mod canvas;
#[doc(hidden)]
pub mod cast;
mod error;
mod geometry;
pub mod input;
pub mod motion;
pub mod scene;
pub mod semantics;
pub mod session;
pub use style;

pub mod text;
pub mod tree;

#[cfg(test)]
mod barrier_test;
#[cfg(test)]
mod layout_test;
#[cfg(test)]
mod refactor_test;
#[cfg(test)]
mod scroll_test;

pub use error::{Error, LayoutError};
pub use geometry::{NodeId, Rect};
