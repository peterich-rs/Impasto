//! Safe JavaScript UI runtime adapter for Impasto.
#![forbid(unsafe_code)]

use engine::session::{ModuleConfig, Session};
use engine::text::Shaper;
use javascript::runtime::TrustedBytecode;

mod compiler;
mod declarations;
mod error;
mod player;

pub use compiler::{compile, compile_archive, compile_with_native_exports, compile_with_registry};
pub use declarations::type_definitions;
pub use error::Error;
pub use javascript::compiler::CompiledBytecode;
#[cfg(feature = "ffi-counters")]
pub use javascript::ffi_counters;
pub use player::JsSession;

/// Console callback. Level 3 is an error. Other levels are informational.
pub type ConsoleLog = Box<dyn Fn(u8, &str)>;

/// Loads `script` and returns the session the host pumps each frame.
pub fn open(
    script: &str,
    name: &str,
    shaper: impl Shaper + 'static,
    log: ConsoleLog,
) -> Result<Box<dyn Session>, Error> {
    open_with_config(script, name, shaper, log, ModuleConfig::disconnected())
}

/// Opens a session with the supplied native module configuration.
pub fn open_with_config(
    script: &str,
    name: &str,
    shaper: impl Shaper + 'static,
    log: ConsoleLog,
    config: ModuleConfig,
) -> Result<Box<dyn Session>, Error> {
    Ok(Box::new(JsSession::open_with(
        script, name, shaper, log, config,
    )?))
}

/// Loads UTF-8 source. Bytecode uses [`open_compiled`] or [`open_trusted_bytecode`].
pub fn open_program(
    source: &[u8],
    name: &str,
    shaper: impl Shaper + 'static,
    log: ConsoleLog,
    config: ModuleConfig,
) -> Result<Box<dyn Session>, Error> {
    Ok(Box::new(JsSession::open_source(
        source, name, shaper, log, config,
    )?))
}

/// Loads an envelope that [`compile`] just produced in this process.
pub fn open_compiled(
    program: &CompiledBytecode,
    name: &str,
    shaper: impl Shaper + 'static,
    log: ConsoleLog,
    config: ModuleConfig,
) -> Result<Box<dyn Session>, Error> {
    open_trusted_bytecode(
        TrustedBytecode::from_compiled(program),
        name,
        shaper,
        log,
        config,
    )
}

/// Borrowed JavaScript entry payload: UTF-8 source or compiler bytecode
/// verified at a trusted platform artifact boundary.
pub enum ScriptProgram<'a> {
    Source(&'a [u8]),
    Bytecode(TrustedBytecode<'a>),
}

/// Options shared across platform script entrypoints.
#[derive(Clone, Copy, Debug, Default)]
pub struct ScriptEntryOptions<'a> {
    /// Optional built-in module allowlist from `app.modules`. `None` keeps all
    /// built-in modules; `Some(&[])` disables all built-in modules while still
    /// keeping linked extension modules.
    pub modules: Option<&'a [String]>,
    pub trace: bool,
}

/// Opens a platform script session from borrowed source or trusted bytecode,
/// applying module restrictions and trace settings consistently across hosts.
pub fn open_script_session(
    program: ScriptProgram<'_>,
    name: &str,
    shaper: impl Shaper + 'static,
    log: ConsoleLog,
    config: ModuleConfig,
    options: ScriptEntryOptions<'_>,
) -> Result<Box<dyn Session>, Error> {
    let config = match options.modules {
        Some(modules) => config.restrict(modules),
        None => config,
    };
    let mut session = match program {
        ScriptProgram::Source(bytes) => open_program(bytes, name, shaper, log, config),
        ScriptProgram::Bytecode(trusted) => {
            open_trusted_bytecode(trusted, name, shaper, log, config)
        }
    }?;
    session.set_trace(options.trace);
    Ok(session)
}

/// Loads an IQJS envelope verified at a trusted artifact boundary via [`TrustedBytecode`].
pub fn open_trusted_bytecode(
    program: TrustedBytecode<'_>,
    name: &str,
    shaper: impl Shaper + 'static,
    log: ConsoleLog,
    config: ModuleConfig,
) -> Result<Box<dyn Session>, Error> {
    Ok(Box::new(JsSession::open_trusted(
        program, name, shaper, log, config,
    )?))
}

#[cfg(test)]
#[allow(clippy::expect_used, reason = "engine behavior assertions")]
mod tests;
