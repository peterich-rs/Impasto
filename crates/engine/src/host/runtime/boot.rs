use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak, mpsc};
use std::time::{Duration, Instant};

use super::cache_cmds::InboxImageSink;
use super::raster_engine::{RasterEngine, RasterEngineConfig, RasterPort};
use super::{
    AccessibilityState, Acks, CompositorState, DiagnosticsState, ExitGuard, FramePipeline,
    ImageState, Link, Poster, StartupTimings, SurfaceState, UiEngine, WakeTimer,
    compositor_animation, console_log, elapsed_ms, frame_listeners, idle_gc, lock, on_command,
    publish_back_ownership, surface_cmds,
};
use crate::host::command::{Command, SurfaceId};
use crate::host::diagnostics::DiagnosticsStore;
use crate::host::diagnostics::telemetry::{TelemetryProfile, mono_ns};
use crate::host::error::BootError;
use crate::host::images::{self, ImageDecoder, ImageLoader};
use crate::host::input::Input;
use crate::host::queue::Inbox;
use crate::host::scheduler::FrameScheduler;
use crate::host::surface::SurfaceLifecycle;
use crate::host::task_runner::{ThreadBound, ThreadRole, WorkerTaskRunner};
use crate::host::{Boot, Launch, SwitchableTaskRunner, TaskRunner, TaskRunners, ThreadTaskRunner};

static PANIC_HOOK_INSTALLED: std::sync::Once = std::sync::Once::new();
static PANIC_HUBS: std::sync::LazyLock<std::sync::RwLock<Vec<Weak<DiagnosticsStore>>>> =
    std::sync::LazyLock::new(|| std::sync::RwLock::new(Vec::new()));

fn dispatch_panic_to_hubs(payload: &str, backtrace: &str) {
    let hubs: Vec<Arc<DiagnosticsStore>> = {
        let guard = PANIC_HUBS
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.iter().filter_map(Weak::upgrade).collect()
    };
    for hub in hubs {
        hub.error(
            "host",
            &format!("panic: {payload}"),
            Some(backtrace.trim()),
            None,
        );
    }
}

/// Panics reach every active diagnostics hub before the default hook so
/// Android logcat and the devtools panel keep the payload without leaking hubs.
fn install_panic_hook(hub: Arc<DiagnosticsStore>) {
    {
        let mut hubs = PANIC_HUBS
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        hubs.retain(|entry| entry.strong_count() > 0);
        let weak = Arc::downgrade(&hub);
        if !hubs.iter().any(|entry| entry.ptr_eq(&weak)) {
            hubs.push(weak);
        }
    }
    PANIC_HOOK_INSTALLED.call_once(|| {
        let default = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let payload = format!("{info}");
            let backtrace = std::backtrace::Backtrace::force_capture().to_string();
            dispatch_panic_to_hubs(&payload, &backtrace);
            default(info);
        }));
    });
}

pub(crate) fn host_os_version() -> String {
    static VERSION: OnceLock<String> = OnceLock::new();
    VERSION
        .get_or_init(|| {
            #[cfg(target_os = "macos")]
            {
                let mut len = 0usize;
                let name = c"kern.osproductversion";
                #[expect(
                    unsafe_code,
                    reason = "reading static macOS kern.osproductversion string via libc::sysctlbyname"
                )]
                // SAFETY: querying required buffer size first, then filling a zero-initialized buffer of that size.
                unsafe {
                    if libc::sysctlbyname(
                        name.as_ptr(),
                        std::ptr::null_mut(),
                        &mut len,
                        std::ptr::null_mut(),
                        0,
                    ) == 0
                        && len > 0
                        && len <= 128
                    {
                        let mut buf = vec![0u8; len];
                        if libc::sysctlbyname(
                            name.as_ptr(),
                            buf.as_mut_ptr().cast(),
                            &mut len,
                            std::ptr::null_mut(),
                            0,
                        ) == 0
                        {
                            let end = buf.iter().position(|&b| b == 0).unwrap_or(len.min(buf.len()));
                            if let Ok(text) = std::str::from_utf8(&buf[..end]) {
                                let trimmed = text.trim();
                                if !trimmed.is_empty() {
                                    return trimmed.to_owned();
                                }
                            }
                        }
                    }
                }
                String::new()
            }
            #[cfg(not(target_os = "macos"))]
            String::new()
        })
        .clone()
}
pub fn start(runtime: crate::host::WorkerPool, boot: Boot) -> Result<Link, BootError> {
    let (ready_tx, ready_rx) = mpsc::sync_channel(1);
    let (link, startup, guard) = new_link(Box::new(move |result| {
        let _ = ready_tx.send(result);
    }));
    launch_boot(
        Ok(boot),
        runtime,
        None,
        &link.shell,
        &link.weak_shell,
        startup,
        guard,
        Box::new(|_| {}),
    );
    ready_rx.recv().map_err(|_| BootError::Panicked)??;
    Ok(link)
}

/// Starts a host with an explicit topology, including a manual event loop.
pub fn start_on(
    runtime: crate::host::WorkerPool,
    boot: Boot,
    runners: TaskRunners,
) -> Result<Link, BootError> {
    let (ready_tx, ready_rx) = mpsc::sync_channel(1);
    let (link, startup, guard) = new_link(Box::new(move |result| {
        let _ = ready_tx.send(result);
    }));
    launch_boot(
        Ok(boot),
        runtime,
        Some(runners),
        &link.shell,
        &link.weak_shell,
        startup,
        guard,
        Box::new(|_| {}),
    );
    ready_rx.recv().map_err(|_| BootError::Panicked)??;
    Ok(link)
}

pub(super) type StartupCallback = Box<dyn FnOnce(Result<(), BootError>) + Send>;

pub(super) struct Startup {
    pub(super) cancelled: Arc<AtomicBool>,
    pub(super) prepare_ms: f64,
    notify: Option<StartupCallback>,
}

impl Startup {
    fn checkpoint(&self) -> Result<(), BootError> {
        if self.cancelled.load(Ordering::Acquire) {
            Err(BootError::Cancelled)
        } else {
            Ok(())
        }
    }

    fn report(&mut self, result: Result<(), BootError>) {
        if let Some(notify) = self.notify.take() {
            notify(result);
        }
    }
}

pub(super) fn new_link(on_started: StartupCallback) -> (Link, Startup, ExitGuard) {
    let (done, receiver) = mpsc::channel();
    let inbox = Arc::new(Inbox::new());
    let acks = Arc::new(Acks::new());
    let cancelled = Arc::new(AtomicBool::new(false));
    let link = Link {
        inbox: Arc::clone(&inbox),
        done: Mutex::new(Some(receiver)),
        acks: Arc::clone(&acks),
        cancelled: Arc::clone(&cancelled),
        shell: Arc::default(),
        weak_shell: Arc::new(OnceLock::new()),
    };
    (
        link,
        Startup {
            cancelled,
            prepare_ms: 0.0,
            notify: Some(on_started),
        },
        ExitGuard {
            done: Some(done),
            acks,
            inbox,
        },
    )
}

/// Prepares boot inputs on an I/O worker and creates the session on its UI runner.
pub fn start_async(
    runtime: crate::host::WorkerPool,
    prepare: impl FnOnce() -> Result<Boot, BootError> + Send + 'static,
    on_started: impl FnOnce(Result<(), BootError>) + Send + 'static,
) -> Result<Link, BootError> {
    start_async_with_exit(runtime, prepare, on_started, |_| {})
}

/// Notifies the caller after thread-affine resources and the inbox are closed.
pub fn start_async_with_exit(
    runtime: crate::host::WorkerPool,
    prepare: impl FnOnce() -> Result<Boot, BootError> + Send + 'static,
    on_started: impl FnOnce(Result<(), BootError>) + Send + 'static,
    on_exit: impl FnOnce(Result<(), BootError>) + Send + 'static,
) -> Result<Link, BootError> {
    let worker = WorkerTaskRunner::new(runtime.handle());
    let (link, mut startup, guard) = new_link(Box::new(on_started));
    let slot = Arc::clone(&link.shell);
    let weak_slot = Arc::clone(&link.weak_shell);
    worker.post(Box::new(move || {
        let prepare_started = Instant::now();
        let boot = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            startup.checkpoint()?;
            let boot = prepare();
            startup.checkpoint()?;
            boot
        }))
        .unwrap_or(Err(BootError::Panicked));
        startup.prepare_ms = elapsed_ms(prepare_started);
        launch_boot(
            boot,
            runtime,
            None,
            &slot,
            &weak_slot,
            startup,
            guard,
            Box::new(on_exit),
        );
    }));
    Ok(link)
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal boot launcher wiring both strong lifecycle and lock-free weak shell slots"
)]
fn launch_boot(
    boot: Result<Boot, BootError>,
    worker_pool: crate::host::WorkerPool,
    runners: Option<TaskRunners>,
    slot: &Mutex<Option<Arc<WindowRuntime>>>,
    weak_slot: &OnceLock<Weak<WindowRuntime>>,
    mut startup: Startup,
    guard: ExitGuard,
    on_exit: StartupCallback,
) {
    let initialized = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        boot.and_then(|boot| {
            let (runners, handoff, owned_threads) = match runners {
                Some(runners) => (runners, None, None),
                None => task_runners(&boot, &worker_pool)?,
            };
            Ok((boot, runners, handoff, owned_threads))
        })
    }))
    .unwrap_or(Err(BootError::Panicked));
    let (boot, runners, handoff, owned_threads) = match initialized {
        Ok(pair) => pair,
        Err(error) => {
            drop(worker_pool);
            guard.finish(Err(error.clone()));
            startup.report(Err(error.clone()));
            on_exit(Err(error));
            return;
        }
    };
    let ui = Arc::clone(&runners.ui);
    let shell = Arc::new(WindowRuntime {
        inbox: Arc::clone(&guard.inbox),
        acks: Arc::clone(&guard.acks),
        ui: ThreadBound::new(Arc::clone(&ui)),
        remote_raster: Mutex::default(),
        handoff,
        owned_threads,
        worker_pool: Mutex::new(Some(worker_pool.clone())),
        cancelled: Arc::clone(&startup.cancelled),
        ready: AtomicBool::new(false),
        queued: AtomicBool::new(false),
        draining: AtomicBool::new(false),
        exit: Mutex::new(Some((guard, on_exit))),
    });
    *lock(slot) = Some(Arc::clone(&shell));
    let _ = weak_slot.set(Arc::downgrade(&shell));
    let initialize = move || {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            startup.checkpoint()?;
            let _ = mono_ns();
            let fonts_started = Instant::now();
            let fonts = collect_fonts(&boot)?;
            let collect_fonts_ms = elapsed_ms(fonts_started);
            let mut runtime = run_boot(
                boot,
                fonts,
                collect_fonts_ms,
                &worker_pool,
                &shell,
                runners,
                &startup,
            )?;
            startup.checkpoint()?;
            publish_back_ownership(&mut runtime);
            if let RasterPort::Remote(slot) = &runtime.graphics {
                *lock(&shell.remote_raster) = Some(Arc::clone(slot));
            }
            shell.ui.install(runtime);
            shell.ready.store(true, Ordering::Release);
            Ok(())
        }))
        .unwrap_or(Err(BootError::Panicked));
        if let Err(error) = result {
            startup.report(Err(error.clone()));
            shell.finish(Err(error));
            return;
        }
        let weak = Arc::downgrade(&shell);
        shell.inbox.bind(Arc::new(move || {
            if let Some(shell) = weak.upgrade() {
                shell.schedule();
            }
        }));
        startup.report(Ok(()));
    };
    if ui.runs_on_current_thread() {
        initialize();
    } else {
        ui.post(Box::new(initialize));
    }
}

pub(super) type OwnedThreads = (Arc<ThreadTaskRunner>, Arc<ThreadTaskRunner>);

fn task_runners(
    boot: &Boot,
    worker_pool: &crate::host::WorkerPool,
) -> Result<(TaskRunners, Option<PlatformHandoff>, Option<OwnedThreads>), BootError> {
    let thread = |name, role| {
        ThreadTaskRunner::start_with_role(name, role)
            .map_err(|error| BootError::Platform(error.to_string()))
    };
    let io = Arc::new(WorkerTaskRunner::new(worker_pool.handle()));
    let background = thread("ui-boot", ThreadRole::UiBoot)?;
    let raster = thread("raster", ThreadRole::Render)?;
    let ui_runner = Arc::clone(&background) as Arc<dyn TaskRunner>;
    let platform = boot
        .platform_runner
        .clone()
        .unwrap_or_else(|| Arc::clone(&ui_runner));
    let handoff = match (&boot.launch, &boot.platform_runner) {
        (Launch::Migrating(_), Some(platform)) => Some(PlatformHandoff {
            ui: Arc::new(SwitchableTaskRunner::new(Arc::clone(&ui_runner))),
            source: Arc::clone(&background),
            platform: Arc::clone(platform),
            pending: Mutex::default(),
        }),
        _ => None,
    };
    let ui = handoff.as_ref().map_or(ui_runner, |handoff| {
        Arc::clone(&handoff.ui) as Arc<dyn TaskRunner>
    });
    Ok((
        TaskRunners {
            platform,
            ui,
            raster: Arc::clone(&raster) as Arc<dyn TaskRunner>,
            io,
        },
        handoff,
        Some((background, raster)),
    ))
}

pub(super) struct PlatformHandoff {
    pub(super) ui: Arc<SwitchableTaskRunner>,
    pub(super) source: Arc<ThreadTaskRunner>,
    pub(super) platform: Arc<dyn TaskRunner>,
    pub(super) pending: Mutex<Option<MigratedUi>>,
}

pub(super) struct MigratedUi(UiEngine);

#[expect(
    unsafe_code,
    reason = "transfers the unique, quiescent platform UI host"
)]
// SAFETY: only WindowRuntime::migrate constructs this after extracting the only
// ThreadBound owner and disarming the idle session. Launch::migrating guarantees
// that the session and its callbacks form a closed ownership graph with the
// host's shaper and VM. Platform services and plugin handles are Send, listeners
// are host-owned, and RasterPort is remote. The destination installs the value
// before resuming any UI callbacks.
unsafe impl Send for MigratedUi {}

impl MigratedUi {
    fn install(self, shell: &WindowRuntime, target: &dyn TaskRunner) {
        let mut ui = self.0;
        ui.loop_state.queue_placement = "platform-ui";
        if let Some(session) = &mut ui.host.session {
            session.finish_platform_handoff();
        }
        shell.ui.install_migrated(target, ui);
    }
}

pub(super) struct WindowRuntime {
    pub(super) inbox: Arc<Inbox>,
    pub(super) acks: Arc<Acks>,
    pub(super) ui: ThreadBound<UiEngine>,
    pub(super) remote_raster: Mutex<Option<Arc<ThreadBound<RasterEngine>>>>,
    pub(super) handoff: Option<PlatformHandoff>,
    pub(super) owned_threads: Option<OwnedThreads>,
    pub(super) worker_pool: Mutex<Option<crate::host::WorkerPool>>,
    pub(super) cancelled: Arc<AtomicBool>,
    pub(super) ready: AtomicBool,
    pub(super) queued: AtomicBool,
    pub(super) draining: AtomicBool,
    pub(super) exit: Mutex<Option<(ExitGuard, StartupCallback)>>,
}

impl WindowRuntime {
    #[inline]
    pub(super) fn can_drain_inline(&self) -> bool {
        self.ready.load(Ordering::Acquire)
            && !self.draining.load(Ordering::Acquire)
            && self.ui.runner().runs_on_current_thread()
    }

    pub(super) fn post_inline_or_schedule(self: &Arc<Self>, command: Command) -> bool {
        if self.can_drain_inline() {
            if !self.inbox.post_without_notify(command) {
                return false;
            }
            self.drain(64);
            true
        } else {
            self.inbox.post(command)
        }
    }

    pub(super) fn post_batch(self: &Arc<Self>, commands: impl IntoIterator<Item = Command>) {
        let queued = crate::host::queue::materialize_batch(commands);
        if queued.is_empty() {
            return;
        }
        let any_interactive = queued.iter().any(|entry| entry.input_entry_ns.is_some());
        if self.can_drain_inline() {
            if self.inbox.post_queued_batch_without_notify(queued) {
                if any_interactive {
                    self.drain(64);
                } else {
                    self.schedule();
                }
            }
        } else {
            let _ = self.inbox.post_queued_batch(queued);
        }
    }

    pub(super) fn schedule(self: &Arc<Self>) {
        if !self.queued.swap(true, Ordering::AcqRel) {
            let shell = Arc::clone(self);
            self.ui.runner().post(Box::new(move || {
                shell.queued.store(false, Ordering::Release);
                shell.drain(32);
            }));
        }
    }

    pub(super) fn drain(self: &Arc<Self>, limit: usize) {
        if self.draining.swap(true, Ordering::AcqRel) {
            return;
        }
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.ui.with(|runtime| self.drain_commands(runtime, limit))
        }))
        .unwrap_or(Some(Err(BootError::Panicked)));
        self.draining.store(false, Ordering::Release);
        match result {
            Some(Ok(true)) => self.finish(Ok(())),
            Some(Err(error)) => self.finish(Err(error)),
            Some(Ok(false)) if !self.migrate() && self.inbox.has_pending() => self.schedule(),
            None if self.inbox.has_pending() => self.schedule(),
            _ => {}
        }
    }

    fn drain_commands(
        &self,
        runtime: &mut UiEngine,
        mut remaining: usize,
    ) -> Result<bool, BootError> {
        use crate::host::queue::Work;

        while remaining > 0 {
            match self.inbox.take_work(remaining) {
                Some(Work::Completions(batch)) => {
                    remaining -= batch.len();
                    for completion in batch {
                        if completion(runtime)? {
                            return Ok(true);
                        }
                    }
                }
                Some(Work::Command(queued)) => {
                    remaining -= 1;
                    match on_command(runtime, queued.command, queued.input_entry_ns, &self.acks) {
                        Ok(true) => return Ok(true),
                        Ok(false) => publish_back_ownership(runtime),
                        Err(error) => {
                            tracing::error!(target: "impasto::shell", %error, "UI host stopped");
                            runtime.host.services.request_exit();
                            return Err(error);
                        }
                    }
                    if self.handoff.is_some() && runtime.loop_state.compositor.handoff_ready {
                        break;
                    }
                }
                None => break,
            }
        }
        Ok(false)
    }

    pub(super) fn migrate(self: &Arc<Self>) -> bool {
        let Some(handoff) = &self.handoff else {
            return false;
        };
        let mut pending = lock(&handoff.pending);
        if self.cancelled.load(Ordering::Acquire) {
            return false;
        }
        let prepared = self.ui.with(|ui| {
            if !std::mem::take(&mut ui.loop_state.compositor.handoff_ready)
                || ui.loop_state.queue_placement != "ui-boot"
            {
                return false;
            }
            ui.host
                .session
                .as_mut()
                .is_some_and(|session| session.prepare_platform_handoff())
        });
        if prepared != Some(true) {
            return false;
        }
        let Some(source) = handoff.ui.begin_migration() else {
            return false;
        };
        let Some(ui) = self.ui.extract(source.as_ref()) else {
            handoff.ui.complete_migration(source);
            self.finish(Err(BootError::Panicked));
            return true;
        };
        *pending = Some(MigratedUi(ui));
        let shell = Arc::downgrade(self);
        if !handoff.platform.post(Box::new(move || {
            if let Some(shell) = shell.upgrade() {
                shell.finish_pending_handoff();
            }
        })) {
            if let Some(MigratedUi(mut ui)) = pending.take() {
                if let Some(session) = ui.host.session.as_mut() {
                    session.finish_platform_handoff();
                }
                self.ui.install_migrated(source.as_ref(), ui);
            }
            handoff.ui.complete_migration(source);
            drop(pending);
            self.finish(Err(BootError::Cancelled));
        }
        true
    }

    pub(super) fn finish_pending_handoff(self: &Arc<Self>) {
        let Some(handoff) = &self.handoff else {
            return;
        };
        if !handoff.platform.runs_on_current_thread() {
            return;
        }
        let pending = lock(&handoff.pending).take();
        if let Some(payload) = pending {
            payload.install(self, handoff.platform.as_ref());
            handoff.ui.complete_migration(Arc::clone(&handoff.platform));
            handoff.source.close();
            self.schedule();
        }
    }

    /// Ensures an in-flight `MigratedUi` (when shutdown races between `extract` on `ui-boot`
    /// and `finish_pending_handoff` on `platform`) is always dropped on an eligible owner thread
    /// (`platform` or `handoff.source` `ui-boot`) before `source.close()`, never on an arbitrary caller thread.
    pub(super) fn retire_pending_handoff(self: &Arc<Self>) {
        let Some(handoff) = &self.handoff else {
            return;
        };
        let Some(payload) = lock(&handoff.pending).take() else {
            return;
        };
        let drop_on_current = |payload: MigratedUi| {
            let mut ui = payload.0;
            if let Some(session) = ui.host.session.as_mut() {
                session.finish_platform_handoff();
            }
            drop(ui);
        };
        if handoff.platform.runs_on_current_thread() {
            handoff.ui.abort_migration(Arc::clone(&handoff.platform));
            drop_on_current(payload);
            self.finish(Ok(()));
            return;
        }
        if handoff.source.runs_on_current_thread() {
            handoff
                .ui
                .abort_migration(Arc::clone(&handoff.source) as Arc<dyn TaskRunner>);
            drop_on_current(payload);
            self.finish(Ok(()));
            return;
        }
        let fallback = Arc::clone(&handoff.source) as Arc<dyn TaskRunner>;
        handoff.ui.abort_migration(fallback);
        let slot = Arc::new(Mutex::new(Some(payload)));
        let shell = Arc::clone(self);
        let (done_tx, done_rx) = mpsc::channel();
        let source_slot = Arc::clone(&slot);
        let posted = handoff.source.post(Box::new(move || {
            if let Some(payload) = lock(&source_slot).take() {
                let mut ui = payload.0;
                if let Some(session) = ui.host.session.as_mut() {
                    session.finish_platform_handoff();
                }
                drop(ui);
            }
            let _ = done_tx.send(());
            shell.finish(Ok(()));
        }));
        if posted {
            let _ = done_rx.recv();
            return;
        }
        let shell = Arc::clone(self);
        let platform_slot = Arc::clone(&slot);
        let _ = handoff.platform.post(Box::new(move || {
            if let Some(payload) = lock(&platform_slot).take() {
                let mut ui = payload.0;
                if let Some(session) = ui.host.session.as_mut() {
                    session.finish_platform_handoff();
                }
                drop(ui);
            }
            shell.finish(Ok(()));
        }));
    }

    // UIKit/Android can synchronously retire a window from within a platform
    // callback while UiEngine is already borrowed. Raster only publishes back
    // to the UI queue, so this acknowledgement never needs the main loop.
    pub(super) fn retire_surface_on_raster(&self, id: SurfaceId) -> bool {
        let Some(slot) = lock(&self.remote_raster).clone() else {
            return false;
        };
        let inbox = Arc::clone(&self.inbox);
        let acks = Arc::clone(&self.acks);
        if slot.runner().runs_on_current_thread() {
            let Some(dropped) = slot.with(|graphics| surface_cmds::retire(graphics, id)) else {
                return false;
            };
            inbox.complete(Box::new(move |runtime| {
                surface_cmds::did_retire(runtime, id, dropped);
                Ok(false)
            }));
            acks.signal(id);
            return true;
        }
        Arc::clone(slot.runner()).post(Box::new(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                slot.with(|graphics| surface_cmds::retire(graphics, id))
            }));
            inbox.complete(Box::new(move |runtime| match result {
                Ok(dropped) => {
                    surface_cmds::did_retire(runtime, id, dropped.unwrap_or(false));
                    Ok(false)
                }
                Err(_) => Err(BootError::Panicked),
            }));
            acks.signal(id);
        }))
    }

    fn finish(&self, result: Result<(), BootError>) {
        self.ready.store(false, Ordering::Release);
        let retired = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.ui.clear()));
        let result = if retired.is_err() {
            Err(BootError::Panicked)
        } else {
            result
        };
        lock(&self.remote_raster).take();
        if let Some((ui, raster)) = &self.owned_threads {
            ui.close();
            raster.close();
        }
        lock(&self.worker_pool).take();
        let exit = lock(&self.exit).take();
        if let Some((guard, on_exit)) = exit {
            guard.finish(result.clone());
            on_exit(result);
        }
    }
}

fn run_boot(
    boot: Boot,
    fonts: StartupFonts,
    collect_fonts_ms: f64,
    worker_pool: &crate::host::WorkerPool,
    shell: &Arc<WindowRuntime>,
    runners: TaskRunners,
    startup: &Startup,
) -> Result<UiEngine, BootError> {
    let inbox = &shell.inbox;
    let trace_path = boot.config.trace_output_path.clone();
    #[cfg(any(debug_assertions, feature = "devtools-server"))]
    let remote = crate::host::diagnostics::remote::Config::configured(
        &boot.config.devtools,
        boot.plugin_services.paths.cache_dir().ok(),
    );
    #[cfg(any(debug_assertions, feature = "devtools-server"))]
    let remote_enabled = remote.is_some();
    #[cfg(not(any(debug_assertions, feature = "devtools-server")))]
    let remote_enabled = false;
    let profile = TelemetryProfile::resolve(
        boot.config.telemetry_profile,
        boot.config.telemetry_explicit,
        boot.devtools.is_some(),
        remote_enabled,
    );
    let telemetry = boot.devtools.clone().or_else(|| {
        (profile != TelemetryProfile::Off || trace_path.is_some() || remote_enabled)
            .then(|| Arc::new(DiagnosticsStore::new()))
    });
    if let Some(hub) = &telemetry {
        hub.set_profile(profile);
        hub.set_raw_headers(boot.config.raw_headers);
    }
    let enable_gpu_timing =
        trace_path.is_some() || remote_enabled || profile == TelemetryProfile::GpuAndTimeline;
    if telemetry.is_some() || boot.inspect.is_some() || boot.inspect_dir.is_some() {
        mono_ns();
    }
    let capture_runner = worker_pool.background_runner();
    crate::host::log_sub::install(telemetry.clone());
    #[cfg(any(debug_assertions, feature = "devtools-server"))]
    let remote = match (remote, telemetry.clone()) {
        (Some(config), Some(hub)) => {
            match crate::host::diagnostics::remote::Server::start(
                worker_pool.handle(),
                config,
                &boot.config.devtools,
                boot.services.app_display_name(),
                hub,
                Poster::from_shell(Arc::clone(inbox), shell),
            ) {
                Ok(server) => Some(server),
                Err(error) => {
                    tracing::warn!(target: "impasto::devtools", %error, "DevTools listener unavailable");
                    None
                }
            }
        }
        _ => None,
    };
    let upload = Arc::new(Mutex::new(None));
    if let Some(hub) = telemetry.as_ref() {
        install_panic_hook(Arc::clone(hub));
    }
    let changed = Arc::downgrade(inbox);
    let registry = embedder::plugin::image::ImageRegistry::new(move |scheme| {
        if let Some(inbox) = changed.upgrade() {
            inbox.post(Command::ImageSchemeChanged(scheme.to_owned()));
        }
    });
    let (load_image, image_service) = images::service::start(
        worker_pool,
        registry.clone(),
        Arc::clone(&boot.decoder),
        Arc::new(InboxImageSink::new(Arc::downgrade(inbox))),
        Arc::clone(&upload),
        telemetry.clone(),
        boot.plugin_services.paths.cache_dir().ok(),
    )?;
    let startup_capture = trace_path.zip(telemetry.clone()).and_then(|(path, hub)| {
        let id = hub.begin_capture(
            Some((path, true)),
            crate::host::diagnostics::store::CaptureOptions::from_config(boot.config.trace_capture),
        )?;
        Some((id, hub))
    });
    let runtime = open_ui(
        boot,
        fonts,
        collect_fonts_ms,
        worker_pool,
        shell,
        startup,
        runners,
        RenderLinks {
            registry,
            load_image,
            image_service,
            upload,
            telemetry,
            enable_gpu_timing,
            #[cfg(any(debug_assertions, feature = "devtools-server"))]
            remote,
        },
    );
    if let Some((id, hub)) = startup_capture {
        if runtime.is_ok() {
            capture_runner.post_delayed(Duration::from_secs(5), Box::new(move || {
                match hub.finish_trace(id) {
                    Ok(path) => tracing::info!(target: "impasto::trace", path = %path.display(), "trace exported"),
                    Err(error) => tracing::warn!(target: "impasto::trace", %error, "trace export failed"),
                }
            }));
        } else {
            hub.cancel_capture(id);
        }
    }
    runtime
}

struct RenderLinks {
    registry: embedder::plugin::image::ImageRegistry,
    load_image: ImageLoader,
    image_service: Arc<images::ImageService>,
    telemetry: Option<Arc<DiagnosticsStore>>,
    enable_gpu_timing: bool,
    #[cfg(any(debug_assertions, feature = "devtools-server"))]
    remote: Option<crate::host::diagnostics::remote::Server>,
    upload: Arc<Mutex<Option<crate::raster::TextureFactory>>>,
}

struct StartupFonts {
    family: String,
    primary: Arc<[u8]>,
    extras: Vec<(String, Arc<[u8]>)>,
    system_aliases: &'static [(&'static str, &'static [&'static str])],
}

fn collect_fonts(boot: &Boot) -> Result<StartupFonts, BootError> {
    let family = boot.font_family.clone();
    let primary = boot
        .services
        .shared_font(&family)
        .ok_or_else(|| BootError::Font(family.clone()))?;
    let extras = boot
        .services
        .extra_fonts()
        .into_iter()
        .map(|(name, bytes)| (name, Arc::from(bytes)))
        .collect();
    let system_aliases = boot.services.system_font_aliases();
    Ok(StartupFonts {
        family,
        primary,
        extras,
        system_aliases,
    })
}

fn init_startup_shaper(
    fonts: StartupFonts,
) -> Result<
    (
        crate::raster::FontLibrary,
        Rc<RefCell<crate::raster::SkiaShaper>>,
    ),
    BootError,
> {
    let StartupFonts {
        family,
        primary,
        extras,
        system_aliases,
    } = fonts;
    let library = crate::raster::FontLibrary::new();
    let mut shaper = crate::raster::SkiaShaper::new(library.clone());
    if !shaper.register_shared(&family, primary) {
        return Err(BootError::Font(family));
    }
    for (family, bytes) in extras {
        shaper.register_shared(&family, bytes);
    }
    for &(alias, candidates) in system_aliases {
        shaper.register_system_alias(alias, candidates);
    }
    Ok((library, Rc::new(RefCell::new(shaper))))
}

type ReadySignal = mpsc::Receiver<Result<f64, BootError>>;

struct RasterSpawnConfig<'a> {
    runtime: tokio::runtime::Handle,
    open: Box<
        dyn FnOnce(
                crate::raster::FontLibrary,
            ) -> Result<crate::raster::Rasterizer, crate::raster::Status>
            + Send,
    >,
    open_surface: crate::host::OpenSurface,
    split: bool,
    runners: &'a TaskRunners,
    inbox: &'a Arc<Inbox>,
    library: crate::raster::FontLibrary,
    aliases: &'a Arc<Mutex<images::AliasIndex>>,
    links: &'a RenderLinks,
    performance_hint: Option<Arc<dyn crate::host::FramePerformanceHint>>,
}

fn spawn_raster_port(
    config: RasterSpawnConfig<'_>,
) -> Result<(RasterPort, Option<ReadySignal>, Option<f64>), BootError> {
    let RasterSpawnConfig {
        runtime,
        open,
        open_surface,
        split,
        runners,
        inbox,
        library,
        aliases,
        links,
        performance_hint,
    } = config;
    let raster_busy = Arc::new(crate::host::watchdog::Busy::new());
    if split {
        crate::host::watchdog::spawn(
            &runtime,
            "raster",
            Arc::downgrade(&raster_busy),
            links.telemetry.clone(),
        );
    }
    let raster_clock = Arc::clone(&runners.raster);
    let surface_gate = inbox.surface_gate();
    let raster_aliases = Arc::clone(aliases);
    let enable_gpu_timing = links.enable_gpu_timing;
    let telemetry = links.telemetry.clone();
    let load_image = Arc::clone(&links.load_image);
    let upload = Arc::clone(&links.upload);
    let create = move || {
        let started = Instant::now();
        let mut raster = open(library).map_err(BootError::Engine)?;
        if enable_gpu_timing {
            raster.enable_gpu_timing();
        }
        if let Some(hub) = telemetry {
            raster.set_gpu_timing_sink(Some(Arc::new(move |update| {
                hub.patch_gpu_timing(update);
            })));
        }
        let open_ms = elapsed_ms(started);
        Ok::<_, BootError>((
            RasterEngine::new(RasterEngineConfig {
                raster: Rc::new(RefCell::new(raster)),
                surfaces: SurfaceLifecycle::with_gate(surface_gate),
                open_surface,
                aliases: raster_aliases,
                load_image,
                upload,
                clock: raster_clock,
                busy: raster_busy,
                performance_hint,
            }),
            open_ms,
        ))
    };
    if split {
        let slot = Arc::new(ThreadBound::<RasterEngine>::new(Arc::clone(
            &runners.raster,
        )));
        let target = Arc::clone(&slot);
        let wakeup_slot = Arc::downgrade(&slot);
        let wakeup_runner = Arc::clone(&runners.raster);
        let pending_poll = Arc::new(AtomicBool::new(false));
        let wakeup: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            if pending_poll.swap(true, Ordering::AcqRel) {
                return;
            }
            let Some(slot) = wakeup_slot.upgrade() else {
                return;
            };
            let flag = Arc::clone(&pending_poll);
            wakeup_runner.post(Box::new(move || {
                flag.store(false, Ordering::Release);
                slot.with(RasterEngine::poll_retired_leases);
            }));
        });
        let (ready, response) = mpsc::sync_channel(1);
        runners.raster.post(Box::new(move || {
            let result = create().map(|(raster, open_ms)| {
                raster.set_retirement_wakeup(Some(wakeup));
                target.install(raster);
                open_ms
            });
            let _ = ready.send(result);
        }));
        Ok((RasterPort::Remote(slot), Some(response), None))
    } else {
        let (raster, open_ms) = create()?;
        let queue = Arc::downgrade(inbox);
        raster.set_retirement_wakeup(Some(Arc::new(move || {
            if let Some(queue) = queue.upgrade() {
                queue.post(Command::PollRetiredTextures);
            }
        })));
        Ok((RasterPort::Local(Box::new(raster)), None, Some(open_ms)))
    }
}

fn build_module_config(
    runtime: tokio::runtime::Handle,
    registry: Arc<crate::session::ModuleRegistry>,
    runners: &TaskRunners,
    inbox: &Arc<Inbox>,
    decoder: &Arc<dyn ImageDecoder>,
    services: &dyn crate::host::Services,
    has_platform_runner: bool,
) -> crate::session::ModuleConfig {
    let inbox_post = Arc::clone(inbox);
    let clock = Arc::clone(&runners.ui);
    let decoder = Arc::clone(decoder);
    crate::session::ModuleConfig {
        registry,
        exec: Arc::new(crate::host::RtExec {
            runtime,
            io: Arc::clone(&runners.io),
            main: has_platform_runner.then(|| Arc::clone(&runners.platform)),
        }),
        settle: crate::host::settle_factory(Arc::clone(inbox)),
        post_delivery: Some(Arc::new(move |delivery| {
            inbox_post.post(Command::JsIo(delivery));
        })),
        transport_clock: Some(Arc::new(move || {
            crate::host::timing::ms_i64(clock.monotonic_ms())
        })),
        asset_reader: Some(Arc::new(move |relative, limit| {
            decoder.read_packaged_asset(relative, limit)
        })),
        platform_view_capabilities: services.platform_view_capabilities_fn(),
        script_execution: if runners.ui.queue_id() == runners.platform.queue_id()
            && has_platform_runner
        {
            crate::session::ScriptExecution::PlatformUi
        } else {
            crate::session::ScriptExecution::DedicatedUi
        },
    }
}

fn bind_vsync_routing(
    vsync: &Arc<dyn crate::host::Vsync>,
    shell: &Arc<WindowRuntime>,
    runners: &TaskRunners,
    graphics: &RasterPort,
    compositor_mode: &Arc<compositor_animation::CompositorMode>,
) {
    let frame_shell = Arc::downgrade(shell);
    let platform = Arc::clone(&runners.platform);
    let inbox_frames = Arc::clone(&shell.inbox);
    let frame_clock = Arc::clone(&runners.ui);
    let route_mode = Arc::downgrade(compositor_mode);
    let render_queue = match graphics {
        RasterPort::Remote(slot) => Some(Arc::downgrade(slot)),
        RasterPort::Local(_) => None,
    };
    vsync.bind(Arc::new(move |token, mut time| {
        time.mono_ms = frame_clock.monotonic_ms();
        if compositor_animation::CompositorMode::is_raster_token(token) {
            if let Some(slot) = render_queue.as_ref().and_then(Weak::upgrade)
                && let Some(route_mode) = route_mode.upgrade()
            {
                route_mode.route(&slot, &inbox_frames, token, time);
            }
            return;
        }
        let inline = frame_shell.upgrade().filter(|shell| {
            platform.runs_on_current_thread()
                && shell.ui.runner().runs_on_current_thread()
                && !shell.draining.load(Ordering::Acquire)
        });
        let command = Command::Frame { token, time };
        if let Some(shell) = inline {
            inbox_frames.post_inline_frame(command);
            shell.drain(64);
        } else {
            inbox_frames.post(command);
        }
    }));
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal boot helper threading measured startup phase durations"
)]
fn open_ui(
    boot: Boot,
    fonts: StartupFonts,
    collect_fonts_ms: f64,
    worker_pool: &crate::host::WorkerPool,
    shell: &Arc<WindowRuntime>,
    startup: &Startup,
    runners: TaskRunners,
    links: RenderLinks,
) -> Result<UiEngine, BootError> {
    startup.checkpoint()?;
    let inbox = &shell.inbox;
    let services = boot.services;
    let split = runners.ui.queue_id() != runners.raster.queue_id();
    let shaper_started = Instant::now();
    let (library, shaper) = init_startup_shaper(fonts)?;
    let shaper_init_ms = elapsed_ms(shaper_started);
    let aliases = Arc::new(Mutex::new(images::AliasIndex::default()));
    let performance_hint = services.performance_hint();
    let (graphics, raster_ready, local_raster_open_ms) = spawn_raster_port(RasterSpawnConfig {
        runtime: worker_pool.handle(),
        open: boot.open_raster,
        open_surface: boot.open_surface,
        split,
        runners: &runners,
        inbox,
        library,
        aliases: &aliases,
        links: &links,
        performance_hint: performance_hint.clone(),
    })?;
    startup.checkpoint()?;
    let open = match boot.launch {
        Launch::Session(open) => open,
        Launch::Migrating(factory) => factory.0,
    };
    let parts = crate::host::SessionOpen {
        shaper: Box::new(Rc::clone(&shaper)),
        log: console_log(),
    };
    let window_session = services.window_session();
    let window = Arc::new(Poster::from_shell(Arc::clone(inbox), shell));
    struct BootPosterSink(Poster);
    impl embedder::PlatformCommandSink for BootPosterSink {
        fn post(&self, command: embedder::PlatformCommand) {
            self.0.post(command.into());
        }

        fn post_batch(&self, commands: &mut dyn Iterator<Item = embedder::PlatformCommand>) {
            self.0.post_batch(commands.map(Command::from));
        }

        #[cfg(debug_assertions)]
        fn post_development(&self, command: embedder::PlatformCommand) -> bool {
            self.0.post_development(command.into())
        }
    }
    window_session.connect(&Arc::new(embedder::Poster::new(Arc::new(BootPosterSink(
        (*window).clone(),
    )))));
    let bindings = crate::host::plugins::WindowBindings {
        images: links.registry,
        initial_url: crate::session::shared_read(&boot.launch_url),
        session: window_session,
        restoration: services.restoration(),
        diagnostics: links.telemetry.clone(),
        snapshot: crate::host::diagnostics::snapshot::SnapshotConfig {
            source_map: boot.devtools_source_map,
            os_version: boot
                .devtools
                .as_ref()
                .map_or_else(String::new, |_| host_os_version()),
            dump: boot.config.dump_path,
            project_root: boot.config.devtools.project_root,
            framework_root: boot.config.devtools.framework_root,
            editor: boot.config.devtools.editor,
            trace_capture: boot.config.trace_capture,
        },
    };
    let has_platform_runner = boot.platform_runner.is_some();
    let plugins_started = Instant::now();
    let (registry, plugins) = crate::host::plugins::attach(crate::host::plugins::AttachPlugins {
        plugins: boot.plugins,
        modules: boot.modules,
        services: boot.plugin_services,
        bindings,
        inbox,
        runtime_handle: worker_pool.handle(),
        io: Arc::clone(&runners.io),
        main: has_platform_runner.then(|| Arc::clone(&runners.platform)),
    })?;
    let plugins_attach_ms = elapsed_ms(plugins_started);
    let registry = Arc::new(registry);
    let host = build_module_config(
        worker_pool.handle(),
        Arc::clone(&registry),
        &runners,
        inbox,
        &boot.decoder,
        &*services,
        has_platform_runner,
    );
    startup.checkpoint()?;
    let js_started = Instant::now();
    let session = open(parts, host);
    let js_open_ms = elapsed_ms(js_started);
    startup.checkpoint()?;
    let session = match session {
        Ok(mut opened) => {
            opened.set_window_drag_regions_enabled(services.supports_window_drag_regions());
            Some(opened)
        }
        Err(error) => {
            let error = BootError::Session(error);
            tracing::error!(target: "impasto::session", %error, "session did not open");
            return Err(error);
        }
    };
    let raster_wait_started = Instant::now();
    let raster_open_ms = if let Some(ready) = raster_ready {
        ready.recv().map_err(|_| BootError::Panicked)??
    } else {
        local_raster_open_ms.unwrap_or(0.0)
    };
    let raster_wait_ms = elapsed_ms(raster_wait_started);
    let boot_ready_ms = mono_ns() as f64 / 1_000_000.0;
    let emit_stderr = boot.config.startup_timing;
    tracing::info!(
        target: "impasto::startup",
        prepare_ms = startup.prepare_ms,
        collect_fonts_ms,
        shaper_init_ms,
        raster_open_ms,
        plugins_attach_ms,
        js_open_ms,
        raster_wait_ms,
        boot_ready_ms,
        "boot_ready"
    );
    let compositor_mode = Arc::new(compositor_animation::CompositorMode::default());
    bind_vsync_routing(&boot.vsync, shell, &runners, &graphics, &compositor_mode);
    let busy = Arc::new(crate::host::watchdog::Busy::new());
    crate::host::watchdog::spawn(
        &worker_pool.handle(),
        "ui",
        Arc::downgrade(&busy),
        boot.devtools.clone(),
    );
    let queue_placement = if !split {
        "shared"
    } else if runners.ui.queue_id() == runners.platform.queue_id() {
        if has_platform_runner {
            "platform-ui"
        } else {
            "dedicated-ui"
        }
    } else {
        "ui-boot"
    };
    let compositor_enabled = split && boot.config.compositor_enabled;
    let mut diagnostics = DiagnosticsState::new(
        links.telemetry,
        boot.inspect,
        boot.inspect_dir,
        boot.dump_list,
        frame_listeners(),
        (boot.config.fps_reporter || boot.config.fps_output_path.is_some()).then(|| {
            Arc::new(Mutex::new(crate::host::timing::FpsReporter::with_output(
                boot.config.fps_output_path.as_deref(),
            )))
        }),
    );
    #[cfg(any(debug_assertions, feature = "devtools-server"))]
    diagnostics.attach_remote(links.remote, boot.config.devtools.console_eval);
    Ok(UiEngine {
        inbox: Arc::clone(inbox),
        graphics,
        busy,
        loop_state: super::FrameLoopState {
            frames: FramePipeline::default(),
            scheduler: FrameScheduler::new(),
            vsync: boot.vsync,
            power_source: crate::host::PowerSource::default(),
            last_vsync: None,
            frame_number: 0,
            interaction: None,
            queue_placement,
            wake: WakeTimer::new(runners.ui, Arc::clone(inbox)),
            compositor: CompositorState::new(compositor_mode, compositor_enabled),
            surface: SurfaceState::new(),
            performance_hint,
            startup: Some(StartupTimings {
                emit_stderr,
                prepare_ms: startup.prepare_ms,
                collect_fonts_ms,
                shaper_init_ms,
                raster_open_ms,
                plugins_attach_ms,
                js_open_ms,
                raster_wait_ms,
                boot_ready_ms,
                surface_open_ms: None,
                surface_ready_at_ms: None,
            }),
        },
        host: super::SessionHost {
            shaper,
            services,
            session,
            registry,
            plugins,
            _window: window,
            latest: None,
            input: Input::new(),
            idle_gc: idle_gc::IdleGc::default(),
            images: ImageState::new(aliases, Some(links.image_service)),
            accessibility: AccessibilityState::new(false),
            diagnostics,
        },
    })
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, mpsc};
    use std::time::Duration;

    use super::{BootError, dispatch_panic_to_hubs, install_panic_hook, start_async_with_exit};

    #[test]
    fn panic_hook_dispatches_to_multiple_hubs_without_leaking_dropped_ones() {
        let first = Arc::new(crate::host::diagnostics::DiagnosticsStore::new());
        let second = Arc::new(crate::host::diagnostics::DiagnosticsStore::new());
        let first_weak = Arc::downgrade(&first);

        install_panic_hook(Arc::clone(&first));
        install_panic_hook(Arc::clone(&second));
        dispatch_panic_to_hubs("boom-both", "bt-1");

        assert!(
            first
                .errors_since(0)
                .1
                .iter()
                .any(|entry| entry.message.contains("boom-both"))
        );
        assert!(
            second
                .errors_since(0)
                .1
                .iter()
                .any(|entry| entry.message.contains("boom-both"))
        );

        drop(first);
        assert!(
            first_weak.upgrade().is_none(),
            "panic hook registry must not leak the first DiagnosticsStore"
        );

        let third = Arc::new(crate::host::diagnostics::DiagnosticsStore::new());
        install_panic_hook(Arc::clone(&third));
        dispatch_panic_to_hubs("boom-remaining", "bt-2");
        assert!(
            second
                .errors_since(0)
                .1
                .iter()
                .any(|entry| entry.message.contains("boom-remaining"))
        );
        assert!(
            third
                .errors_since(0)
                .1
                .iter()
                .any(|entry| entry.message.contains("boom-remaining"))
        );
    }

    #[test]
    fn shared_worker_pool_survives_startup_failure_and_window_close_until_last_owner_drops() {
        let runtime = crate::host::WorkerPool::new().expect("host runtime");
        let weak = runtime.downgrade();
        let timeout = Duration::from_secs(5);

        // Window 1 fails during preparation on the worker pool while Window 2 keeps the runtime alive.
        let (status_tx, status_rx) = mpsc::channel();
        let (exit_tx, exit_rx) = mpsc::channel();
        let link1 = start_async_with_exit(
            runtime.clone(),
            || Err(BootError::Platform("injected startup failure".into())),
            move |res| {
                let _ = status_tx.send(res);
            },
            move |res| {
                let _ = exit_tx.send(res);
            },
        )
        .expect("start_async_with_exit");
        assert!(matches!(
            status_rx.recv_timeout(timeout),
            Ok(Err(BootError::Platform(_)))
        ));
        assert!(matches!(
            exit_rx.recv_timeout(timeout),
            Ok(Err(BootError::Platform(_)))
        ));
        let _ = link1.shutdown_and_join();

        // Surviving window still runs tasks on the shared WorkerPool.
        let (done_tx, done_rx) = mpsc::channel();
        runtime.handle().spawn(async move {
            let _ = done_tx.send(42u32);
        });
        assert_eq!(done_rx.recv_timeout(timeout).expect("surviving task"), 42);
        assert!(weak.upgrade().is_some());

        // Dropping the last strong WorkerPool releases the pool cleanly.
        drop(runtime);
        assert!(weak.upgrade().is_none());
    }
}
