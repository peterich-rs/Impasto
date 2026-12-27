//! JavaScript execution, reactive graph, UI session adapter, and TSX bundler for Impasto.

pub mod api;

#[cfg(feature = "runtime")]
pub mod compiler;

#[cfg(feature = "runtime")]
pub mod reactive;

#[cfg(feature = "runtime")]
pub mod runtime;

#[cfg(feature = "runtime")]
pub mod session;

#[cfg(feature = "runtime")]
pub mod standard;

#[cfg(any(feature = "bundler", feature = "bundler-wasm"))]
pub mod bundler;

#[cfg(all(feature = "runtime", feature = "ffi-counters"))]
pub use runtime::quickjs::ffi_counters;

#[cfg(feature = "runtime")]
struct JsProgramLoader;

#[cfg(feature = "runtime")]
impl impasto::session::ProgramLoader for JsProgramLoader {
    fn open(
        &self,
        request: &impasto::session::ProgramRequest,
        open: impasto::session::SessionOpen,
        config: impasto::session::ModuleConfig,
    ) -> Result<Box<dyn impasto::session::Session>, impasto::session::SessionError> {
        let program = if request.bytecode {
            #[expect(
                unsafe_code,
                reason = "platform host attests bytecode envelopes came from trusted packaged artifacts"
            )]
            // SAFETY: OS embedders only set `bytecode: true` for app-packaged `.bin` artifacts.
            session::ScriptProgram::Bytecode(unsafe {
                runtime::TrustedBytecode::from_bytes(&request.bytes)
            })
        } else {
            session::ScriptProgram::Source(&request.bytes)
        };
        session::open_script_session(
            program,
            &request.name,
            open.shaper,
            open.log,
            config,
            session::ScriptEntryOptions {
                modules: request.modules.as_deref(),
                trace: request.trace,
            },
        )
        .map_err(|error| match error {
            session::Error::Runtime => impasto::session::SessionError::Runtime,
            session::Error::Script(message) => impasto::session::SessionError::Script(message),
        })
    }
}

/// Returns the JavaScript [`impasto::session::ProgramLoader`] for embedding into `impasto::app`.
#[cfg(feature = "runtime")]
pub fn program_loader() -> std::sync::Arc<dyn impasto::session::ProgramLoader> {
    std::sync::Arc::new(JsProgramLoader)
}

#[cfg(feature = "runtime")]
#[expect(unsafe_code, reason = "inspects the QuickJS value tag")]
fn is_exception(value: rquickjs::qjs::JSValue) -> bool {
    // SAFETY: Reading a value tag never accesses its payload.
    unsafe { rquickjs::qjs::JS_IsException(value) }
}
