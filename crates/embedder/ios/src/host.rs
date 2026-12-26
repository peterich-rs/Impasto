//! `ImpastoIOSHost` lifecycle, handle table, and main-thread dispatch guard.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use dispatch2::{DispatchQueue, DispatchTime};
use embedder::{Boot, BootError, CancelHook, Command, Link, Restoration, SurfaceId, WindowSession};
use engine::session::{Insets, Metrics};
use objc2::MainThreadMarker;
use raster::Rasterizer;

use crate::bundle;
use crate::compositor::Compositor;
#[cfg(debug_assertions)]
use crate::dev::{DevelopmentConfig, IosDevelopment};
use crate::events::{Event, Events};
use crate::services::HostServices;
use crate::surface::{MetalSurface, RetainedLayer, SurfaceStatus};
use crate::vsync::DisplayLink;

pub struct ImpastoIOSHost {
    pub(crate) link: Link,
    pub(crate) clock: Arc<DisplayLink>,
    pub(crate) status: Arc<SurfaceStatus>,
    // Only UIKit adds/removes entries. The exit callback keeps the registry
    // alive across an asynchronous close, including startup cancellation.
    pub(crate) layers: Arc<Mutex<HashMap<SurfaceId, RetainedLayer>>>,
    pub(crate) viewport: Mutex<Option<Metrics>>,
    pub(crate) restoration: Restoration,
    pub(crate) platform: impasto::os::NativeChannel,
    pub(crate) native_events: impasto::os::NativeEventChannel,
    pub(crate) compositor: Arc<Compositor>,
    #[cfg(debug_assertions)]
    pub(crate) development: Option<IosDevelopment>,
}

pub struct ImpastoIOSWindowGroup {
    session: WindowSession,
    worker_pool: Mutex<embedder::WeakWorkerPool>,
}

impl ImpastoIOSWindowGroup {
    pub(crate) fn new() -> Self {
        Self {
            session: WindowSession::default(),
            worker_pool: Mutex::new(embedder::WeakWorkerPool::new()),
        }
    }

    pub(crate) fn session(&self) -> WindowSession {
        self.session.clone()
    }

    pub(crate) fn worker_pool(&self) -> Result<embedder::WorkerPool, BootError> {
        let mut slot = self
            .worker_pool
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(existing) = slot.upgrade() {
            return Ok(existing);
        }
        let created = embedder::WorkerPool::new()?;
        *slot = created.downgrade();
        Ok(created)
    }
}

impl ImpastoIOSHost {
    pub(crate) fn start(
        root: PathBuf,
        initial_url: Option<String>,
        saved: Option<String>,
        window_group: WindowSession,
        worker_pool: embedder::WorkerPool,
        events: Arc<Events>,
    ) -> Result<Self, BootError> {
        let _ = embedder::mono_ns();
        #[cfg(debug_assertions)]
        let development =
            DevelopmentConfig::read().map_err(|error| BootError::Platform(error.to_string()))?;
        let status = Arc::new(SurfaceStatus::default());
        let layers = Arc::new(Mutex::new(HashMap::new()));
        let clock = Arc::new(DisplayLink::new(Arc::clone(&events)));
        let launch_url = engine::session::shared(initial_url);
        let boot_status = Arc::clone(&status);
        let boot_events = Arc::clone(&events);
        let boot_clock = Arc::clone(&clock);
        let compositor = Arc::new(Compositor::default());
        let boot_compositor = Arc::clone(&compositor);
        let ready_events = Arc::clone(&events);
        let exit_layers = Arc::clone(&layers);
        let started = Arc::new(AtomicBool::new(false));
        let exit_started = Arc::clone(&started);
        let restore_events = Arc::clone(&events);
        let restoration = Restoration::new_notifying(saved, move || {
            restore_events.send(Event::RestorationChanged, 0, None);
        });
        let boot_restoration = restoration.clone();
        let platform_events = Arc::clone(&events);
        let platform = impasto::os::NativeChannel::new(move |id, operation, payload| {
            let request =
                serde_json::json!({ "operation": operation, "payload": payload }).to_string();
            platform_events.send(Event::ServiceRequest, id, Some(&request));
            true
        });
        let boot_platform = platform.clone();
        let exit_platform = platform.clone();
        let native_events = impasto::os::NativeEventChannel::new(platform.clone());
        let boot_native_events = native_events.clone();
        let exit_native_events = native_events.clone();
        let link = embedder::start_async_with_exit(
            worker_pool,
            move || {
                let app = bundle::prepare(root, boot_platform, boot_native_events)?;
                let pipeline_cache_dir = app
                    .plugin_services
                    .paths
                    .cache_dir()
                    .ok()
                    .map(|dir| dir.join("impasto-pipeline-cache"));
                Ok(Boot {
                    font_family: app.font_family.clone(),
                    launch: app.launch,
                    services: Box::new(HostServices::new(
                        app.font_family,
                        app.font,
                        Arc::clone(&boot_events),
                        boot_restoration,
                        window_group,
                        Arc::clone(&boot_compositor),
                    )),
                    vsync: boot_clock,
                    decoder: app.decoder,
                    modules: app.modules,
                    plugins: app.plugins,
                    plugin_services: app.plugin_services,
                    platform_runner: Some(embedder::PlatformTaskRunner::new_cancellable(
                        Arc::new(|work| DispatchQueue::main().exec_async(work)),
                        schedule_ios_main_after,
                        || MainThreadMarker::new().is_some(),
                    )),
                    launch_url,
                    open_raster: Box::new(move |fonts| {
                        let mut raster =
                            Rasterizer::create(raster::RasterOptions::default(), fonts)?;
                        if let Some(directory) = &pipeline_cache_dir {
                            // SAFETY: `pipeline_cache_dir` is an app-private subdirectory under
                            // iOS `NSSearchPathDirectory::CachesDirectory`.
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
                            Arc::clone(&boot_status),
                            Arc::clone(&boot_events),
                            Arc::clone(&boot_compositor),
                        )?))
                    }),
                    dump_list: false,
                    inspect: None,
                    log_dir: None,
                    devtools: app
                        .devtools
                        .then(|| Arc::new(embedder::DiagnosticsStore::new())),
                    devtools_source_map: None,
                    inspect_dir: None,
                    config: embedder::HostConfig::from_lookup(|key| std::env::var_os(key)),
                })
            },
            move |result| match result {
                Ok(()) => {
                    started.store(true, Ordering::Release);
                    ready_events.send(Event::Ready, 0, None);
                }
                Err(error) => ready_events.failed(&error),
            },
            move |result| {
                exit_native_events.close();
                exit_platform.close();
                // The common host has stopped using all surface pointers.
                exit_layers
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clear();
                if exit_started.load(Ordering::Acquire)
                    && let Err(error) = result
                {
                    events.failed(&error);
                }
                events.send(Event::Closed, 0, None);
            },
        )?;
        #[cfg(debug_assertions)]
        let development = development
            .map(|config| config.start(&link))
            .transpose()
            .map_err(|error| BootError::Platform(error.to_string()))?;
        Ok(Self {
            link,
            clock,
            status,
            layers,
            viewport: Mutex::new(None),
            restoration,
            platform,
            native_events,
            compositor,
            #[cfg(debug_assertions)]
            development,
        })
    }

    pub(crate) fn current_surface(&self, id: u64) -> bool {
        id != 0 && self.status.active.load(Ordering::Acquire) == id
    }

    pub(crate) fn update_viewport(&self, id: u64, metrics: Metrics) {
        *self
            .viewport
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(metrics);
        self.link.post(Command::SurfaceChanged {
            id: SurfaceId(id),
            pixels: embedder::pixel_size(metrics),
            metrics,
        });
    }

    pub(crate) fn shutdown(&self) {
        self.native_events.close();
        self.platform.close();
        self.compositor.reset(0);
        self.status.visible.store(false, Ordering::Release);
        self.status.active.store(0, Ordering::Release);
        self.link.request_shutdown();
    }
}

static NEXT_HOST_HANDLE: AtomicUsize = AtomicUsize::new(1);
static HOSTS: LazyLock<RwLock<HashMap<usize, Arc<ImpastoIOSHost>>>> =
    LazyLock::new(|| RwLock::new(HashMap::new()));

pub(crate) fn register_host(host: ImpastoIOSHost) -> *mut ImpastoIOSHost {
    let mut id = NEXT_HOST_HANDLE.fetch_add(1, Ordering::Relaxed);
    if id == 0 {
        id = NEXT_HOST_HANDLE.fetch_add(1, Ordering::Relaxed);
    }
    HOSTS
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(id, Arc::new(host));
    ptr::with_exposed_provenance_mut(id)
}

pub(crate) fn remove_host(host: *mut ImpastoIOSHost) -> Option<Arc<ImpastoIOSHost>> {
    if MainThreadMarker::new().is_none() || host.is_null() {
        return None;
    }
    HOSTS
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(&host.addr())
}

/// Used only by synchronous C entry points. Looks up an `Arc<ImpastoIOSHost>`
/// from the handle table and releases the read lock before calling `work`, so
/// a re-entrant `impasto_ios_close` (e.g. inside `Event::PlatformViews`) removes
/// the handle without freeing `ImpastoIOSHost` while this frame is on the stack.
///
/// # Safety
/// The opaque pointer must come from `impasto_ios_start*` or be null.
pub(crate) unsafe fn with_host<T: Default>(
    host: *mut ImpastoIOSHost,
    work: impl FnOnce(&ImpastoIOSHost) -> T,
) -> T {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if MainThreadMarker::new().is_none() || host.is_null() {
            return T::default();
        }
        let id = host.addr();
        let entry = HOSTS
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&id)
            .cloned();
        entry.as_deref().map_or_else(T::default, work)
    }))
    .unwrap_or_default()
}

#[derive(Default)]
struct IosTimerState {
    timers: BTreeMap<(Instant, u64), embedder::Task>,
    next: u64,
    armed_gen: u64,
    armed_deadline: Option<Instant>,
}

struct IosMainTimerQueue {
    state: Mutex<IosTimerState>,
}

impl IosMainTimerQueue {
    fn shared() -> &'static Arc<Self> {
        static QUEUE: OnceLock<Arc<IosMainTimerQueue>> = OnceLock::new();
        QUEUE.get_or_init(|| {
            Arc::new(Self {
                state: Mutex::default(),
            })
        })
    }

    fn schedule(self: &Arc<Self>, delay: Duration, work: embedder::Task) -> Option<CancelHook> {
        let now = Instant::now();
        let deadline = now.checked_add(delay)?;
        let (key, arm_gen) = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let id = state.next;
            state.next = id.wrapping_add(1);
            let key = (deadline, id);
            state.timers.insert(key, work);
            let arm_gen = if state.armed_deadline.is_none_or(|armed| deadline < armed) {
                state.armed_gen = state.armed_gen.wrapping_add(1);
                state.armed_deadline = Some(deadline);
                Some(state.armed_gen)
            } else {
                None
            };
            (key, arm_gen)
        };
        if let Some(generation) = arm_gen {
            self.arm_dispatch(delay, generation);
        }
        let queue = Arc::downgrade(self);
        Some(Box::new(move || {
            if let Some(queue) = queue.upgrade() {
                queue.cancel(key);
            }
        }))
    }

    fn cancel(&self, key: (Instant, u64)) {
        let removed = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let removed = state.timers.remove(&key);
            if state.timers.is_empty() {
                state.armed_gen = state.armed_gen.wrapping_add(1);
                state.armed_deadline = None;
            }
            removed
        };
        drop(removed);
    }

    fn arm_dispatch(self: &Arc<Self>, delay: Duration, generation: u64) {
        let when = DispatchTime::try_from(delay).unwrap_or(DispatchTime::FOREVER);
        let queue = Arc::clone(self);
        let _ = DispatchQueue::main().after(when, move || {
            queue.fire(generation);
        });
    }

    fn fire(self: &Arc<Self>, generation: u64) {
        let (due, next_arm) = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if state.armed_gen != generation {
                return;
            }
            let now = Instant::now();
            let mut due = Vec::new();
            while state
                .timers
                .first_key_value()
                .is_some_and(|(&(when, _), _)| when <= now)
            {
                if let Some((_, task)) = state.timers.pop_first() {
                    due.push(task);
                }
            }
            let next_arm = if let Some((&(next_when, _), _)) = state.timers.first_key_value() {
                state.armed_gen = state.armed_gen.wrapping_add(1);
                state.armed_deadline = Some(next_when);
                Some((next_when.saturating_duration_since(now), state.armed_gen))
            } else {
                state.armed_deadline = None;
                None
            };
            (due, next_arm)
        };
        if let Some((delay, next_gen)) = next_arm {
            self.arm_dispatch(delay, next_gen);
        }
        for task in due {
            task();
        }
    }
}

fn schedule_ios_main_after(delay: Duration, work: embedder::Task) -> Option<CancelHook> {
    IosMainTimerQueue::shared().schedule(delay, work)
}

pub(crate) fn metrics(width: f32, height: f32, scale: f32, padding: Insets) -> Option<Metrics> {
    if [width, height, scale]
        .into_iter()
        .any(|v| !v.is_finite() || v <= 0.0)
        || [padding.left, padding.top, padding.right, padding.bottom]
            .into_iter()
            .any(|v| !v.is_finite() || v < 0.0)
    {
        return None;
    }
    Some(Metrics::from_insets(
        width,
        height,
        scale,
        padding,
        Insets::default(),
    ))
}
