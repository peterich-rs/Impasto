//! QuickJS context, job drain, and the shared timer selection rule.
//!
//! A [`Vm`] runs on one owner thread at a time. Migration disarms its hooks
//! until the new owner has refreshed the QuickJS stack limit.

pub mod binder;
pub(crate) mod buffer;
pub mod codec;
mod entry;
mod extension;
pub mod ffi_counters;
pub(crate) use entry::TrustedArchive;
pub use entry::TrustedBytecode;
pub mod kernel;
mod loading;
pub(crate) mod native_resource;
mod opaque;
pub(crate) mod reactive;
pub mod reactive_api;
mod resource;
mod resource_state;
mod sampling;
mod sandbox;
mod selector;
mod store;
mod vm;

pub use extension::{ExtensionContext, exception_text, is_uncatchable_error};
pub use vm::JobReport;
#[cfg(test)]
pub(crate) use vm::acquires;
pub(crate) use vm::{AcquireStop, run_job_batch};

pub use vm::Budget;
pub(crate) use vm::{Active, Vm};
pub use vm::{JobStop, JsDiagnostic, Saved, Timer, poll_timer};
