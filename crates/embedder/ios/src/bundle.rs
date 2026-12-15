//! Installed resources, JavaScript entry point and enabled host modules.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use embedder::{BootError, ImageDecoder, Launch, SessionError};
use engine::session::Module;
use objc2_foundation::{NSBundle, NSFileManager, NSSearchPathDirectory, NSSearchPathDomainMask};

#[path = "decode.rs"]
mod decode;
const FONT_FAMILY: &str = "Sans";
// This is the same Apache-2.0 licensed Roboto font shipped with raster.
const FONT: &[u8] = raster::DEFAULT_SANS_FONT;

pub(crate) struct Bundle {
    pub launch: Launch,
    pub font_family: String,
    pub font: Arc<[u8]>,
    pub decoder: Arc<dyn ImageDecoder>,
    pub modules: Vec<Module>,
    pub plugins: Option<embedder::PluginBundle>,
    pub devtools: bool,
    pub plugin_services: embedder::PluginServices,
}

#[allow(
    unsafe_code,
    reason = "QuickJS loads trusted compiler output from the installed bundle"
)]
pub(crate) fn prepare(
    root: PathBuf,
    native_channel: impasto::os::NativeChannel,
    native_events: impasto::os::NativeEventChannel,
) -> Result<Bundle, BootError> {
    objc2::rc::autoreleasepool(|_| {
        let enabled = enabled_modules(&root)?;
        let devtools = is_enabled(&enabled, "devtools");
        #[cfg(feature = "bundled-plugins")]
        let plugins = Some(embedder::PluginBundle::bundled(
            impasto_bundled_plugins::register,
        ));
        #[cfg(not(feature = "bundled-plugins"))]
        let plugins = crate::installed_plugins();
        let program = load_program(&root)?;

        let trace = std::env::var("IMPASTO_TRACE").as_deref() == Ok("1");
        let factory: embedder::SessionFactory = Box::new(move |open, host| {
            let program = match &program {
                Program::Source(bytes) => runtime_js::ScriptProgram::Source(bytes),
                Program::Bytecode(bytes) => {
                    // SAFETY: load_program accepts bytecode only from the installed
                    // app bundle, where the packaging tool stores its compiler output.
                    let trusted =
                        unsafe { javascript::runtime::TrustedBytecode::from_bytes(bytes) };
                    runtime_js::ScriptProgram::Bytecode(trusted)
                }
            };
            runtime_js::open_script_session(
                program,
                "app.js",
                open.shaper,
                open.log,
                host,
                runtime_js::ScriptEntryOptions {
                    modules: Some(&enabled),
                    trace,
                },
            )
            .map_err(|error| match error {
                runtime_js::Error::Runtime => SessionError::Runtime,
                runtime_js::Error::Script(text) => {
                    tracing::error!(target: "impasto::script", "{text}");
                    SessionError::Script(text)
                }
            })
        });
        // SAFETY: The factory keeps the shaper, VM and log callback in the JS session.
        let launch = unsafe { Launch::migrating(factory) };

        Ok(Bundle {
            launch,
            font_family: FONT_FAMILY.into(),
            font: Arc::from(FONT),
            decoder: Arc::new(decode::Decoder::new(root.join("assets"))),
            modules: Vec::new(),
            plugins,
            devtools,
            plugin_services: embedder::PluginServices {
                initial_lifecycle: Default::default(),
                native_channel: Some(native_channel),
                native_events: Some(native_events),
                paths: embedder::AppPaths::new(
                    sandbox_directory(NSSearchPathDirectory::DocumentDirectory)
                        .ok()
                        .map(PathBuf::from),
                    sandbox_directory(NSSearchPathDirectory::CachesDirectory)
                        .ok()
                        .map(PathBuf::from),
                    Some(std::env::temp_dir()),
                )
                .with_data_dir(
                    sandbox_directory(NSSearchPathDirectory::ApplicationSupportDirectory)
                        .ok()
                        .map(PathBuf::from),
                ),
            },
        })
    })
}

enum Program {
    Source(Vec<u8>),
    Bytecode(Vec<u8>),
}

fn load_program(root: &Path) -> Result<Program, BootError> {
    let source = root.join("app.js");
    let bytecode = root.join("app.bin");
    match fs::metadata(&bytecode) {
        Ok(_) => {
            match fs::symlink_metadata(&source) {
                Ok(_) => {
                    return Err(BootError::Platform(
                        "application bundle contains both app.js and app.bin".into(),
                    ));
                }
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(error) => return Err(read_error(&source, error)),
            }
            let path = bytecode
                .canonicalize()
                .map_err(|error| read_error(&bytecode, error))?;
            let bundle = PathBuf::from(NSBundle::mainBundle().bundlePath().to_string());
            let bundle = bundle
                .canonicalize()
                .map_err(|error| read_error(&bundle, error))?;
            if !path.starts_with(bundle) {
                return Err(BootError::Platform(
                    "app.bin must be in the installed application bundle".into(),
                ));
            }
            fs::read(&path)
                .map(Program::Bytecode)
                .map_err(|error| read_error(&path, error))
        }
        Err(error) if error.kind() == ErrorKind::NotFound => fs::read(&source)
            .map(Program::Source)
            .map_err(|error| read_error(&source, error)),
        Err(error) => Err(read_error(&bytecode, error)),
    }
}

fn read_error(path: &Path, error: std::io::Error) -> BootError {
    BootError::Platform(format!("failed to read {}: {error}", path.display()))
}

fn enabled_modules(root: &Path) -> Result<Vec<String>, BootError> {
    let path = root.join("app.modules");
    let manifest = match fs::read_to_string(&path) {
        Ok(manifest) => manifest,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(read_error(&path, error)),
    };
    Ok(manifest
        .split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect())
}

fn is_enabled(enabled: &[String], name: &str) -> bool {
    enabled.iter().any(|item| item == name)
}

pub(crate) fn sandbox_directory(directory: NSSearchPathDirectory) -> Result<String, BootError> {
    let url = NSFileManager::defaultManager()
        .URLForDirectory_inDomain_appropriateForURL_create_error(
            directory,
            NSSearchPathDomainMask::UserDomainMask,
            None,
            true,
        )
        .map_err(|error| {
            BootError::Platform(format!(
                "failed to prepare application storage directory: {error}"
            ))
        })?;
    url.path().map(|path| path.to_string()).ok_or_else(|| {
        BootError::Platform("application storage directory has no local path".into())
    })
}
