//! AppKit window. The render thread owns the engine and the session.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI32, AtomicPtr, Ordering};
use std::sync::{Arc, OnceLock, Weak};

use embedder::{
    Boot, BootError, Command, Launch as EmbedderLaunch, Link, NativePtr, Services, SessionError,
    SurfaceTarget,
};
use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, available, define_class, msg_send};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSApplicationDelegate, NSBackingStoreType,
    NSCursor, NSScreen, NSWindow, NSWindowDelegate, NSWindowOcclusionState, NSWindowStyleMask,
    NSWindowTitleVisibility, NSWorkspace,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{
    NSArray, NSDistributedNotificationCenter, NSNotification, NSNotificationSuspensionBehavior,
    NSNumber, NSString, NSURL,
};
use objc2_quartz_core::{CALayer, CAMetalLayer};

use crate::menu;
use crate::surface::MetalSurface;
use crate::vsync::DisplayLink;
use crate::window::WindowOptions;

const FONT_FAMILY: &str = "Sans";

mod accessibility;
mod clipboard;
mod content_view;
mod main_thread;
mod power;
mod settings;
mod window_surface;

use accessibility::{AccessibilityObserver, AccessibilitySubscription};
use clipboard::write_pasteboard;
use content_view::ContentView;
use main_thread::{AppExit, LoopState, dispatch_main_after_cancellable, stop_main, wake_main};
pub(crate) use main_thread::{dispatch_main, on_main};
use settings::current_settings;
use window_surface::{metal_layer, point_scale};

pub(crate) fn nonempty_url(text: &str) -> Option<String> {
    let text = text.trim();
    if text.is_empty() {
        None
    } else {
        Some(text.to_owned())
    }
}

/// Cold-start `openURLs:` that duplicates `--url`. Later opens always post.
fn skip_launch_duplicate(launched: bool, initial: Option<&str>, url: &str) -> bool {
    !launched && initial == Some(url)
}

struct AppDelegateState {
    exit: Arc<AppExit>,
    window: Retained<NSWindow>,
    content_view: Retained<ContentView>,
    ime_view: Arc<AtomicPtr<c_void>>,
    layer: Retained<CAMetalLayer>,
    surface: Cell<Option<embedder::SurfaceId>>,
    vsync: Arc<DisplayLink>,
    link: Arc<Link>,
    /// `--url` at process start. `set_launch_url` does not overwrite this copy.
    initial_url: Option<String>,
    native: RefCell<Option<crate::native::NativeConnection>>,
    compositor: Option<Arc<crate::compositor::Compositor>>,
    accessibility: AccessibilitySubscription,
    power_source: Cell<Option<embedder::PowerSource>>,
    detached: Cell<bool>,
    launched: Cell<bool>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = AppDelegateState]
    struct AppDelegate;

    // SAFETY: AppDelegate is an NSObject created only on the main thread.
    unsafe impl NSObjectProtocol for AppDelegate {}

    // SAFETY: These selectors are the NSApplicationDelegate methods AppKit calls on the main thread.
    unsafe impl NSApplicationDelegate for AppDelegate {
        #[unsafe(method(applicationDidFinishLaunching:))]
        fn did_finish_launching(&self, _notification: &NSNotification) {
            if self.ivars().exit.requested.load(Ordering::Acquire) {
                stop_main(self.mtm());
                return;
            }
            self.ivars().launched.set(true);
            self.finish_launching();
        }

        #[unsafe(method(application:openURLs:))]
        fn application_open_urls(&self, _application: &NSApplication, urls: &NSArray<NSURL>) {
            for index in 0..urls.count() {
                let Some(text) = urls.objectAtIndex(index).absoluteString() else {
                    continue;
                };
                let Some(url) = nonempty_url(&text.to_string()) else {
                    continue;
                };
                if skip_launch_duplicate(
                    self.ivars().launched.get(),
                    self.ivars().initial_url.as_deref(),
                    url.as_str(),
                ) {
                    continue;
                }
                let handler = self.ivars().native.borrow().as_ref().map(crate::native::NativeConnection::url_handler);
                if handler.is_some_and(|open| open(&url)) {
                    continue;
                }
                self.ivars().link.post(Command::LaunchUrl(url));
            }
        }

        #[unsafe(method(applicationWillTerminate:))]
        fn will_terminate(&self, _notification: &NSNotification) {
            self.finish_detach();
        }

        #[unsafe(method(applicationDidChangeScreenParameters:))]
        fn display_parameters_changed(&self, _notification: &NSNotification) {
            self.refresh_display();
        }

        #[unsafe(method(applicationDidBecomeActive:))]
        fn did_become_active(&self, _notification: &NSNotification) {
            self.ivars()
                .link
                .post(Command::Lifecycle(engine::session::Lifecycle::Resumed));
            self.refresh_display();
            self.refresh_power_source();
            self.post_settings();
        }

        #[unsafe(method(applicationWillResignActive:))]
        fn will_resign_active(&self, _notification: &NSNotification) {
            self.ivars()
                .link
                .post(Command::Lifecycle(engine::session::Lifecycle::Inactive));
        }

        #[unsafe(method(applicationDidHide:))]
        fn did_hide(&self, _notification: &NSNotification) {
            self.ivars()
                .link
                .post(Command::Lifecycle(engine::session::Lifecycle::Hidden));
        }


    }

    impl AppDelegate {
        #[unsafe(method(themeChanged:))]
        fn theme_changed(&self, _notification: &NSNotification) {
            self.post_settings();
            self.ivars().accessibility.refresh();
        }

        #[unsafe(method(applicationDidReceiveMemoryWarning:))]
        fn did_receive_memory_warning(&self, _notification: &NSNotification) {
            self.ivars().link.post(Command::MemoryWarning);
        }
    }

    // SAFETY: These selectors are the NSWindowDelegate methods AppKit calls on the main thread.
    unsafe impl NSWindowDelegate for AppDelegate {
        #[unsafe(method(windowWillClose:))]
        fn window_will_close(&self, _notification: &NSNotification) {
            self.begin_detach();
            if self.ivars().exit.host_exited.load(Ordering::Acquire) {
                stop_main(self.mtm());
            }
        }

        #[unsafe(method(windowDidResize:))]
        fn window_did_resize(&self, _notification: &NSNotification) {
            self.post_metrics();
        }

        #[unsafe(method(windowWillEnterFullScreen:))]
        fn window_will_enter_full_screen(&self, _notification: &NSNotification) {
            self.ivars()
                .content_view
                .set_default_titlebar_rect(engine::Rect::ZERO);
            self.post_metrics();
        }

        #[unsafe(method(windowDidEnterFullScreen:))]
        fn window_did_enter_full_screen(&self, _notification: &NSNotification) {
            self.post_metrics();
        }

        #[unsafe(method(windowWillExitFullScreen:))]
        fn window_will_exit_full_screen(&self, _notification: &NSNotification) {
            self.post_metrics();
        }

        #[unsafe(method(windowDidExitFullScreen:))]
        fn window_did_exit_full_screen(&self, _notification: &NSNotification) {
            self.post_metrics();
        }

        #[unsafe(method(windowDidChangeScreen:))]
        fn window_did_change_screen(&self, _notification: &NSNotification) {
            self.refresh_display();
            self.post_metrics();
        }

        #[unsafe(method(windowDidChangeBackingProperties:))]
        fn window_did_change_backing(&self, _notification: &NSNotification) {
            self.post_metrics();
        }

        #[unsafe(method(windowDidBecomeKey:))]
        fn window_did_become_key(&self, _notification: &NSNotification) {
            self.ivars().accessibility.refresh();
            self.ivars().link.post(Command::WindowFocus(true));
        }

        #[unsafe(method(windowDidResignKey:))]
        fn window_did_resign_key(&self, _notification: &NSNotification) {
            self.ivars().link.post(Command::WindowFocus(false));
        }

        #[unsafe(method(windowDidMiniaturize:))]
        fn window_did_miniaturize(&self, _notification: &NSNotification) {
            self.ivars()
                .link
                .post(Command::Lifecycle(engine::session::Lifecycle::Hidden));
        }

        #[unsafe(method(windowDidDeminiaturize:))]
        fn window_did_deminiaturize(&self, _notification: &NSNotification) {
            self.ivars()
                .link
                .post(Command::Lifecycle(engine::session::Lifecycle::Resumed));
        }

        #[unsafe(method(windowDidChangeOcclusionState:))]
        fn window_did_change_occlusion(&self, _notification: &NSNotification) {
            let visible = self
                .ivars()
                .window
                .occlusionState()
                .contains(NSWindowOcclusionState::Visible);
            if visible {
                self.ivars().link.post(Command::Invalidate);
            }
        }
    }
);

impl AppDelegate {
    fn begin_detach(&self) {
        if let Some(compositor) = &self.ivars().compositor {
            compositor.close();
        }
        let state = self.ivars();
        if !state.detached.replace(true) {
            state
                .ime_view
                .store(std::ptr::null_mut(), Ordering::Release);
            if let Some(native) = state.native.borrow_mut().as_mut() {
                native.close_channels();
            }
            state
                .link
                .post(Command::Lifecycle(engine::session::Lifecycle::Detached));
            state.link.request_shutdown();
        }
    }

    fn finish_detach(&self) {
        self.begin_detach();
        let state = self.ivars();
        if let Err(error) = state.link.shutdown_and_join() {
            state.exit.record_error(error);
        }
        let native = state.native.borrow_mut().take();
        drop(native);
    }

    fn new(mtm: MainThreadMarker, state: AppDelegateState) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(state);
        // SAFETY: `init` is NSObject's designated initializer, and the ivars are already installed.
        unsafe { msg_send![super(this), init] }
    }

    fn finish_launching(&self) {
        let window = &self.ivars().window;
        window.makeKeyAndOrderFront(None);
        let app = NSApplication::sharedApplication(self.mtm());
        if available!(macos = 14.0) {
            app.activate();
        } else {
            #[allow(
                deprecated,
                reason = "activateIgnoringOtherApps is the pre-macOS 14 way to become active"
            )]
            app.activateIgnoringOtherApps(true);
        }
        let scale = point_scale(window, self.mtm());
        let layer = Retained::as_ptr(&self.ivars().layer) as *mut c_void;
        let metrics = self.measure_and_update_metrics(scale);
        let surface_id = embedder::SurfaceId::fresh();
        self.ivars().surface.set(Some(surface_id));
        self.ivars()
            .link
            .post(Command::SurfaceReady(SurfaceTarget::new(
                surface_id,
                NativePtr(layer),
                metrics,
            )));
        self.post_settings();
        tracing::info!(target: "impasto::shell", "host ready");
        let _ = std::io::Write::flush(&mut std::io::stdout());
    }

    fn refresh_display(&self) {
        let state = self.ivars();
        let screen = state
            .window
            .screen()
            .or_else(|| NSScreen::mainScreen(self.mtm()));
        let display_id = screen.as_ref().and_then(|screen| {
            let number = screen
                .deviceDescription()
                .objectForKey(&NSString::from_str("NSScreenNumber"))?
                .downcast::<NSNumber>()
                .ok()?;
            Some(number.as_i32())
        });
        let raw_rate = screen.as_ref().and_then(|screen| {
            if available!(macos = 12.0) {
                u32::try_from(screen.maximumFramesPerSecond())
                    .ok()
                    .filter(|&rate| rate > 0)
            } else {
                None
            }
        });
        let effective_rate = raw_rate.map(|rate| {
            if power::is_low_power_mode() {
                rate.min(60)
            } else {
                rate
            }
        });
        state
            .vsync
            .attach_or_update(&state.window, self.mtm(), effective_rate.unwrap_or(60));
        state
            .link
            .post(Command::WindowDisplay(engine::session::WindowDisplay {
                display_id,
                refresh_rate: effective_rate.map(|rate| rate as f32),
                features: Vec::new(),
            }));
    }

    fn refresh_power_source(&self) {
        let current = power::current_power_source();
        let state = self.ivars();
        if state.power_source.replace(Some(current)) != Some(current) {
            state.link.post(Command::PowerSource(current));
        }
    }

    fn post_settings(&self) {
        self.ivars()
            .link
            .post(Command::Settings(current_settings()));
    }
}

struct MacServices {
    exit: Arc<AppExit>,
    shutdown: Arc<OnceLock<Weak<Link>>>,
    platform_views: bool,
    app_display_name: Option<String>,
    font: Arc<[u8]>,
    ime_view: Arc<AtomicPtr<c_void>>,
}

impl MacServices {
    fn request_shutdown(&self) {
        if let Some(link) = self.shutdown.get().and_then(Weak::upgrade) {
            link.request_shutdown();
        } else {
            wake_main(&self.exit);
        }
    }
}

/// Source maps larger than this stay off the panel. The bundle's map is small.
const SOURCE_MAP_CAP: u64 = 512 * 1024;

fn load_source_map(script: &str) -> Option<Arc<String>> {
    let path = Path::new(script).with_extension("js.map");
    let meta = std::fs::metadata(&path).ok()?;
    if meta.len() > SOURCE_MAP_CAP {
        return None;
    }
    std::fs::read_to_string(path).ok().map(Arc::new)
}

impl Services for MacServices {
    fn set_clipboard(&self, text: &str) -> bool {
        write_pasteboard(text)
    }

    fn semantics_include_platform_views(&self) -> bool {
        self.platform_views
    }

    fn app_display_name(&self) -> Option<&str> {
        self.app_display_name.as_deref()
    }

    fn font(&self, family: &str) -> Option<&[u8]> {
        (family == FONT_FAMILY).then_some(&self.font)
    }

    fn shared_font(&self, family: &str) -> Option<Arc<[u8]>> {
        (family == FONT_FAMILY).then(|| Arc::clone(&self.font))
    }

    fn semantics(&self, nodes: &[embedder::ProjectedNode]) {
        let view = Arc::clone(&self.ime_view);
        let nodes = nodes.to_vec();
        on_main(Box::new(move || {
            // SAFETY: the main thread clears the address before dropping the view.
            let Some(view) =
                (unsafe { view.load(Ordering::Acquire).cast::<ContentView>().as_ref() })
            else {
                return;
            };
            view.apply_semantics(&nodes);
        }));
    }

    fn supports_window_drag_regions(&self) -> bool {
        true
    }

    fn window_drag_regions(
        &self,
        _surface: embedder::SurfaceId,
        regions: &[engine::scene::WindowDragRegion],
    ) {
        let view = Arc::clone(&self.ime_view);
        let regions = regions.to_vec();
        on_main(Box::new(move || {
            // SAFETY: the main thread clears the address before dropping the view.
            let Some(view) =
                (unsafe { view.load(Ordering::Acquire).cast::<ContentView>().as_ref() })
            else {
                return;
            };
            view.apply_drag_regions(regions);
        }));
    }

    fn set_cursor(&self, cursor: engine::style::Cursor) {
        use engine::style::Cursor;

        on_main(Box::new(move || {
            let cursor = match cursor {
                Cursor::None => {
                    NSCursor::setHiddenUntilMouseMoves(true);
                    return;
                }
                Cursor::Auto
                | Cursor::Default
                | Cursor::Wait
                | Cursor::Progress
                | Cursor::Help
                | Cursor::ZoomIn
                | Cursor::ZoomOut
                | Cursor::NwseResize
                | Cursor::NeswResize => NSCursor::arrowCursor(),
                Cursor::Pointer => NSCursor::pointingHandCursor(),
                Cursor::Text => NSCursor::IBeamCursor(),
                Cursor::Grab | Cursor::Move => NSCursor::openHandCursor(),
                Cursor::Grabbing => NSCursor::closedHandCursor(),
                Cursor::NotAllowed => NSCursor::operationNotAllowedCursor(),
                Cursor::Crosshair => NSCursor::crosshairCursor(),
                Cursor::ColResize => {
                    if available!(macos = 15.0) {
                        NSCursor::columnResizeCursor()
                    } else {
                        #[allow(deprecated, reason = "system column cursor on macOS 13 and 14")]
                        NSCursor::resizeLeftRightCursor()
                    }
                }
                Cursor::RowResize => {
                    if available!(macos = 15.0) {
                        NSCursor::rowResizeCursor()
                    } else {
                        #[allow(deprecated, reason = "system row cursor on macOS 13 and 14")]
                        NSCursor::resizeUpDownCursor()
                    }
                }
            };
            cursor.set();
        }));
    }

    fn system_font_aliases(&self) -> &'static [(&'static str, &'static [&'static str])] {
        &[
            ("SansCJK", &["Hiragino Sans GB", "PingFang SC"]),
            ("Monospace", &[".SF NS Mono", "SF Mono", "Menlo", "Courier"]),
            ("monospace", &[".SF NS Mono", "SF Mono", "Menlo", "Courier"]),
        ]
    }

    fn apply_ime(&self, update: &engine::session::ImeUpdate) {
        let view = Arc::clone(&self.ime_view);
        let update = update.clone();
        on_main(Box::new(move || {
            // SAFETY: the main thread clears the address before dropping the view.
            let Some(view) =
                (unsafe { view.load(Ordering::Acquire).cast::<ContentView>().as_ref() })
            else {
                return;
            };
            view.apply_ime_update(&update);
        }));
    }

    fn inspect_finished(&self) {
        self.request_shutdown();
    }

    fn request_exit(&self) {
        self.request_shutdown();
    }
}

/// A script session. The shell paints the layer tree that session records.
pub enum Launch {
    Script {
        name: String,
        source: Vec<u8>,
        bytecode: bool,
        modules: Option<Vec<String>>,
    },
}

pub enum RunError {
    Boot(BootError),
    Window(anyhow::Error),
    Dump,
}

impl std::fmt::Display for RunError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Boot(error) => write!(formatter, "{error}"),
            Self::Window(error) => write!(formatter, "{error:#}"),
            Self::Dump => write!(formatter, "frame dump failed"),
        }
    }
}

pub fn exit_code(error: &RunError) -> u8 {
    match error {
        RunError::Boot(error) => error.code(),
        RunError::Window(_) | RunError::Dump => 1,
    }
}

pub struct RunConfig<'a> {
    pub launch: Launch,
    pub assets: PathBuf,
    pub font: &'a [u8],
    pub dump_list: bool,
    pub initial_url: Option<String>,
    pub native: crate::native::NativeConnection,
    pub options: WindowOptions,
    pub plugins: Option<embedder::PluginBundle>,
}

pub fn run(config: RunConfig<'_>) -> Result<(), RunError> {
    let RunConfig {
        launch,
        assets,
        font,
        dump_list,
        initial_url,
        native,
        options,
        plugins,
    } = config;
    let Some(mtm) = MainThreadMarker::new() else {
        return Err(RunError::Window(anyhow::anyhow!(
            "AppKit must start on the main thread"
        )));
    };
    let vsync = Arc::new(DisplayLink::new().map_err(RunError::Window)?);
    let inspect = std::env::var_os("IMPASTO_INSPECT").map(PathBuf::from);
    let dump = std::env::var_os("IMPASTO_DUMP")
        .map(PathBuf::from)
        .or_else(|| inspect.as_ref().map(|dir| dir.join("frame.png")));
    let exit_code = Arc::new(AtomicI32::new(0));
    let exit = Arc::new(AppExit::new());
    let Launch::Script {
        name,
        source,
        bytecode,
        modules,
    } = launch;
    #[cfg(debug_assertions)]
    let development = if bytecode {
        None
    } else {
        development_config().map_err(|error| RunError::Window(error.into()))?
    };
    let devtools_source_map = load_source_map(&name);
    let inspect_dir = inspect.clone();
    let diagnostics = modules
        .as_ref()
        .is_none_or(|enabled| enabled.iter().any(|name| name == "devtools"));
    let trace = std::env::var("IMPASTO_TRACE").as_deref() == Ok("1");
    let factory: embedder::SessionFactory = Box::new(move |open, host| {
        let program = if bytecode {
            // SAFETY: `source` is the app file the host selected. A bytecode
            // launch is `app.bin` written by `impasto build` with this
            // toolchain's `compile`. It is not network input. The envelope
            // does not prove the payload is valid bytecode.
            let trusted = unsafe { javascript::runtime::TrustedBytecode::from_bytes(&source) };
            runtime_js::ScriptProgram::Bytecode(trusted)
        } else {
            runtime_js::ScriptProgram::Source(&source)
        };
        runtime_js::open_script_session(
            program,
            &name,
            open.shaper,
            open.log,
            host,
            runtime_js::ScriptEntryOptions {
                modules: modules.as_deref(),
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
    let embedder_launch =
        if cfg!(debug_assertions) && std::env::var("IMPASTO_DEDICATED_UI").as_deref() == Ok("1") {
            // Keep script callbacks off AppKit's display-link run loop for scheduling experiments.
            EmbedderLaunch::Session(factory)
        } else {
            // SAFETY: The factory keeps the shaper, VM and log callback in the JS session.
            unsafe { EmbedderLaunch::migrating(factory) }
        };
    let dump_for_surface = dump;
    let exit_for_surface = Arc::clone(&exit_code);
    let ime_view = Arc::new(AtomicPtr::new(std::ptr::null_mut()));
    let decoder = Arc::new(PngDecoder { directory: assets });
    let launch_url = engine::session::shared(initial_url.clone());
    let devtools = diagnostics.then(|| Arc::new(embedder::DiagnosticsStore::new()));
    let compositor = native.compositor();
    let render_compositor = compositor.clone();
    let shutdown_slot = Arc::new(OnceLock::new());
    let pipeline_cache_dir = std::env::var_os("IMPASTO_PIPELINE_CACHE_DIR")
        .map(PathBuf::from)
        .or_else(|| {
            let caches =
                sandbox_directory(objc2_foundation::NSSearchPathDirectory::CachesDirectory)?;
            let scope = std::env::var("IMPASTO_DEV_APP_ID")
                .ok()
                .filter(|id| !id.is_empty())
                .or_else(|| crate::window::bundled_app_name().filter(|display| !display.is_empty()))
                .unwrap_or_else(|| "default".to_string())
                .replace(['/', '\\'], "_");
            Some(caches.join("Impasto").join(scope).join("pipeline-cache"))
        });
    let boot = Boot {
        font_family: FONT_FAMILY.to_string(),
        launch: embedder_launch,
        services: Box::new(MacServices {
            exit: Arc::clone(&exit),
            shutdown: Arc::clone(&shutdown_slot),
            platform_views: compositor.is_some(),
            app_display_name: crate::window::bundled_app_name(),
            font: Arc::from(font),
            ime_view: Arc::clone(&ime_view),
        }),
        vsync: Arc::clone(&vsync) as Arc<dyn embedder::Vsync>,
        decoder,
        modules: Vec::new(),
        plugins,
        plugin_services: embedder::PluginServices {
            initial_lifecycle: Default::default(),
            native_channel: native.channel(),
            native_events: native.events(),
            paths: embedder::AppPaths::new(
                sandbox_directory(objc2_foundation::NSSearchPathDirectory::DocumentDirectory),
                sandbox_directory(objc2_foundation::NSSearchPathDirectory::CachesDirectory),
                Some(std::env::temp_dir()),
            )
            .with_data_dir(sandbox_directory(
                objc2_foundation::NSSearchPathDirectory::ApplicationSupportDirectory,
            ))
            .with_downloads_dir(sandbox_directory(
                objc2_foundation::NSSearchPathDirectory::DownloadsDirectory,
            )),
        },
        platform_runner: Some(embedder::PlatformTaskRunner::new_cancellable(
            Arc::new(dispatch_main),
            dispatch_main_after_cancellable,
            || MainThreadMarker::new().is_some(),
        )),
        launch_url: Arc::clone(&launch_url),
        open_raster: Box::new(move |fonts| {
            let mut raster = raster::Rasterizer::create(raster::RasterOptions::default(), fonts)?;
            if let Some(directory) = &pipeline_cache_dir {
                // SAFETY: `pipeline_cache_dir` is derived from macOS CachesDirectory (or explicit
                // test override `IMPASTO_PIPELINE_CACHE_DIR`) scoped to this app.
                unsafe {
                    raster.set_pipeline_cache_directory(directory.clone());
                }
            }
            if let Err(status) = raster.init_gpu() {
                tracing::warn!(target: "impasto::gpu", ?status, "eager Metal context init failed; deferring to surface attach");
            }
            Ok(raster)
        }),
        open_surface: Box::new(move |raster, target| {
            Ok(Box::new(MetalSurface::open(
                raster,
                target,
                dump_for_surface.clone(),
                render_compositor.clone(),
                Arc::clone(&exit_for_surface),
            )?))
        }),
        dump_list,
        inspect,
        devtools,
        devtools_source_map,
        inspect_dir,
        log_dir: log_directory(),
        config: embedder::HostConfig::from_lookup(|key| std::env::var_os(key)),
    };
    let worker_pool = embedder::WorkerPool::new().map_err(startup_failure)?;
    let link = Arc::new(
        embedder::start_async_with_exit(worker_pool, move || Ok(boot), |_| {}, {
            let exit = Arc::clone(&exit);
            move |result| {
                if let Err(error) = result {
                    exit.record_error(error);
                }
                exit.host_exited.store(true, Ordering::Release);
                wake_main(&exit);
            }
        })
        .map_err(startup_failure)?,
    );
    let _ = shutdown_slot.set(Arc::downgrade(&link));
    if std::env::var("IMPASTO_INPUT_STDIN").as_deref() == Ok("1") {
        crate::input_replay::spawn(link.poster());
    }

    #[cfg(debug_assertions)]
    let _development = match development
        .map(|(dev, id, socket)| {
            embedder::dev_channel::Server::connect_unix(dev, link.poster(), id, socket)
        })
        .transpose()
    {
        Ok(development) => development,
        Err(error) => {
            let mut native = native;
            native.close_channels();
            let _ = link.shutdown_and_join();
            return Err(RunError::Window(error.into()));
        }
    };

    let app = NSApplication::sharedApplication(mtm);
    let _ = app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
    menu::install(&app, mtm, &options.title);
    let frame = CGRect::new(
        CGPoint::new(0.0, 0.0),
        CGSize::new(options.width, options.height),
    );
    // SAFETY: the style is titled, closable, miniaturizable, resizable, and full-size content view, with buffered backing.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            frame,
            NSWindowStyleMask::Titled
                | NSWindowStyleMask::Closable
                | NSWindowStyleMask::Miniaturizable
                | NSWindowStyleMask::Resizable
                | NSWindowStyleMask::FullSizeContentView,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    window.setTitle(&NSString::from_str(&options.title));
    window.setTitlebarAppearsTransparent(true);
    window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
    window.setMovableByWindowBackground(false);
    window.setContentMinSize(CGSize::new(
        options.min_width.unwrap_or(0.0),
        options.min_height.unwrap_or(0.0),
    ));
    window.center();
    if let Some(name) = &options.autosave_name {
        let name = NSString::from_str(name);
        let _ = window.setFrameAutosaveName(&name);
        let _ = window.setFrameUsingName(&name);
        if options.size_overridden {
            window.setContentSize(frame.size);
        }
    }
    window.setAcceptsMouseMovedEvents(true);
    // SAFETY: `AppDelegateState` keeps this window retained until the process leaves `run`.
    unsafe { window.setReleasedWhenClosed(false) };

    let scale = point_scale(&window, mtm);
    let layer = metal_layer(frame, scale);

    let view = ContentView::new(mtm, frame, link.poster());
    ime_view.store(Retained::as_ptr(&view).cast_mut().cast(), Ordering::Release);
    view.setWantsLayer(true);
    let backing: &CALayer = layer.as_ref();
    view.setLayer(Some(backing));
    window.setContentView(Some(&*view));
    if let Some(compositor) = &compositor {
        compositor.attach(link.poster());
    }
    native.attach_window(link.poster());
    native.window_ready(Retained::as_ptr(&view).cast_mut().cast());

    let accessibility = view.accessibility();
    let delegate = AppDelegate::new(
        mtm,
        AppDelegateState {
            exit: Arc::clone(&exit),
            window,
            content_view: view,
            ime_view,
            layer,
            surface: Cell::new(None),
            vsync,
            link,
            initial_url,
            native: RefCell::new(Some(native)),
            compositor,
            accessibility,
            power_source: Cell::new(None),
            detached: Cell::new(false),
            launched: Cell::new(false),
        },
    );
    delegate
        .ivars()
        .window
        .setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    delegate.refresh_display();
    delegate.refresh_power_source();
    watch_appearance(&delegate);
    let power_observer = {
        let delegate = Retained::clone(&delegate);
        power::PowerObserver::watch(move || {
            delegate.refresh_power_source();
            delegate.refresh_display();
        })
    };
    let accessibility = AccessibilityObserver::watch(delegate.ivars().accessibility.clone());
    delegate.ivars().accessibility.refresh();
    if !exit.requested.load(Ordering::Acquire) {
        exit.loop_state
            .store(LoopState::Running as u8, Ordering::Release);
        app.run();
    }
    exit.loop_state
        .store(LoopState::Finished as u8, Ordering::Release);
    accessibility.unwatch();
    drop(power_observer);
    unwatch_appearance(&delegate);
    delegate.ivars().window.setDelegate(None);
    app.setDelegate(None);
    delegate.finish_detach();
    if let Some(error) = exit
        .error
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .take()
    {
        return Err(startup_failure(error));
    }
    if exit_code.load(Ordering::SeqCst) != 0 {
        return Err(RunError::Dump);
    }
    Ok(())
}

fn log_directory() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    let dir = PathBuf::from(home).join("Library/Logs/impasto");
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

fn startup_failure(error: BootError) -> RunError {
    if let Some(dir) = log_directory() {
        let _ = std::fs::write(dir.join("last-startup-error.log"), format!("{error}\n"));
    }
    RunError::Boot(error)
}

#[cfg(debug_assertions)]
fn development_config()
-> std::io::Result<Option<(Arc<embedder::dev_channel::Development>, String, PathBuf)>> {
    let (Ok(token), Ok(id), Some(socket)) = (
        std::env::var("IMPASTO_DEV_SESSION"),
        std::env::var("IMPASTO_DEV_APP_ID"),
        std::env::var_os("IMPASTO_DEV_SOCKET"),
    ) else {
        return Ok(None);
    };
    let caches = sandbox_directory(objc2_foundation::NSSearchPathDirectory::CachesDirectory)
        .ok_or_else(|| std::io::Error::other("development caches are unavailable"))?;
    let app_caches = caches.join("Impasto").join(id.replace(['/', '\\'], "_"));
    let dev = embedder::dev_channel::prepare(
        token,
        &app_caches,
        embedder::dev_channel::Logging {
            terminal: true,
            verbose: std::env::var("IMPASTO_DEV_VERBOSE").as_deref() == Ok("1"),
        },
    )?;
    Ok(Some((dev, id, PathBuf::from(socket))))
}

fn watch_appearance(delegate: &AppDelegate) {
    let name = NSString::from_str("AppleInterfaceThemeChangedNotification");
    // SAFETY: the selector is `themeChanged:` on AppDelegate, and the notification name is a constant.
    unsafe {
        NSDistributedNotificationCenter::defaultCenter()
            .addObserver_selector_name_object_suspensionBehavior(
                delegate,
                objc2::sel!(themeChanged:),
                Some(&name),
                None,
                NSNotificationSuspensionBehavior::DeliverImmediately,
            );
        NSWorkspace::sharedWorkspace()
            .notificationCenter()
            .addObserver_selector_name_object(
                delegate,
                objc2::sel!(themeChanged:),
                Some(objc2_app_kit::NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification),
                None,
            );
    }
}

fn unwatch_appearance(delegate: &AppDelegate) {
    // SAFETY: delegate is the observer registered by watch_appearance and is still live.
    unsafe {
        NSDistributedNotificationCenter::defaultCenter().removeObserver(delegate);
        NSWorkspace::sharedWorkspace()
            .notificationCenter()
            .removeObserver(delegate);
    }
}

struct PngDecoder {
    directory: PathBuf,
}

impl embedder::ImageDecoder for PngDecoder {
    fn read_packaged_asset(&self, relative: &str, limit: usize) -> Result<Arc<[u8]>, String> {
        embedder::read_packaged_file(&self.directory, relative, limit)
    }

    fn decode(&self, source: &str) -> Result<embedder::ImageHandle, embedder::ImageError> {
        self.decode_at(source, 1)
    }

    fn decode_at(
        &self,
        source: &str,
        scale_bucket: u8,
    ) -> Result<embedder::ImageHandle, embedder::ImageError> {
        self.decode_sized(source, scale_bucket, None)
    }

    fn decode_sized(
        &self,
        source: &str,
        scale_bucket: u8,
        target: Option<embedder::DecodeTarget>,
    ) -> Result<embedder::ImageHandle, embedder::ImageError> {
        let Some(path) = crate::assets::resolve_asset_path(&self.directory, source, scale_bucket)
        else {
            return Err(embedder::ImageError::Missing);
        };
        let rgba = crate::pixels::load_rgba_png(&path, target)?;
        Ok(image_handle(source, rgba))
    }

    fn decode_bytes(
        &self,
        source: &str,
        bytes: &[u8],
    ) -> Result<embedder::ImageHandle, embedder::ImageError> {
        self.decode_bytes_sized(source, bytes, None)
    }

    fn decode_bytes_sized(
        &self,
        source: &str,
        bytes: &[u8],
        target: Option<embedder::DecodeTarget>,
    ) -> Result<embedder::ImageHandle, embedder::ImageError> {
        let rgba = crate::pixels::load_rgba_bytes(bytes, target)?;
        Ok(image_handle(source, rgba))
    }

    fn load_asset_bytes(
        &self,
        source: &str,
        scale_bucket: u8,
    ) -> Option<Result<Arc<[u8]>, embedder::ImageError>> {
        let path = crate::assets::resolve_asset_path(&self.directory, source, scale_bucket)?;
        Some(
            std::fs::read(&path)
                .map(Arc::from)
                .map_err(|error| embedder::ImageError::Failed(error.to_string())),
        )
    }
}

fn image_handle(source: &str, rgba: crate::pixels::Rgba) -> embedder::ImageHandle {
    embedder::ImageHandle {
        geometry: Default::default(),
        source: Arc::from(source),
        generation: 0,
        size: [rgba.width, rgba.height],
        original_size: [rgba.original_width, rgba.original_height],
        animated: false,
        pixels: Arc::from(rgba.pixels),
        gpu: None,
    }
}

#[cfg(test)]
mod tests;

fn sandbox_directory(directory: objc2_foundation::NSSearchPathDirectory) -> Option<PathBuf> {
    use objc2_foundation::{NSFileManager, NSSearchPathDomainMask};
    let url = NSFileManager::defaultManager()
        .URLForDirectory_inDomain_appropriateForURL_create_error(
            directory,
            NSSearchPathDomainMask::UserDomainMask,
            None,
            true,
        )
        .ok()?;
    url.path().map(|path| PathBuf::from(path.to_string()))
}
