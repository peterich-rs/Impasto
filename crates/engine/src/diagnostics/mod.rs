//! Diagnostics, DevTools wire protocol, hot-reload protocol, and source-map symbolication.

pub use embedder::dev_protocol;
pub mod devtools_protocol;
#[cfg(feature = "devtools-symbols")]
pub mod devtools_symbols;
