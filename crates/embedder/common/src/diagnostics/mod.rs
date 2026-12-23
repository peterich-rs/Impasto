//! Developer diagnostics and telemetry ring buffers.

#[cfg(any(debug_assertions, feature = "devtools-server"))]
mod discovery;
mod inspect;
mod net_bodies;
mod plugin_record;
#[cfg(any(debug_assertions, feature = "devtools-server"))]
pub(crate) mod remote;
#[cfg(any(debug_assertions, feature = "devtools-server"))]
mod remote_frame;
#[cfg(any(debug_assertions, feature = "devtools-server"))]
pub(crate) mod remote_runtime;
#[cfg(any(debug_assertions, feature = "devtools-server"))]
mod remote_stream;
#[cfg(any(debug_assertions, feature = "devtools-server"))]
pub(crate) mod remote_views;
pub(crate) mod snapshot;
pub(crate) mod store;

pub use inspect::write_frame;
pub(crate) use store::CaptureFrame;
pub use store::{
    DiagnosticsStore, FrameSample, LogEntry, LogSource, NetEntry, NetKind, NetState, PhaseSample,
};

mod pftrace;
pub(crate) mod system_trace;
pub mod telemetry;
pub(crate) mod timeline;
mod trace_export;
