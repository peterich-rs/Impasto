//! macOS embedder: control-inverted 4-object C ABI (`runtime_ffi`) plus thin
//! CLI default runner (`main_with_factory`) built strictly on top of
//! `ImpastoRuntime` / `ImpastoWindow` / `ImpastoSurface` / `ImpastoScriptContext`.

#[expect(
    unsafe_code,
    reason = "AppKit accessibility elements and Objective-C selectors"
)]
mod a11y;
#[expect(
    unsafe_code,
    reason = "AppKit delegates, view selectors and platform handles"
)]
mod app;
mod assets;
#[expect(
    unsafe_code,
    reason = "Core Animation transactions and native compositor callbacks"
)]
mod compositor;
mod input_replay;
#[expect(unsafe_code, reason = "AppKit menu selectors")]
mod menu;
#[expect(unsafe_code, reason = "Core Graphics and ImageIO buffers")]
mod pixels;
mod pointer;
#[expect(
    unsafe_code,
    reason = "macOS 4-object C ABI opaque handles and AppKit pointer boundaries"
)]
pub mod runtime_ffi;
#[expect(unsafe_code, reason = "Core Animation layer and drawable leases")]
mod surface;
mod text_client;
#[expect(unsafe_code, reason = "AppKit and CoreVideo display link callbacks")]
mod vsync;
mod window;

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use anyhow::Context;
use window::WindowOptions;

use crate::EngineBackendFactory;

pub use crate::PluginBundle;
pub use runtime_ffi::install_plugins;

/// Thin CLI runner launching one default macOS window over the 4-object backend factory.
pub fn main_with_factory(
    factory: Arc<dyn EngineBackendFactory>,
    plugins: Option<PluginBundle>,
) -> ExitCode {
    let _ = crate::mono_ns();
    match launch(factory, plugins) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::from(app::exit_code(&error))
        }
    }
}

fn launch(
    factory: Arc<dyn EngineBackendFactory>,
    plugins: Option<PluginBundle>,
) -> Result<(), app::RunError> {
    let loaded = load().map_err(app::RunError::Window)?;
    objc2::rc::autoreleasepool(|_| {
        app::run(app::RunConfig {
            factory,
            launch: loaded.launch,
            assets: loaded.assets,
            font: &loaded.font,
            initial_url: loaded.url,
            options: loaded.window,
            plugins,
        })
    })
}

struct Loaded {
    launch: app::Launch,
    assets: PathBuf,
    font: Vec<u8>,
    url: Option<String>,
    window: WindowOptions,
}

fn load() -> anyhow::Result<Loaded> {
    let paths = Paths::from_args()?;
    let font = std::fs::read(&paths.font)
        .with_context(|| format!("failed to read font {}", paths.font.display()))?;
    let script = paths.script.as_ref().context("--js needs a script path")?;
    let source = std::fs::read(script)
        .with_context(|| format!("failed to read script {}", script.display()))?;
    let launch = app::Launch::Script {
        name: script.display().to_string(),
        source,
        modules: script
            .parent()
            .map(|dir| dir.join("app.modules"))
            .filter(|path| path.is_file())
            .map(std::fs::read_to_string)
            .transpose()?
            .map(|text| {
                text.split(',')
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect()
            }),
        bytecode: script.extension().is_some_and(|ext| ext == "bin"),
    };
    Ok(Loaded {
        launch,
        assets: paths.assets,
        font,
        url: paths.url,
        window: paths.window,
    })
}

struct Paths {
    assets: PathBuf,
    font: PathBuf,
    script: Option<PathBuf>,
    url: Option<String>,
    window: WindowOptions,
}

impl Paths {
    fn from_args() -> anyhow::Result<Self> {
        let resources = std::env::current_exe()?
            .parent()
            .and_then(|dir| dir.parent())
            .map(|dir| dir.join("Resources"));
        let resources =
            resources.filter(|dir| dir.join("app.bin").is_file() || dir.join("app.js").is_file());
        let mut assets = resources.as_ref().map_or_else(
            || PathBuf::from("crates/embedder/macos/assets"),
            |dir| dir.join("assets"),
        );
        let mut font = PathBuf::from("/System/Library/Fonts/Supplemental/Arial.ttf");
        let mut script = resources.map(|dir| {
            let bin = dir.join("app.bin");
            if bin.is_file() {
                bin
            } else {
                dir.join("app.js")
            }
        });
        let mut url = None;
        let mut window = WindowOptions::bundled();
        let mut positional = 0u8;
        let mut args = std::env::args().skip(1);
        while let Some(arg) = args.next() {
            if arg == "--js" {
                let Some(path) = args.next() else {
                    anyhow::bail!("--js needs a script path");
                };
                script = Some(PathBuf::from(path));
                continue;
            }
            if arg == "--title" {
                window.title = args.next().context("--title needs a window title")?;
                continue;
            }
            if matches!(
                arg.as_str(),
                "--width" | "--height" | "--min-width" | "--min-height"
            ) {
                window.set_dimension(&arg, args.next())?;
                continue;
            }
            if arg == "--attach" {
                let _ = args.next().context("--attach needs a DevTools target")?;
                continue;
            }
            if arg == "--dump-list" {
                continue;
            }
            if arg == "--url" {
                let Some(value) = args.next() else {
                    anyhow::bail!("--url needs a URL");
                };
                url = app::nonempty_url(&value);
                continue;
            }
            match positional {
                0 => assets = PathBuf::from(arg),
                _ => font = PathBuf::from(arg),
            }
            positional = positional.saturating_add(1);
        }
        window.validate()?;
        Ok(Self {
            assets,
            font,
            script,
            url,
            window,
        })
    }
}
