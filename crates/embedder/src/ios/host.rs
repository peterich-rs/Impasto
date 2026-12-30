//! iOS 4-object runtime handles (`IosRuntimeObj` / `IosWindowObj` /
//! `IosSurfaceObj` / `IosScriptObj` / `IosSharedStateGroupObj`) and main-thread
//! timer queue. Zero global `HOSTS` tables — all handles are caller-owned opaque
//! `Arc` pointers managed via [`crate::ffi_handles`].

use std::collections::{BTreeMap, HashMap};
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use dispatch2::{DispatchQueue, DispatchTime};
use objc2::MainThreadMarker;

use crate::plugin::os::{NativeChannel, NativeEventChannel};
use crate::types::{Insets, Metrics, PlatformSettings, Rect};
use crate::{
    AppPaths, BootError, CancelHook, HostConfig, ImageDecoder, PlatformCommand, PlatformTaskRunner,
    Restoration, RuntimeHandle, RuntimeSpec, ScriptEvictionPolicy, ScriptExecutionPolicy,
    ScriptHandle, SharedStateGroup, SurfaceHandle, SurfaceId, SurfaceSpec, Vsync, WindowCallbacks,
    WindowHandle, WindowLifecycle, WindowSpaceInsets, WindowSpec, installed_backend_factory,
    pixel_size,
};

use crate::ios::bundle;
use crate::ios::compositor::Compositor;
#[cfg(debug_assertions)]
use crate::ios::dev::{DevelopmentConfig, IosDevelopment};
use crate::ios::events::{Event, Events};
use crate::ios::services::SurfaceServices;
use crate::ios::surface::{MetalSurface, RetainedLayer, SurfaceStatus};
use crate::ios::vsync::DisplayLink;

pub struct IosRuntimeObj {
    pub(crate) runtime: Arc<dyn RuntimeHandle>,
    pub(crate) bundle_root: PathBuf,
    pub(crate) font_family: String,
    pub(crate) font: Arc<[u8]>,
    pub(crate) decoder: Arc<dyn ImageDecoder>,
    pub(crate) devtools: bool,
    pub(crate) paths: AppPaths,
    pub(crate) events: Arc<Events>,
    pub(crate) channel: NativeChannel,
    pub(crate) native_events: NativeEventChannel,
}

pub struct IosSharedStateGroupObj {
    pub(crate) group: SharedStateGroup,
}

pub struct IosWindowObj {
    pub(crate) window: Arc<dyn WindowHandle>,
    pub(crate) clock: Arc<DisplayLink>,
    pub(crate) events: Arc<Events>,
    pub(crate) channel: NativeChannel,
    pub(crate) native_events: NativeEventChannel,
    pub(crate) font_family: String,
    pub(crate) font: Arc<[u8]>,
}

pub struct IosSurfaceObj {
    pub(crate) surface: Arc<dyn SurfaceHandle>,
    pub(crate) status: Arc<SurfaceStatus>,
    pub(crate) layers: Arc<Mutex<HashMap<SurfaceId, RetainedLayer>>>,
    pub(crate) viewport: Mutex<Option<Metrics>>,
    pub(crate) events: Arc<Events>,
    pub(crate) compositor: Arc<Compositor>,
    #[cfg(debug_assertions)]
    pub(crate) development: Option<IosDevelopment>,
}

pub struct IosScriptObj {
    pub(crate) script: Arc<dyn ScriptHandle>,
    pub(crate) events: Arc<Events>,
}

struct IosWindowCallbacks {
    events: Arc<Events>,
}

impl WindowCallbacks for IosWindowCallbacks {
    fn back_enabled_changed(&self, enabled: bool) {
        self.events
            .send(Event::BackEnabled, u64::from(enabled), None);
    }

    fn unhandled_back(&self) {
        self.events.send(Event::BackUnhandled, 0, None);
    }
}

impl IosRuntimeObj {
    pub(crate) fn create(
        root: PathBuf,
        execution_policy: u32,
        max_lanes: u32,
        eviction_policy: u32,
        max_background_contexts: u32,
        events: Arc<Events>,
    ) -> Result<Self, BootError> {
        let _ = crate::mono_ns();
        let factory = installed_backend_factory().ok_or_else(|| {
            BootError::Platform("Impasto engine backend factory is not installed".into())
        })?;
        let bundle = bundle::prepare_runtime(root, factory.default_sans_font())?;
        let pipeline_cache_dir = bundle
            .paths
            .cache_dir()
            .ok()
            .map(|dir| dir.join("impasto-pipeline-cache"));
        let execution = if execution_policy == 1 {
            ScriptExecutionPolicy::BackgroundPool {
                max_lanes: NonZeroUsize::new((max_lanes as usize).max(1))
                    .unwrap_or(NonZeroUsize::MIN),
            }
        } else {
            ScriptExecutionPolicy::MainInteractive
        };
        let eviction = if eviction_policy == 1 {
            ScriptEvictionPolicy::Lru {
                max_background_contexts: max_background_contexts as usize,
            }
        } else {
            ScriptEvictionPolicy::Never
        };
        let channel_events = Arc::clone(&events);
        let channel = NativeChannel::new(move |id, operation, payload| {
            let request =
                serde_json::json!({ "operation": operation, "payload": payload }).to_string();
            channel_events.send(Event::ServiceRequest, id, Some(&request));
            true
        });
        let native_events = NativeEventChannel::new(channel.clone());
        let spec = RuntimeSpec {
            font_family: bundle.font_family.clone(),
            primary_font: Some(Arc::clone(&bundle.font)),
            execution_policy: execution,
            eviction_policy: eviction,
            pipeline_cache_dir,
            cache_dir: bundle.paths.cache_dir().ok().map(PathBuf::from),
            paths: bundle.paths.clone(),
            decoder: Some(Arc::clone(&bundle.decoder)),
            plugins: bundle.plugins,
            config: HostConfig::from_lookup(|key| std::env::var_os(key)),
            ..RuntimeSpec::default()
        };
        let runtime = factory.create_runtime(spec)?;
        events.send(Event::Ready, 0, None);
        Ok(Self {
            runtime,
            bundle_root: bundle.root,
            font_family: bundle.font_family,
            font: bundle.font,
            decoder: bundle.decoder,
            devtools: bundle.devtools,
            paths: bundle.paths,
            events,
            channel,
            native_events,
        })
    }

    pub(crate) fn shutdown(&self) {
        self.native_events.close();
        self.channel.close();
        let _ = self.runtime.close_and_join();
        self.events.send(Event::Closed, 0, None);
    }
}

impl IosWindowObj {
    pub(crate) fn create(runtime: &IosRuntimeObj, events: Arc<Events>) -> Result<Self, BootError> {
        let clock = Arc::new(DisplayLink::new(Arc::clone(&events)));
        let service_events = Arc::clone(&events);
        let channel = NativeChannel::new(move |id, operation, payload| {
            let request =
                serde_json::json!({ "operation": operation, "payload": payload }).to_string();
            service_events.send(Event::ServiceRequest, id, Some(&request));
            true
        });
        let native_events = NativeEventChannel::new(channel.clone());
        let spec = WindowSpec {
            vsync: Arc::clone(&clock) as Arc<dyn Vsync>,
            platform_runner: Some(PlatformTaskRunner::new_cancellable(
                Arc::new(|work| DispatchQueue::main().exec_async(work)),
                schedule_ios_main_after,
                || MainThreadMarker::new().is_some(),
            )),
            initial_lifecycle: WindowLifecycle::Inactive,
            initial_focus: false,
            initial_settings: PlatformSettings::default(),
            initial_insets: WindowSpaceInsets::default(),
            native_channel: Some(channel.clone()),
            native_events: Some(native_events.clone()),
            callbacks: Arc::new(IosWindowCallbacks {
                events: Arc::clone(&events),
            }),
        };
        let window = runtime.runtime.create_window(spec)?;
        Ok(Self {
            window,
            clock,
            events,
            channel,
            native_events,
            font_family: runtime.font_family.clone(),
            font: Arc::clone(&runtime.font),
        })
    }

    pub(crate) fn shutdown(&self) {
        self.native_events.close();
        self.channel.close();
        self.window.close();
        self.events.send(Event::Closed, 0, None);
    }
}

impl IosSurfaceObj {
    pub(crate) fn create(
        window: &IosWindowObj,
        bounds: Rect,
        scale: f32,
        backdrop_argb: u32,
        group: Option<SharedStateGroup>,
        restored: Option<String>,
        events: Arc<Events>,
    ) -> Result<Self, BootError> {
        #[cfg(debug_assertions)]
        let dev_config =
            DevelopmentConfig::read().map_err(|error| BootError::Platform(error.to_string()))?;
        let status = Arc::new(SurfaceStatus::default());
        status.visible.store(true, Ordering::Release);
        let compositor = Arc::new(Compositor::default());
        let restore_events = Arc::clone(&events);
        let restoration = Restoration::new_notifying(restored.clone(), move || {
            restore_events.send(Event::RestorationChanged, 0, None);
        });
        let services = Box::new(SurfaceServices::new(
            window.font_family.clone(),
            Arc::clone(&window.font),
            Arc::clone(&events),
            restoration,
            Arc::clone(&compositor),
        ));
        let open_status = Arc::clone(&status);
        let open_events = Arc::clone(&events);
        let open_compositor = Arc::clone(&compositor);
        let metrics = Metrics::new(bounds.w.max(0.0), bounds.h.max(0.0), scale.max(1.0));
        let spec = SurfaceSpec {
            initial_bounds_in_window: bounds,
            initial_pixels: pixel_size(metrics),
            initial_backdrop_argb: backdrop_argb,
            services,
            open_surface: Box::new(move |raster, target| {
                Ok(Box::new(MetalSurface::open(
                    raster,
                    target,
                    Arc::clone(&open_status),
                    Arc::clone(&open_events),
                    Arc::clone(&open_compositor),
                )?))
            }),
            shared_state_group: group,
            restored_state: restored,
        };
        let surface = window.window.create_surface(spec)?;
        #[cfg(debug_assertions)]
        let development = dev_config
            .map(|config| config.start(&surface))
            .transpose()
            .map_err(|error| BootError::Platform(error.to_string()))?;
        Ok(Self {
            surface,
            status,
            layers: Arc::new(Mutex::new(HashMap::new())),
            viewport: Mutex::new(None),
            events,
            compositor,
            #[cfg(debug_assertions)]
            development,
        })
    }

    pub(crate) fn current_layer(&self, id: u64) -> bool {
        id != 0 && self.status.active.load(Ordering::Acquire) == id
    }

    pub(crate) fn update_viewport(&self, id: u64, bounds: Rect, metrics: Metrics) {
        *self
            .viewport
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(metrics);
        let pixels = pixel_size(metrics);
        self.surface.update_bounds_in_window(bounds, pixels);
        self.surface.post_command(PlatformCommand::SurfaceChanged {
            id: SurfaceId(id),
            pixels,
            metrics,
        });
    }

    pub(crate) fn shutdown(&self) {
        self.compositor.reset(0);
        self.status.visible.store(false, Ordering::Release);
        let active = self.status.active.swap(0, Ordering::AcqRel);
        if active != 0 {
            let id = SurfaceId(active);
            let wait = self.surface.begin_destroy_native_surface(id);
            wait.wait(id);
        }
        self.layers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        self.surface.close();
        self.events.send(Event::Closed, 0, None);
    }
}

#[derive(Default)]
struct IosTimerState {
    timers: BTreeMap<(Instant, u64), crate::Task>,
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

    fn schedule(self: &Arc<Self>, delay: Duration, work: crate::Task) -> Option<CancelHook> {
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

fn schedule_ios_main_after(delay: Duration, work: crate::Task) -> Option<CancelHook> {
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
