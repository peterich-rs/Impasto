//! macOS host. `--js <script>` loads source or trusted `.bin` output from `impasto build`.
//! `--url` is the Linking launch URL, written before the script evaluates.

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
#[expect(unsafe_code, reason = "native plugin callbacks and borrowed C strings")]
mod native;
#[expect(unsafe_code, reason = "Core Graphics and ImageIO buffers")]
mod pixels;
mod pointer;
#[expect(unsafe_code, reason = "Core Animation layer and drawable leases")]
mod surface;
mod text_client;
#[expect(unsafe_code, reason = "AppKit and CoreVideo display link callbacks")]
mod vsync;
mod window;

use std::ffi::c_char;
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::Context;
use window::WindowOptions;

pub fn main() -> ExitCode {
    ExitCode::from(exit_status())
}

/// Launches the host on the AppKit main thread and reports its process status.
pub fn exit_status() -> u8 {
    exit_status_with_url_handler(None)
}

#[doc(hidden)]
pub type OpenUrl = extern "C" fn(*const c_char) -> bool;

/// Launches with a native URL interceptor invoked on the AppKit main thread.
pub fn exit_status_with_url_handler(open_url: Option<OpenUrl>) -> u8 {
    exit_status_with_callbacks(open_url, None)
}

#[doc(hidden)]
pub use native::Callbacks;

/// Launches the host with native plugin callbacks on the AppKit main thread.
#[doc(hidden)]
pub fn exit_status_with_callbacks(open_url: Option<OpenUrl>, callbacks: Option<Callbacks>) -> u8 {
    exit_status_with_plugins(open_url, callbacks, None)
}

/// Launches the host with native plugin callbacks and an explicit plugin bundle on the AppKit main thread.
#[doc(hidden)]
pub fn exit_status_with_plugins(
    open_url: Option<OpenUrl>,
    callbacks: Option<Callbacks>,
    plugins: Option<PluginBundle>,
) -> u8 {
    match launch(open_url, callbacks, plugins) {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("{error}");
            app::exit_code(&error)
        }
    }
}

fn launch(
    open_url: Option<OpenUrl>,
    callbacks: Option<Callbacks>,
    plugins: Option<PluginBundle>,
) -> Result<(), app::RunError> {
    let _ = embedder::mono_ns();
    let native = native::NativeConnection::new(open_url, callbacks);
    let loaded = load().map_err(app::RunError::Window)?;
    objc2::rc::autoreleasepool(|_| {
        app::run(app::RunConfig {
            launch: loaded.launch,
            assets: loaded.assets,
            font: &loaded.font,
            dump_list: loaded.dump_list,
            initial_url: loaded.url,
            native,
            options: loaded.window,
            plugins,
        })
    })
}

struct Loaded {
    launch: app::Launch,
    assets: PathBuf,
    font: Vec<u8>,
    dump_list: bool,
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
        dump_list: paths.dump_list,
        url: paths.url,
        window: paths.window,
    })
}

struct Paths {
    assets: PathBuf,
    font: PathBuf,
    script: Option<PathBuf>,
    dump_list: bool,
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
        let mut dump_list = false;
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
                dump_list = true;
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
            dump_list,
            url,
            window,
        })
    }
}

pub use embedder::PluginBundle;
