//! Impasto application commands and headless `impasto:test` runner.

#[cfg(feature = "cli")]
mod cli;
#[cfg(feature = "cli")]
mod diagnostics;
#[cfg(feature = "cli")]
mod platforms;
#[cfg(feature = "cli")]
mod plugins;
#[cfg(feature = "cli")]
mod project;
#[cfg(feature = "cli")]
mod quality;
pub mod testing;
#[cfg(feature = "cli")]
mod workflow;

#[cfg(feature = "cli")]
static BUNDLED_PLUGINS: std::sync::OnceLock<impasto::Register> = std::sync::OnceLock::new();

#[cfg(feature = "cli")]
pub(crate) fn bundled_plugins() -> Option<impasto::Register> {
    BUNDLED_PLUGINS.get().copied()
}

/// Entrypoint for internal workspace dev runners that supply the workspace plugin set.
#[cfg(feature = "cli")]
pub fn main_entry_with_plugins(register: impasto::Register) -> std::process::ExitCode {
    let _ = BUNDLED_PLUGINS.set(register);
    main_entry()
}

#[cfg(feature = "cli")]
pub(crate) use cli::framework_root;
#[cfg(feature = "cli")]
pub use cli::main_entry;

#[cfg(all(test, feature = "cli"))]
const GALLERY_DIR: &str = "examples/gallery";
