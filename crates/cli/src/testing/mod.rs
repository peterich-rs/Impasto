//! Drives application tests in isolated QuickJS UI sessions.

use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result, bail};
use impasto::session::{
    AssetReader, BackGesture, Delivery, FrameTime, FrameTrace, HostFuture, ImageErrorCode,
    ImageLoadStatus, ImeUpdate, InputEvent, Insets, IoEvent, Method, MethodExec, Metrics, Module,
    ModuleConfig, ModuleExports, ModuleRegistry, PluginResult, PluginValue, ScriptExecution,
    Session, Settle, TextInputAction, Work,
};
use impasto::ui::{
    input::{Button, Buttons, Phase, PointerEvent, PointerKind},
    semantics::{SemanticsRole, SemanticsUpdate},
    text::MonoShaper,
};
use javascript::session::JsSession;

#[cfg(feature = "headless-gpu")]
mod snapshots;

#[cfg(all(test, feature = "cli"))]
pub(crate) mod gallery_gpu;

/// Where a test may compare rendered output with checked-in PNGs.
#[derive(Debug, Clone)]
pub struct SnapshotOptions {
    /// Directory specific to this entry.
    pub root: PathBuf,
    /// Save actual pixels as the new reference.
    pub update: bool,
}

#[cfg(feature = "cli")]
const TEST_MODULE: &str = "impasto:test";
const DRIVER_MODULE: &str = "impasto:test/driver";

/// Configure in-memory test imports for the linker.
#[cfg(feature = "cli")]
pub fn install(options: &mut javascript::bundler::BundleOptions) {
    options
        .virtual_modules
        .insert(TEST_MODULE.to_owned(), include_str!("test.js").to_owned());
    options.externals.insert(DRIVER_MODULE.to_owned());
}

/// Exposes text fixtures relative to one test entry inside the project root.
///
/// # Errors
///
/// Reports an invalid project root or an entry without a parent directory.
pub fn fixture_module(root: &Path, entry: &Path) -> Result<Module> {
    let root = root.canonicalize()?;
    let base = entry
        .parent()
        .context("test entry has no directory")?
        .to_owned();
    Ok(Module {
        name: "ImpastoTestFixtures",
        specifier: "impasto:test/fixtures",
        methods: vec![Method::sync("readText", move |args| {
            let Some(PluginValue::Str(name)) = args.first() else {
                return Err("readText requires a relative fixture path".to_owned());
            };
            let path = base
                .join(name)
                .canonicalize()
                .map_err(|error| error.to_string())?;
            if Path::new(name).is_absolute() || !path.starts_with(&root) {
                return Err("test fixture must be inside the project".to_owned());
            }
            fs::read_to_string(path)
                .map(PluginValue::Str)
                .map_err(|error| error.to_string())
        })],
        exports: ModuleExports::default(),
    })
}

/// Test cases and accumulated work reported by an isolated session.
#[derive(Debug, Default)]
pub struct Report {
    /// Number of registered cases that ran to completion.
    pub passed: usize,
    /// Work performed in the frames driven by the test.
    pub frames: FrameTrace,
}

/// Formats the result consistently for the CLI and application-linked test hosts.
pub fn format_report(path: &Path, report: &Report, trace: bool) -> String {
    let mut text = format!("{} ({} tests)", path.display(), report.passed);
    if trace {
        use std::fmt::Write as _;
        let frame = &report.frames;
        let _ = write!(
            text,
            "\n  created_nodes={} ffi_calls={} ffi_batches={} style_resolves={} repaint_boundaries_dirtied={} updates={} sets={} layout_passes={} text_shapings={} pointers={} edits={}",
            frame.nodes_created,
            frame.ffi_calls,
            frame.ffi_batches,
            frame.style_resolves,
            frame.repaint_boundaries_dirtied,
            frame.updates,
            frame.sets,
            frame.layout_passes,
            frame.text_shaped,
            frame.pointers,
            frame.edits,
        );
    }
    text
}

/// Run a linked test or application smoke test with optional native modules.
///
/// # Errors
///
/// Returns a script fault, assertion failure, or an error if a test stalls.
pub fn run(
    code: &str,
    name: &str,
    modules: Vec<Module>,
    snapshots: Option<SnapshotOptions>,
) -> Result<Report> {
    run_with_assets(code, name, modules, snapshots, None)
}

/// Run an application test with its packaged asset directory.
///
/// # Errors
/// Returns the same script or driver failures as [run].
pub fn run_with_assets(
    code: &str,
    name: &str,
    modules: Vec<Module>,
    snapshots: Option<SnapshotOptions>,
    assets: Option<PathBuf>,
) -> Result<Report> {
    run_filtered(code, name, modules, snapshots, assets, None)
}

/// Run a test entry and select case names containing the supplied substring.
///
/// # Errors
/// Returns the same script or driver failures as [run].
pub fn run_filtered(
    code: &str,
    name: &str,
    modules: Vec<Module>,
    snapshots: Option<SnapshotOptions>,
    assets: Option<PathBuf>,
    filter: Option<String>,
) -> Result<Report> {
    run_filtered_with_modules(
        code,
        name,
        move |_| Ok::<_, std::convert::Infallible>(modules),
        snapshots,
        assets,
        filter,
    )
}

/// Run a test entry whose native modules are constructed against a live
/// headless [`impasto::Runtime`]. The runtime closes automatically on teardown
/// so blocking tasks observe cooperative cancellation.
///
/// # Errors
/// Returns module construction, script, or driver failures.
pub fn run_filtered_with_modules<F, E>(
    code: &str,
    name: &str,
    build_modules: F,
    snapshots: Option<SnapshotOptions>,
    assets: Option<PathBuf>,
    filter: Option<String>,
) -> Result<Report>
where
    F: FnOnce(&impasto::Runtime) -> std::result::Result<Vec<Module>, E>,
    E: std::fmt::Display,
{
    #[cfg(not(feature = "headless-gpu"))]
    if snapshots.is_some() {
        bail!("GPU snapshots require the headless-gpu feature");
    }
    let (actions, pending) = mpsc::channel();
    let io = actions.clone();
    let routed = actions.clone();
    let (_runtime, methods) = TestExecutor::new()?;
    let plugin_runtime = impasto::Runtime::new(methods.clone());
    struct CloseOnDrop(impasto::Runtime);
    impl Drop for CloseOnDrop {
        fn drop(&mut self) {
            self.0.close();
        }
    }
    let _close_plugins = CloseOnDrop(plugin_runtime.clone());
    let mut modules = build_modules(&plugin_runtime).map_err(|error| anyhow::anyhow!("{error}"))?;
    let report = actions.clone();
    modules.push(Module {
        name: "ImpastoTestDriver",
        specifier: DRIVER_MODULE,
        methods: vec![
            Method::sync("filter", move |_| {
                Ok(filter.clone().map_or(PluginValue::Null, PluginValue::Str))
            }),
            Method::sync("report", move |args| {
                let event = Command::Report {
                    kind: text(args, 0)?.to_owned(),
                    value: text(args, 1).unwrap_or_default().to_owned(),
                };
                report.send(event).map_err(|error| error.to_string())?;
                Ok(PluginValue::Null)
            }),
            Method::promise("command", move |args, settle, _| {
                let _ = actions.send(Command::Request {
                    args: args.to_vec(),
                    settle,
                });
            }),
        ],
        exports: ModuleExports::default(),
    });
    let asset_reader: Option<AssetReader> = assets.map(|assets| {
        Arc::new(move |name: &str, limit: usize| {
            let root = assets.canonicalize().map_err(|error| error.to_string())?;
            let path = root
                .join(name)
                .canonicalize()
                .map_err(|error| error.to_string())?;
            if !path.starts_with(&root) || !path.is_file() {
                return Err("asset is outside the package".to_owned());
            }
            let file = fs::File::open(path).map_err(|error| error.to_string())?;
            let length = file.metadata().map_err(|error| error.to_string())?.len();
            let length = usize::try_from(length).map_err(|error| error.to_string())?;
            impasto::session::read_asset_bytes(file, length, limit)
        }) as AssetReader
    });
    let transport_started = Instant::now();
    let config = ModuleConfig {
        asset_reader,
        platform_view_capabilities: None,
        registry: ModuleRegistry::new(modules).into(),
        script_execution: ScriptExecution::HeadlessTest,
        // Test frames can jump ahead to JavaScript timers while native work runs on real threads.
        transport_clock: Some(Arc::new(move || {
            i64::try_from(transport_started.elapsed().as_millis()).unwrap_or(i64::MAX)
        })),
        exec: Arc::new(methods),
        post_delivery: Some(Arc::new(move |delivery| {
            let _ = routed.send(Command::Delivery(delivery));
        })),
        settle: Arc::new(move |token| {
            let io = io.clone();
            Settle::new(move |result| {
                let flush = !IN_CONTROL_SETTLE.get();
                let _ = io.send(Command::Event {
                    event: IoEvent::Plugin { token, result },
                    flush,
                });
            })
        }),
    };
    let log = Box::new(|level, line: &str| {
        if level >= 3 {
            eprintln!("{line}");
        }
    });
    #[cfg(feature = "headless-gpu")]
    let snapshots = snapshots.map(snapshots::Snapshots::new);
    #[cfg(feature = "headless-gpu")]
    let mut session = if let Some(snapshots) = &snapshots {
        JsSession::open_with(
            code,
            name,
            impasto::raster::SkiaShaper::new(snapshots.fonts.clone()),
            log,
            config,
        )?
    } else {
        JsSession::open_with(code, name, MonoShaper::default(), log, config)?
    };
    #[cfg(not(feature = "headless-gpu"))]
    let mut session = JsSession::open_with(code, name, MonoShaper::default(), log, config)?;
    let viewport = Metrics::new(360., 640., 2.);
    session.metrics(&viewport);
    session.set_counters(true);
    let mut driver = Driver {
        session,
        now: 0.,
        presented: 0.,
        virtual_clock: false,
        again: false,
        clipboard: None,
        ime_client: None,
        frames: FrameTrace::default(),
        #[cfg(feature = "headless-gpu")]
        snapshots,
        #[cfg(feature = "headless-gpu")]
        viewport: (
            f64::from(viewport.width),
            f64::from(viewport.height),
            f64::from(viewport.device_pixel_ratio),
        ),
    };
    let mut registered = false;
    let mut report = Report::default();
    let mut current = String::new();
    let mut trace = FrameTrace::default();
    let limit = Duration::from_secs(10);
    let mut case_started = Instant::now();
    driver.frame(0.)?;
    let mut smoke_frames = 0;
    loop {
        let remaining = limit.saturating_sub(case_started.elapsed());
        if remaining.is_zero() {
            bail!("{current}: test timed out");
        }
        let command = match pending.try_recv() {
            Ok(command) => command,
            Err(_) if !registered && smoke_frames < 4 => {
                smoke_frames += 1;
                driver.frame(16.)?;
                continue;
            }
            Err(_) if !registered => break,
            Err(_) => {
                if !driver.virtual_clock && driver.again {
                    driver.frame(16.).with_context(|| current.clone())?;
                    continue;
                }
                let next = (!driver.virtual_clock)
                    .then(|| driver.session.next_wake_ms())
                    .flatten();
                if let Some(deadline) = next {
                    driver
                        .frame((deadline - driver.now).max(0.))
                        .with_context(|| current.clone())?;
                    continue;
                }
                match pending.recv_timeout(remaining) {
                    Ok(command) => command,
                    Err(mpsc::RecvTimeoutError::Timeout) => bail!("{current}: test timed out"),
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        bail!("{current}: test driver disconnected")
                    }
                }
            }
        };
        match command {
            Command::Report { kind, value } => match kind.as_str() {
                "start" => registered = true,
                "case" => {
                    current = value;
                    case_started = Instant::now();
                }
                "pass" => report.passed += 1,
                "done" => break,
                "fail" => bail!("{current}: {value}"),
                _ => bail!("invalid test event {kind}"),
            },
            Command::Request { args, settle } => {
                let cmd = text(&args, 0).ok();
                let is_control = matches!(
                    cmd,
                    Some("frames" | "clockAdvance" | "clockInstall" | "traceReset" | "traceRead")
                );
                let result = match cmd {
                    Some("traceReset") => {
                        trace = driver.frames;
                        Ok(PluginValue::Null)
                    }
                    Some("traceRead") => Ok(trace_values(&driver.frames, &trace)),
                    _ => driver.command(&args),
                };
                struct ResetControl;
                impl Drop for ResetControl {
                    fn drop(&mut self) {
                        IN_CONTROL_SETTLE.set(false);
                    }
                }
                let _reset = if is_control {
                    IN_CONTROL_SETTLE.set(true);
                    Some(ResetControl)
                } else {
                    None
                };
                settle.send(match result {
                    Ok(value) => PluginResult::Done(value),
                    Err(message) => PluginResult::Failed { message },
                });
            }
            Command::Event { event, flush } => {
                driver.session.io_event(event);
                if flush {
                    driver.flush_delivery().with_context(|| current.clone())?;
                }
            }
            Command::Delivery(delivery) => {
                driver.session.io_delivery(delivery);
                driver.flush_delivery().with_context(|| current.clone())?;
            }
        }
    }
    report.frames = driver.frames;
    Ok(report)
}

struct TestExecutor(Option<tokio::runtime::Runtime>);

impl TestExecutor {
    fn new() -> Result<(Self, AsyncMethods)> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()?;
        let methods = AsyncMethods(runtime.handle().clone());
        Ok((Self(Some(runtime)), methods))
    }
}

impl Drop for TestExecutor {
    fn drop(&mut self) {
        if let Some(runtime) = self.0.take() {
            runtime.shutdown_background();
        }
    }
}

#[derive(Clone)]
struct AsyncMethods(tokio::runtime::Handle);

impl impasto::RuntimeBackend for AsyncMethods {
    fn spawn(&self, task: impasto::FutureTask) {
        drop(self.0.spawn(task));
    }

    fn spawn_blocking(&self, task: impasto::BlockingTask) {
        drop(self.0.spawn_blocking(task));
    }

    fn spawn_main(&self, task: impasto::BlockingTask) {
        drop(self.0.spawn_blocking(task));
    }
}

impl MethodExec for AsyncMethods {
    fn spawn(&self, task: HostFuture) {
        drop(self.0.spawn(task));
    }

    fn worker(&self, settle: Settle, work: Work) {
        drop(self.0.spawn_blocking(move || settle.send(work())));
    }

    fn main_thread(&self, settle: Settle, work: Work) {
        settle.send(work());
    }

    fn now(&self, settle: Settle, result: PluginResult) {
        settle.send(result);
    }
}

thread_local! {
    static IN_CONTROL_SETTLE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

enum Command {
    Event {
        event: IoEvent,
        flush: bool,
    },
    Delivery(Delivery),
    Report {
        kind: String,
        value: String,
    },
    Request {
        args: Vec<PluginValue>,
        settle: Settle,
    },
}

struct Driver {
    session: JsSession,
    now: f64,
    presented: f64,
    virtual_clock: bool,
    again: bool,
    clipboard: Option<String>,
    ime_client: Option<u64>,
    frames: FrameTrace,
    #[cfg(feature = "headless-gpu")]
    snapshots: Option<snapshots::Snapshots>,
    #[cfg(feature = "headless-gpu")]
    viewport: (f64, f64, f64),
}

fn text(args: &[PluginValue], index: usize) -> Result<&str, String> {
    match args.get(index) {
        Some(PluginValue::Str(value)) => Ok(value),
        _ => Err(format!("argument {} must be a string", index + 1)),
    }
}

fn number(args: &[PluginValue], index: usize) -> Result<f64, String> {
    match args.get(index) {
        Some(PluginValue::F64(value)) if value.is_finite() => Ok(*value),
        _ => Err(format!("argument {} must be a finite number", index + 1)),
    }
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "accepts only integral nonnegative JavaScript safe integers"
)]
fn unsigned(args: &[PluginValue], index: usize) -> Result<u64, String> {
    let value = number(args, index)?;
    if !(0.0..9_007_199_254_740_992.0).contains(&value) || value.fract() != 0.0 {
        return Err(format!(
            "argument {} must be a nonnegative safe integer",
            index + 1
        ));
    }
    Ok(value as u64)
}

fn image_load_status(args: &[PluginValue]) -> Result<ImageLoadStatus, String> {
    match text(args, 2)? {
        "loaded" => {
            let dimension = |index| {
                u32::try_from(unsigned(args, index)?)
                    .map_err(|_| "image dimension must fit u32".to_owned())
            };
            Ok(ImageLoadStatus::Loaded {
                width: dimension(3)?,
                height: dimension(4)?,
            })
        }
        "missing" => Ok(ImageLoadStatus::Missing),
        "failed" => {
            use ImageErrorCode as Code;
            let code = match text(args, 3)? {
                "missing" => Code::Missing,
                "network" => Code::Network,
                "decode" => Code::Decode,
                "too-large" => Code::TooLarge,
                "unsupported" => Code::Unsupported,
                "unauthorized" => Code::Unauthorized,
                "cancelled" => Code::Cancelled,
                "provider" => Code::Provider,
                code => return Err(format!("unknown image error code {code}")),
            };
            let message = match args.get(4) {
                None | Some(PluginValue::Null) => code.as_str(),
                _ => text(args, 4)?,
            };
            Ok(ImageLoadStatus::Failed {
                code,
                message: message.to_owned(),
            })
        }
        status => Err(format!("unknown image status {status}")),
    }
}

impl Driver {
    fn flush_delivery(&mut self) -> Result<()> {
        self.frame(if self.virtual_clock { 0. } else { 16. })
    }

    fn frame(&mut self, interval: f64) -> Result<()> {
        self.now += interval;
        let time = if self.virtual_clock {
            FrameTime {
                interval_ms: interval,
                ..FrameTime::at(self.now)
            }
        } else {
            FrameTime::at(self.now)
        };
        let frame = self.session.frame(time);
        match frame.ime {
            Some(ImeUpdate::Show(state) | ImeUpdate::Update(state)) => {
                self.ime_client = Some(state.client);
            }
            Some(ImeUpdate::Hide) => self.ime_client = None,
            None => {}
        }
        for source in self.session.take_image_prefetches() {
            self.session.image_prefetch_done(Arc::from(source), Ok(()));
        }
        let _ = self.session.take_image_prefetch_cancels();
        for scope in self.session.take_image_cache_clears() {
            self.session.image_cache_cleared(scope);
        }
        if let Some(text) = frame.clipboard {
            self.clipboard = Some(text);
        }
        self.presented = time.target_ms;
        self.again = frame.again;
        #[cfg(feature = "headless-gpu")]
        if let Some(snapshots) = &mut self.snapshots
            && let Some(layers) = frame.layers
        {
            snapshots.layers = Some(layers);
        }
        let next = frame.phases.unwrap_or_default().trace;
        self.frames.nodes_created += next.nodes_created;
        self.frames.ffi_batches += next.ffi_batches;
        self.frames.ffi_calls += next.ffi_calls;
        self.frames.style_resolves += next.style_resolves;
        self.frames.repaint_boundaries_dirtied += next.repaint_boundaries_dirtied;
        self.frames.updates += next.updates;
        self.frames.sets += next.sets;
        self.frames.layout_passes += next.layout_passes;
        self.frames.text_shaped += next.text_shaped;
        self.frames.pointers += next.pointers;
        self.frames.edits += next.edits;
        if let Some(error) = self.session.take_script_error()
            && error != impasto::ui::Error::NoRoot.to_string()
        {
            bail!("{error}");
        }
        if let Some(fault) = self
            .session
            .take_faults()
            .into_iter()
            .find(|fault| fault.message != impasto::ui::Error::NoRoot.to_string())
        {
            bail!("{}: {}\n{}", fault.source, fault.message, fault.stack);
        }
        Ok(())
    }

    #[expect(
        clippy::cast_possible_truncation,
        reason = "pointer and IME arguments use the engine's platform types"
    )]
    fn command(&mut self, args: &[PluginValue]) -> Result<PluginValue, String> {
        match text(args, 0)? {
            "clockInstall" => {
                self.now = self.presented;
                self.virtual_clock = true;
            }
            "clockReset" => self.virtual_clock = false,
            "clockAdvance" => {
                let delta = number(args, 1)?;
                let target = self.now + delta;
                if !self.virtual_clock || !delta.is_finite() || delta < 0. || !target.is_finite() {
                    return Err("clock.advance requires an installed clock and a finite non-negative duration".to_owned());
                }
                let limit = Instant::now() + Duration::from_secs(10);
                while let Some(deadline) = self
                    .session
                    .next_wake_ms()
                    .filter(|deadline| *deadline <= target)
                {
                    if Instant::now() >= limit {
                        return Err("virtual clock advance timed out".to_owned());
                    }
                    self.frame((deadline - self.now).max(0.))
                        .map_err(|error| error.to_string())?;
                }
                self.frame(target - self.now)
                    .map_err(|error| error.to_string())?;
            }
            "frames" => {
                let count = number(args, 1)?;
                let step = number(args, 2)?;
                if !(1. ..=600.).contains(&count)
                    || count.fract() != 0.
                    || !(0. ..=1_000.).contains(&step)
                {
                    return Err("invalid frame count or interval".to_owned());
                }
                for _ in 0..count as u16 {
                    self.frame(step).map_err(|error| error.to_string())?;
                }
            }
            "viewport" => {
                let width = number(args, 1)?;
                let height = number(args, 2)?;
                let scale = number(args, 3)?;
                if !(1. ..=4096.).contains(&width)
                    || !(1. ..=4096.).contains(&height)
                    || !(0.5..=4.).contains(&scale)
                {
                    return Err("invalid test viewport".to_owned());
                }
                let inset = |index, extent| -> Result<f32, String> {
                    if args.get(index).is_none() {
                        return Ok(0.0);
                    }
                    let value = number(args, index)?;
                    if !(0.0..=extent).contains(&value) {
                        return Err("invalid test inset".to_owned());
                    }
                    Ok(value as f32)
                };
                let sides = |index| -> Result<Insets, String> {
                    Ok(Insets {
                        left: inset(index, width)?,
                        top: inset(index + 1, height)?,
                        right: inset(index + 2, width)?,
                        bottom: inset(index + 3, height)?,
                    })
                };
                let (safe, keyboard) = match args.len() {
                    4..=6 => (
                        Insets {
                            bottom: inset(4, height)?,
                            ..Insets::default()
                        },
                        Insets {
                            bottom: inset(5, height)?,
                            ..Insets::default()
                        },
                    ),
                    12 => (sides(4)?, sides(8)?),
                    _ => {
                        return Err(
                            "viewport expects two bottom insets or all eight sides".to_owned()
                        );
                    }
                };
                self.session.metrics(&Metrics::from_insets(
                    width as f32,
                    height as f32,
                    scale as f32,
                    safe,
                    keyboard,
                ));
                #[cfg(feature = "headless-gpu")]
                {
                    self.viewport = (width, height, scale);
                }
            }
            "ime_action" => {
                let action = text(args, 1)?;
                let action = (0..=7)
                    .map(TextInputAction::from_code)
                    .find(|value| value.name() == action)
                    .ok_or_else(|| format!("unknown IME action {action}"))?;
                let client = match args.get(2) {
                    None | Some(PluginValue::Null) => {
                        self.ime_client.ok_or("no active IME client")?
                    }
                    _ => unsigned(args, 2)?,
                };
                self.session.input(InputEvent::ImeAction { client, action });
            }
            "image_observations" => {
                #[expect(
                    clippy::cast_precision_loss,
                    reason = "host IDs and generations use JS number handles"
                )]
                let observations = self
                    .session
                    .image_observations()
                    .into_iter()
                    .map(|observation| {
                        PluginValue::Map(vec![
                            (
                                "node".to_owned(),
                                PluginValue::F64(observation.node.to_raw() as f64),
                            ),
                            (
                                "generation".to_owned(),
                                PluginValue::F64(observation.generation as f64),
                            ),
                            (
                                "source".to_owned(),
                                PluginValue::Str(observation.source.to_string()),
                            ),
                        ])
                    })
                    .collect();
                return Ok(PluginValue::List(observations));
            }
            "image_status" => {
                let status = image_load_status(args)?;
                let target = text(args, 1).ok();
                let node = if target.is_none() {
                    Some(unsigned(args, 1)?)
                } else {
                    None
                };
                let mut delivered = 0.0;
                for observation in self.session.image_observations() {
                    if target == Some(observation.source.as_ref())
                        || node == Some(observation.node.to_raw())
                    {
                        self.session.image_status(observation, status.clone());
                        delivered += 1.0;
                    }
                }
                return Ok(PluginValue::F64(delivered));
            }
            kind @ ("query" | "nodes") => {
                let role = text(args, 1)?;
                let label = text(args, 2).ok();
                let semantics = self.snapshot()?;
                let mut matched = semantics.nodes.iter().filter(|node| {
                    (role.is_empty() || role == role_name(node.role))
                        && label.is_none_or(|label| node.label == label)
                });
                if kind == "nodes" {
                    return Ok(PluginValue::List(
                        matched
                            .map(|node| {
                                PluginValue::Map(vec![
                                    ("id".to_owned(), PluginValue::F64(node.id.0 as f64)),
                                    ("label".to_owned(), PluginValue::Str(node.label.clone())),
                                ])
                            })
                            .collect(),
                    ));
                }
                let node = matched
                    .next()
                    .ok_or_else(|| format!("no node for role {role:?}, label {label:?}"))?;
                if matched.next().is_some() {
                    return Err(format!("multiple nodes for role {role:?}, label {label:?}"));
                }
                return Ok(PluginValue::F64(node.id.0 as f64));
            }
            "back" => {
                let event = match text(args, 1)? {
                    "start" => BackGesture::Started {
                        from_right: number(args, 2)? != 0.,
                    },
                    "progress" => BackGesture::Progress(number(args, 2)? as f32),
                    "cancel" => BackGesture::Cancelled,
                    "commit" => BackGesture::Committed,
                    _ => return Err("unknown back gesture phase".to_owned()),
                };
                return Ok(PluginValue::Bool(self.session.back_gesture(event)));
            }
            kind @ ("click" | "wheel" | "drag") => {
                let id = number(args, 1)?;
                let semantics = self.snapshot()?;
                let rect = semantics
                    .nodes
                    .iter()
                    .find(|node| node.id.0 as f64 == id)
                    .ok_or_else(|| format!("no visible node {id}"))?
                    .rect;
                let (x, y) = (rect.x + rect.w * 0.5, rect.y + rect.h * 0.5);
                if kind == "wheel" {
                    self.session.pointer(PointerEvent::wheel(
                        x,
                        y,
                        self.now,
                        number(args, 2)? as f32,
                        number(args, 3)? as f32,
                    ));
                } else {
                    let mut down = PointerEvent::new(Phase::Down, x, y, self.now);
                    let mut up = PointerEvent::new(Phase::Up, x, y, self.now + 8.);
                    up.buttons = Buttons::empty();
                    if kind == "drag" {
                        let (dx, dy) = (number(args, 2)? as f32, number(args, 3)? as f32);
                        down.kind = PointerKind::Touch;
                        up.kind = PointerKind::Touch;
                        self.session.pointer(down);
                        let mut movement =
                            PointerEvent::new(Phase::Move, x + dx, y + dy, self.now + 12.);
                        movement.kind = PointerKind::Touch;
                        movement.button = Button::None;
                        self.session.pointer(movement);
                        up.x += dx;
                        up.y += dy;
                        up.time_ms += 12.;
                    } else {
                        self.session.pointer(down);
                    }
                    self.now = up.time_ms;
                    self.session.pointer(up);
                }
            }
            "selectionCommand" => {
                let command = match text(args, 1)? {
                    "copy" => InputEvent::Copy,
                    "selectAll" => InputEvent::SelectAll,
                    _ => return Err("invalid selection command".to_owned()),
                };
                self.session.input(command);
            }
            "readClipboard" => {
                return Ok(self
                    .session
                    .take_clipboard()
                    .or_else(|| self.clipboard.take())
                    .map_or(PluginValue::Null, PluginValue::Str));
            }
            "pointer" => {
                let phase = match text(args, 1)? {
                    "down" => Phase::Down,
                    "move" => Phase::Move,
                    "up" => Phase::Up,
                    "cancel" => Phase::Cancel,
                    _ => return Err("invalid pointer phase".to_owned()),
                };
                let kind = match text(args, 2)? {
                    "mouse" => PointerKind::Mouse,
                    "touch" => PointerKind::Touch,
                    "pen" => PointerKind::Pen,
                    "trackpad" => PointerKind::Trackpad,
                    _ => return Err("invalid pointer kind".to_owned()),
                };
                let pointer = number(args, 3)?;
                if !(0.0..=f64::from(u32::MAX)).contains(&pointer) || pointer.fract() != 0.0 {
                    return Err("pointer id must be a non-negative integer".to_owned());
                }
                let mut event = PointerEvent::new(
                    phase,
                    number(args, 4)? as f32,
                    number(args, 5)? as f32,
                    self.now,
                );
                event.kind = kind;
                event.pointer = impasto::ui::input::PointerId(u64::from(pointer as u32));
                if phase == Phase::Move {
                    event.button = Button::None;
                }
                if matches!(phase, Phase::Cancel | Phase::Up) {
                    event.buttons = Buttons::empty();
                }
                self.session.pointer(event);
            }
            "swipe" => {
                let id = number(args, 1)?;
                let semantics = self.snapshot()?;
                let rect = semantics
                    .nodes
                    .iter()
                    .find(|node| node.id.0 as f64 == id)
                    .ok_or_else(|| format!("no visible node {id}"))?
                    .rect;
                let (x, y) = (rect.x + rect.w * 0.5, rect.y + rect.h * 0.5);
                let (dx, dy) = (number(args, 2)? as f32, number(args, 3)? as f32);
                let duration_ms = match args.get(4) {
                    Some(PluginValue::F64(v)) if v.is_finite() && *v > 0.0 => *v,
                    _ => 40.0,
                };
                let mut down = PointerEvent::new(Phase::Down, x, y, self.now);
                down.kind = PointerKind::Touch;
                self.session.pointer(down);
                let mid_time = self.now + duration_ms * 0.5;
                let mut mid = PointerEvent::new(Phase::Move, x + dx * 0.5, y + dy * 0.5, mid_time);
                mid.kind = PointerKind::Touch;
                mid.button = Button::None;
                self.session.pointer(mid);
                let end_time = self.now + duration_ms;
                let mut up = PointerEvent::new(Phase::Up, x + dx, y + dy, end_time);
                up.kind = PointerKind::Touch;
                up.buttons = Buttons::empty();
                self.now = end_time;
                self.session.pointer(up);
            }
            "rotate" => {
                let id = number(args, 1)?;
                let semantics = self.snapshot()?;
                let rect = semantics
                    .nodes
                    .iter()
                    .find(|node| node.id.0 as f64 == id)
                    .ok_or_else(|| format!("no visible node {id}"))?
                    .rect;
                let (cx, cy) = (rect.x + rect.w * 0.5, rect.y + rect.h * 0.5);
                let angle_rad = number(args, 2)? as f32;
                let steps = match args.get(3) {
                    Some(PluginValue::F64(v)) if v.is_finite() => v.clamp(1.0, 600.0) as u32,
                    _ => 4,
                };
                let radius = (rect.w.min(rect.h) * 0.25).max(16.0);
                let p1_id = impasto::ui::input::PointerId(1);
                let p2_id = impasto::ui::input::PointerId(2);
                let pt = |theta: f32, sign: f32| {
                    (
                        cx + theta.cos() * radius * sign,
                        cy + theta.sin() * radius * sign,
                    )
                };
                let (x1, y1) = pt(0.0, 1.0);
                let (x2, y2) = pt(0.0, -1.0);
                let mut d1 = PointerEvent::new(Phase::Down, x1, y1, self.now);
                d1.kind = PointerKind::Touch;
                d1.pointer = p1_id;
                let mut d2 = PointerEvent::new(Phase::Down, x2, y2, self.now);
                d2.kind = PointerKind::Touch;
                d2.pointer = p2_id;
                self.session.pointer(d1);
                self.session.pointer(d2);
                for step in 1..=steps {
                    self.now += 16.0;
                    let t = angle_rad * (step as f32 / steps as f32);
                    let (mx1, my1) = pt(t, 1.0);
                    let (mx2, my2) = pt(t, -1.0);
                    let mut m1 = PointerEvent::new(Phase::Move, mx1, my1, self.now);
                    m1.kind = PointerKind::Touch;
                    m1.pointer = p1_id;
                    m1.button = Button::None;
                    let mut m2 = PointerEvent::new(Phase::Move, mx2, my2, self.now);
                    m2.kind = PointerKind::Touch;
                    m2.pointer = p2_id;
                    m2.button = Button::None;
                    self.session.pointer(m1);
                    self.session.pointer(m2);
                }
                self.now += 8.0;
                let (ex1, ey1) = pt(angle_rad, 1.0);
                let (ex2, ey2) = pt(angle_rad, -1.0);
                let mut u1 = PointerEvent::new(Phase::Up, ex1, ey1, self.now);
                u1.kind = PointerKind::Touch;
                u1.pointer = p1_id;
                u1.buttons = Buttons::empty();
                let mut u2 = PointerEvent::new(Phase::Up, ex2, ey2, self.now);
                u2.kind = PointerKind::Touch;
                u2.pointer = p2_id;
                u2.buttons = Buttons::empty();
                self.session.pointer(u1);
                self.session.pointer(u2);
            }
            "focus" => {
                let node = impasto::ui::NodeId::from_raw(unsigned(args, 1)?);
                if !self.session.focus_node(node) {
                    return Err("node cannot be focused".to_owned());
                }
            }
            "replace" => {
                let value = text(args, 1)?.to_owned();
                let len = impasto::session::utf16_len(&value);
                self.session.input(InputEvent::Replace {
                    text: value,
                    start: len,
                    end: len,
                    compose_start: number(args, 2)? as i32,
                    compose_end: number(args, 3)? as i32,
                });
            }
            "snapshot" => self.snapshot_image(Path::new(text(args, 1)?))?,
            other => return Err(format!("unknown test command {other}")),
        }
        Ok(PluginValue::Null)
    }

    #[cfg_attr(
        feature = "headless-gpu",
        expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "validated viewport bounds fit the raster scale and rounded pixel dimensions"
        )
    )]
    fn snapshot_image(&mut self, name: &Path) -> Result<(), String> {
        #[cfg(feature = "headless-gpu")]
        if let Some(snapshots) = &mut self.snapshots {
            let (width, height, scale) = self.viewport;
            let size = impasto::raster::PixelSize::new(
                (width * scale).round() as u32,
                (height * scale).round() as u32,
            );
            return snapshots
                .compare(name, scale as f32, size)
                .map_err(|error| format!("{error:#}"));
        }
        Err(format!(
            "snapshot {} requires impasto test --gpu",
            name.display()
        ))
    }

    fn snapshot(&mut self) -> Result<SemanticsUpdate, String> {
        self.session
            .semantics()
            .ok_or_else(|| "the screen has no semantics tree".to_owned())
    }
}

fn role_name(role: SemanticsRole) -> &'static str {
    match role {
        SemanticsRole::Generic => "generic",
        SemanticsRole::Text => "text",
        SemanticsRole::Button => "button",
        SemanticsRole::Image => "image",
        SemanticsRole::Scroll => "scroll",
        SemanticsRole::Switch => "switch",
        SemanticsRole::TextField => "textbox",
        SemanticsRole::SearchField => "searchbox",
        SemanticsRole::TextArea => "textarea",
        SemanticsRole::TabList => "tablist",
        SemanticsRole::Tab => "tab",
        SemanticsRole::TabPanel => "tabpanel",
        SemanticsRole::CheckBox => "checkbox",
        SemanticsRole::Radio => "radio",
        SemanticsRole::RadioGroup => "radiogroup",
        SemanticsRole::Slider => "slider",
        SemanticsRole::ListBox => "listbox",
        SemanticsRole::Option => "option",
        SemanticsRole::Tree => "tree",
        SemanticsRole::TreeItem => "treeitem",
        SemanticsRole::Table => "table",
        SemanticsRole::ComboBox => "combobox",
        SemanticsRole::Menu => "menu",
        SemanticsRole::MenuItem => "menuitem",
        SemanticsRole::Separator => "separator",
        SemanticsRole::Dialog => "dialog",
        SemanticsRole::AlertDialog => "alertdialog",
        SemanticsRole::Alert => "alert",
        SemanticsRole::Status => "status",
        SemanticsRole::ProgressBar => "progressbar",
        SemanticsRole::List => "list",
        SemanticsRole::ListItem => "listitem",
        SemanticsRole::Group => "group",
        SemanticsRole::SpinButton => "spinbutton",
        SemanticsRole::Complementary => "complementary",
        SemanticsRole::Toolbar => "toolbar",
        SemanticsRole::Heading => "heading",
        SemanticsRole::Link => "link",
    }
}

fn trace_values(now: &FrameTrace, before: &FrameTrace) -> PluginValue {
    PluginValue::Map(
        [
            ("createdNodes", now.nodes_created - before.nodes_created),
            ("ffiBatches", now.ffi_batches - before.ffi_batches),
            ("ffiCalls", now.ffi_calls - before.ffi_calls),
            ("styleResolves", now.style_resolves - before.style_resolves),
            (
                "repaintBoundariesDirtied",
                now.repaint_boundaries_dirtied - before.repaint_boundaries_dirtied,
            ),
            ("updates", now.updates - before.updates),
            ("sets", now.sets - before.sets),
            ("layoutPasses", now.layout_passes - before.layout_passes),
            ("textShapings", now.text_shaped - before.text_shaped),
            ("pointers", now.pointers - before.pointers),
            ("edits", now.edits - before.edits),
        ]
        .into_iter()
        .map(|(name, value)| (name.to_owned(), PluginValue::F64(f64::from(value))))
        .collect(),
    )
}

#[cfg(test)]
mod runtime_tests {
    use super::*;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn unhosted_test_runtime_runs_blocking_tasks_keeps_mocks_enabled_and_cancels_on_teardown() {
        let dir = tempfile::tempdir().unwrap();
        let executed_blocking = Arc::new(AtomicBool::new(false));
        let was_hosted = Arc::new(AtomicBool::new(true));
        let cancelled_on_teardown = Arc::new(AtomicBool::new(false));
        let mut observed_cancel: Option<impasto::CancelToken> = None;
        let (hold_tx, hold_rx) = mpsc::channel::<()>();
        let hold_rx = Mutex::new(Some(hold_rx));

        let executed_clone = Arc::clone(&executed_blocking);
        let hosted_clone = Arc::clone(&was_hosted);
        let cancel_clone = Arc::clone(&cancelled_on_teardown);

        let report = run_filtered_with_modules(
            r#"
                import { report } from "impasto:test/driver";
                report("start", "");
                report("case", "blocking-and-unhosted");
                report("pass", "");
                report("done", "");
            "#,
            "runtime_check.js",
            |runtime| -> Result<Vec<Module>> {
                let ctx = impasto::PluginContext::new_unhosted(
                    runtime.clone(),
                    impasto::AppPaths::isolated(dir.path())?,
                    |_| false,
                );
                hosted_clone.store(ctx.is_hosted(), Ordering::SeqCst);

                // Verify blocking tasks execute on the test runtime.
                let (tx, rx) = mpsc::channel();
                let flag = Arc::clone(&executed_clone);
                let _task = ctx.runtime().spawn_blocking_with_cancel(move |_| {
                    flag.store(true, Ordering::SeqCst);
                    let _ = tx.send(());
                });
                rx.recv_timeout(Duration::from_secs(5))
                    .expect("blocking task ran on test runtime");

                // Register a linked token to verify teardown triggers runtime.close().
                let token = impasto::CancelToken::new();
                observed_cancel = Some(token.clone());
                let rx = hold_rx.lock().unwrap().take().unwrap();
                let cancel_flag = Arc::clone(&cancel_clone);
                let _long = ctx.runtime().spawn_blocking_linked(token, move |c| {
                    let _ = rx.recv_timeout(Duration::from_secs(5));
                    if c.is_cancelled() {
                        cancel_flag.store(true, Ordering::SeqCst);
                    }
                });
                Ok(Vec::new())
            },
            None,
            None,
            None,
        )
        .expect("headless run");
        drop(hold_tx);

        assert_eq!(report.passed, 1);
        assert!(executed_blocking.load(Ordering::SeqCst));
        assert!(
            !was_hosted.load(Ordering::SeqCst),
            "unhosted test context must report is_hosted() == false so mocks work"
        );
        assert!(
            observed_cancel
                .as_ref()
                .is_some_and(impasto::CancelToken::is_cancelled),
            "teardown must call runtime.close() and cancel linked tokens"
        );
    }

    #[test]
    fn role_name_maps_expanded_semantics_roles() {
        for (role, expected) in [
            (SemanticsRole::Dialog, "dialog"),
            (SemanticsRole::AlertDialog, "alertdialog"),
            (SemanticsRole::Alert, "alert"),
            (SemanticsRole::Status, "status"),
            (SemanticsRole::ProgressBar, "progressbar"),
            (SemanticsRole::List, "list"),
            (SemanticsRole::ListItem, "listitem"),
            (SemanticsRole::Group, "group"),
            (SemanticsRole::SpinButton, "spinbutton"),
            (SemanticsRole::Complementary, "complementary"),
            (SemanticsRole::Toolbar, "toolbar"),
            (SemanticsRole::Heading, "heading"),
            (SemanticsRole::Link, "link"),
        ] {
            assert_eq!(role_name(role), expected);
        }
    }
}
