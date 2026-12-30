//! Installed resources, JavaScript entry point and enabled host modules for iOS.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::ios::decode;
use crate::{AppPaths, BootError, ImageDecoder, PluginBundle, ProgramRequest};
use objc2_foundation::{NSBundle, NSFileManager, NSSearchPathDirectory, NSSearchPathDomainMask};

const FONT_FAMILY: &str = "Sans";

pub(crate) struct RuntimeBundle {
    pub root: PathBuf,
    pub font_family: String,
    pub font: Arc<[u8]>,
    pub decoder: Arc<dyn ImageDecoder>,
    pub plugins: Option<PluginBundle>,
    pub devtools: bool,
    pub paths: AppPaths,
}

pub(crate) fn prepare_runtime(
    root: PathBuf,
    default_font: &'static [u8],
) -> Result<RuntimeBundle, BootError> {
    objc2::rc::autoreleasepool(|_| {
        let enabled = enabled_modules(&root)?;
        let devtools = is_enabled(&enabled, "devtools");
        let plugins = crate::ios::installed_plugins();
        let paths = AppPaths::new(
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
        );
        Ok(RuntimeBundle {
            decoder: Arc::new(decode::Decoder::new(root.join("assets"))),
            root,
            font_family: FONT_FAMILY.into(),
            font: Arc::from(default_font),
            plugins,
            devtools,
            paths,
        })
    })
}

pub(crate) fn load_script_program(
    bundle_root: &Path,
    entry_path: Option<&str>,
) -> Result<ProgramRequest, BootError> {
    objc2::rc::autoreleasepool(|_| {
        let trace = std::env::var("IMPASTO_TRACE").as_deref() == Ok("1");
        if let Some(entry) = entry_path.filter(|s| !s.is_empty()) {
            let path = PathBuf::from(entry);
            let resolved = if path.is_absolute() {
                path
            } else {
                bundle_root.join(path)
            };
            let bytecode = resolved.extension().is_some_and(|e| e == "bin");
            if bytecode {
                verify_in_main_bundle(&resolved)?;
            }
            let bytes = fs::read(&resolved).map_err(|error| read_error(&resolved, error))?;
            let modules_dir = resolved.parent().unwrap_or(bundle_root);
            let enabled = enabled_modules(modules_dir)?;
            return Ok(ProgramRequest {
                name: resolved
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("app.js")
                    .to_owned(),
                bytes,
                bytecode,
                modules: Some(enabled),
                trace,
            });
        }
        let enabled = enabled_modules(bundle_root)?;
        let program = load_default_program(bundle_root)?;
        let (bytes, bytecode) = match program {
            Program::Source(bytes) => (bytes, false),
            Program::Bytecode(bytes) => (bytes, true),
        };
        Ok(ProgramRequest {
            name: "app.js".to_owned(),
            bytes,
            bytecode,
            modules: Some(enabled),
            trace,
        })
    })
}

enum Program {
    Source(Vec<u8>),
    Bytecode(Vec<u8>),
}

fn verify_in_main_bundle(path: &Path) -> Result<PathBuf, BootError> {
    let canonical = path
        .canonicalize()
        .map_err(|error| read_error(path, error))?;
    let bundle = PathBuf::from(NSBundle::mainBundle().bundlePath().to_string());
    let bundle = bundle
        .canonicalize()
        .map_err(|error| read_error(&bundle, error))?;
    if !canonical.starts_with(bundle) {
        return Err(BootError::Platform(
            "app.bin must be in the installed application bundle".into(),
        ));
    }
    Ok(canonical)
}

fn load_default_program(root: &Path) -> Result<Program, BootError> {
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
            let path = verify_in_main_bundle(&bytecode)?;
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
