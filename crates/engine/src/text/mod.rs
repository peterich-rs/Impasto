//! Text shaping and editing.

mod editor;
#[cfg(any(test, feature = "test-support"))]
mod mono_shaper;
pub(crate) mod shaper;

pub use editor::*;
#[cfg(any(test, feature = "test-support"))]
pub use mono_shaper::MonoShaper;
#[cfg(any(test, feature = "test-support"))]
#[doc(hidden)]
pub use shaper::test_support;
pub use shaper::*;

/// Maximum size of one application-registered font resource.
pub const MAX_APP_FONT_BYTES: usize = 4 * 1024 * 1024;
