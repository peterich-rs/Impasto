//! Android 4-object lifecycle constructors (`create_runtime`, `create_window`,
//! `create_surface`, `create_script`).

use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use jni::Env;
use jni::objects::{Global, JObject, JValue};
use jni::sys::jlong;

use crate::android::adpf::AdpfHint;
use crate::android::decode;
use crate::android::surface::Renderer;
use crate::android::vsync::FrameClock;
use crate::ffi_handles::arc_into_i64;
use crate::plugin::os::{NativeChannel, NativeEventChannel};
use crate::types::{Metrics, PlatformSettings, Rect};
use crate::{
    AndroidContext, AppPaths, FrameRateHint, HostConfig, PluginServices, ProgramRequest,
    RuntimeSpec, ScriptEvictionPolicy, ScriptExecutionPolicy, ScriptSpec, SessionError,
    SharedStateGroup, SurfaceSpec, Vsync, WindowCallbacks, WindowLifecycle, WindowSpaceInsets,
    WindowSpec, installed_backend_factory, pixel_size,
};

use super::{
    AndroidAssets, AndroidRuntimeObj, AndroidScriptObj, AndroidSurfaceObj, AndroidWindowObj,
    AssetDecoder, Bridge, FONT_FAMILY, FONT_PATH, Shared, Ui, load_script,
};

static ANDROID_VM: OnceLock<jni::JavaVM> = OnceLock::new();

pub(super) struct RuntimeRequest {
    pub(super) callback: Global<JObject<'static>>,
    pub(super) assets: Arc<AndroidAssets>,
    pub(super) document_dir: Option<String>,
    pub(super) cache_dir: Option<PathBuf>,
    pub(super) downloads_dir: Option<PathBuf>,
    pub(super) renderer: Renderer,
    pub(super) execution_policy: i32,
    pub(super) max_lanes: i32,
    pub(super) eviction_policy: i32,
    pub(super) max_background_contexts: i32,
}

pub(super) struct WindowRequest {
    pub(super) callback: Global<JObject<'static>>,
    pub(super) settings: PlatformSettings,
}

pub(super) struct SurfaceRequest {
    pub(super) view: Option<Global<JObject<'static>>>,
    pub(super) bounds: Rect,
    pub(super) density: f32,
    pub(super) backdrop_argb: u32,
    pub(super) shared_state: Option<SharedStateGroup>,
    pub(super) restored_state: Option<String>,
}

pub(super) struct ScriptRequest {
    pub(super) callback: Global<JObject<'static>>,
    pub(super) script: Option<String>,
    pub(super) launch_url: Option<String>,
    pub(super) shared_state: Option<SharedStateGroup>,
}

fn call_jni_object(
    vm: &jni::JavaVM,
    slot: &Mutex<Option<Arc<Global<JObject<'static>>>>>,
    body: impl FnOnce(&mut Env, &JObject<'static>) -> jni::errors::Result<()>,
) {
    let target = slot
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .clone();
    let Some(target) = target else {
        return;
    };
    if let Err(error) = vm.attach_current_thread(|env| body(env, target.as_obj())) {
        tracing::error!(target: "impasto::shell", %error, "Android JNI callback failed");
    }
}

fn make_native_channel(
    vm: jni::JavaVM,
    callback: Weak<Mutex<Option<Arc<Global<JObject<'static>>>>>>,
) -> (NativeChannel, NativeEventChannel) {
    let channel = NativeChannel::new(move |id, operation, payload| {
        let Some(slot) = callback.upgrade() else {
            return false;
        };
        let Ok(id) = i64::try_from(id) else {
            return false;
        };
        let mut accepted = false;
        call_jni_object(&vm, &slot, |env, target| {
            let operation = env.new_string(operation)?;
            let payload = env.new_string(payload)?;
            accepted = env
                .call_method(
                    target,
                    jni::jni_str!("dispatchNativeRequest"),
                    jni::jni_sig!("(JLjava/lang/String;Ljava/lang/String;)Z"),
                    &[
                        JValue::Long(id),
                        JValue::Object(&operation),
                        JValue::Object(&payload),
                    ],
                )?
                .z()?;
            Ok(())
        });
        accepted
    });
    let events = NativeEventChannel::new(channel.clone());
    (channel, events)
}

struct AndroidWindowCallbacks {
    vm: jni::JavaVM,
    callback: Arc<Mutex<Option<Arc<Global<JObject<'static>>>>>>,
    back_enabled: Arc<AtomicBool>,
}

impl WindowCallbacks for AndroidWindowCallbacks {
    fn back_enabled_changed(&self, enabled: bool) {
        self.back_enabled.store(enabled, Ordering::Release);
        call_jni_object(&self.vm, &self.callback, |env, target| {
            env.call_method(
                target,
                jni::jni_str!("setBackEnabled"),
                jni::jni_sig!("(Z)V"),
                &[JValue::Bool(enabled)],
            )?;
            Ok(())
        });
    }

    fn unhandled_back(&self) {
        call_jni_object(&self.vm, &self.callback, |env, target| {
            env.call_method(
                target,
                jni::jni_str!("dispatchBackFallback"),
                jni::jni_sig!("()V"),
                &[],
            )?;
            Ok(())
        });
    }
}

pub(super) fn create_runtime(env: &mut Env, req: RuntimeRequest) -> Result<jlong, String> {
    let _ = crate::mono_ns();
    let vm = env.get_java_vm().map_err(|error| error.to_string())?;
    let _ = ANDROID_VM.set(vm.clone());
    crate::plugin::thread::register_android_priority_setter(set_process_thread_priority);
    let factory = installed_backend_factory()
        .ok_or_else(|| "Impasto engine backend factory is not installed".to_owned())?;
    let adpf = AdpfHint::new(crate::plugin::thread::current_tid());
    let adpf_for_raster = Arc::clone(&adpf);
    let font_cell: Arc<OnceLock<Arc<[u8]>>> = Arc::new(OnceLock::new());
    let primary_font = Arc::clone(font_cell.get_or_init(|| {
        Arc::from(
            decode::read_bytes(&req.assets, FONT_PATH)
                .unwrap_or_else(|| factory.default_sans_font().to_vec()),
        )
    }));
    let execution = if req.execution_policy == 1 {
        ScriptExecutionPolicy::BackgroundPool {
            max_lanes: NonZeroUsize::new(usize::try_from(req.max_lanes.max(1)).unwrap_or(1))
                .unwrap_or(NonZeroUsize::MIN),
        }
    } else {
        ScriptExecutionPolicy::MainInteractive
    };
    let eviction = if req.eviction_policy == 1 {
        ScriptEvictionPolicy::Lru {
            max_background_contexts: usize::try_from(req.max_background_contexts.max(0))
                .unwrap_or(0),
        }
    } else {
        ScriptEvictionPolicy::Never
    };
    let paths = AppPaths::new(
        req.document_dir.as_ref().map(PathBuf::from),
        req.cache_dir.clone(),
        req.cache_dir.clone(),
    )
    .with_downloads_dir(req.downloads_dir.clone());
    let pipeline_cache_dir = req
        .cache_dir
        .as_ref()
        .map(|dir| dir.join("impasto-pipeline-cache"));
    let decoder = Arc::new(AssetDecoder {
        assets: Arc::clone(&req.assets),
    });
    let spec = RuntimeSpec {
        font_family: FONT_FAMILY.to_owned(),
        primary_font: Some(primary_font),
        system_font_aliases: &[("Monospace", &["monospace"])],
        execution_policy: execution,
        eviction_policy: eviction,
        raster_options: req.renderer.raster_options(),
        pipeline_cache_dir,
        cache_dir: req.cache_dir.clone(),
        paths,
        decoder: Some(decoder),
        plugins: crate::android::installed_plugins(),
        on_raster_thread_start: Some(Box::new(move || {
            adpf_for_raster.register_raster_thread(crate::plugin::thread::current_tid());
        })),
        config: HostConfig::from_lookup(|key| std::env::var_os(key)),
        ..RuntimeSpec::default()
    };
    let runtime = factory
        .create_runtime(spec)
        .map_err(|error| error.to_string())?;
    let callback = Arc::new(Mutex::new(Some(Arc::new(req.callback))));
    let (native_channel, native_events) =
        make_native_channel(vm.clone(), Arc::downgrade(&callback));
    Ok(arc_into_i64(Arc::new(AndroidRuntimeObj {
        runtime,
        vm,
        assets: req.assets,
        document_dir: req.document_dir,
        downloads_dir: req.downloads_dir,
        cache_dir: req.cache_dir,
        font: font_cell,
        adpf,
        callback,
        native_channel,
        native_events,
    })))
}

pub(super) fn create_window(
    runtime: &AndroidRuntimeObj,
    req: WindowRequest,
) -> Result<jlong, String> {
    let callback = Arc::new(Mutex::new(Some(Arc::new(req.callback))));
    let (native_channel, native_events) =
        make_native_channel(runtime.vm.clone(), Arc::downgrade(&callback));
    let vm_for_clock = runtime.vm.clone();
    let cb_for_clock = Arc::clone(&callback);
    let clock = FrameClock::new(Arc::new(move |order, request| {
        let (token, hint) = request.unwrap_or((crate::FrameToken(0), FrameRateHint::Display));
        let preferred_rate = match hint {
            FrameRateHint::Interactive | FrameRateHint::Display => 0,
            FrameRateHint::Hz60 => 60,
            FrameRateHint::Hz30 => 30,
            FrameRateHint::Low => 24,
        };
        call_jni_object(&vm_for_clock, &cb_for_clock, |env, target| {
            env.call_method(
                target,
                jni::jni_str!("scheduleFrame"),
                jni::jni_sig!("(JJI)V"),
                &[
                    JValue::Long(order as jlong),
                    JValue::Long(token.0 as jlong),
                    JValue::Int(preferred_rate),
                ],
            )?;
            Ok(())
        });
    }));
    let platform_runner = crate::android::main_runner::main_runner()?;
    let back_enabled = Arc::new(AtomicBool::new(false));
    let cb_for_ctx = Arc::downgrade(&callback);
    let android_ctx = AndroidContext::new(runtime.vm.clone(), move || {
        cb_for_ctx
            .upgrade()?
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    });
    let spec = WindowSpec {
        vsync: Arc::clone(&clock) as Arc<dyn Vsync>,
        platform_runner: Some(platform_runner),
        initial_lifecycle: WindowLifecycle::Inactive,
        initial_focus: false,
        initial_settings: req.settings,
        initial_insets: WindowSpaceInsets::default(),
        native_channel: Some(native_channel.clone()),
        native_events: Some(native_events.clone()),
        android: Some(android_ctx),
        callbacks: Arc::new(AndroidWindowCallbacks {
            vm: runtime.vm.clone(),
            callback: Arc::clone(&callback),
            back_enabled: Arc::clone(&back_enabled),
        }),
    };
    let window = runtime
        .runtime
        .create_window(spec)
        .map_err(|error| error.to_string())?;
    Ok(arc_into_i64(Arc::new(AndroidWindowObj {
        window,
        vm: runtime.vm.clone(),
        assets: Arc::clone(&runtime.assets),
        font: Arc::clone(&runtime.font),
        document_dir: runtime.document_dir.clone(),
        adpf: Arc::clone(&runtime.adpf),
        clock,
        callback,
        native_channel,
        native_events,
        back_enabled,
    })))
}

pub(super) fn create_surface(
    window: &AndroidWindowObj,
    req: SurfaceRequest,
) -> Result<jlong, String> {
    let bridge = Arc::new(Bridge {
        vm: window.vm.clone(),
        view: Mutex::new(req.view.map(Arc::new)),
        assets: Arc::clone(&window.assets),
        document_dir: window.document_dir.clone(),
        font: Arc::clone(&window.font),
        semantics: Mutex::new(Vec::new()),
        semantics_revision: AtomicI64::new(0),
        hardware_buffers: Arc::default(),
        adpf: Arc::clone(&window.adpf),
    });
    let bridge_for_surface = Arc::clone(&bridge);
    let metrics = Metrics::new(
        req.bounds.w.max(0.0),
        req.bounds.h.max(0.0),
        req.density.max(1.0),
    );
    let spec = SurfaceSpec {
        initial_bounds_in_window: req.bounds,
        initial_pixels: pixel_size(metrics),
        initial_backdrop_argb: req.backdrop_argb,
        services: Box::new(Shared(Arc::clone(&bridge))),
        open_surface: Renderer::surfaces(Arc::clone(&bridge.hardware_buffers), move |id| {
            bridge_for_surface.first_frame(id)
        }),
        shared_state_group: req.shared_state,
        restored_state: req.restored_state,
    };
    let surface = window
        .window
        .create_surface(spec)
        .map_err(|error| error.to_string())?;
    Ok(arc_into_i64(Arc::new(AndroidSurfaceObj {
        surface,
        bridge,
        ui: Mutex::new(Ui::new()),
        #[cfg(debug_assertions)]
        development: Mutex::default(),
    })))
}

pub(super) fn create_script(
    runtime: &AndroidRuntimeObj,
    req: ScriptRequest,
) -> Result<jlong, String> {
    let (name, script) =
        load_script(&runtime.assets, req.script.as_deref()).map_err(|error| error.to_string())?;
    let modules = decode::read_bytes(&runtime.assets, c"app.modules")
        .map(|bytes| String::from_utf8(bytes).map_err(|_| SessionError::Runtime))
        .transpose()
        .map_err(|error| error.to_string())?
        .map(|text| {
            text.split(',')
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
                .collect::<Vec<_>>()
        });
    let enable_devtools = modules
        .as_ref()
        .is_none_or(|enabled| enabled.iter().any(|name| name == "devtools"));
    let trace = decode::read_bytes(&runtime.assets, c"app.trace").is_some();
    let bytecode = name.ends_with(".bin");
    let paths = AppPaths::new(
        runtime.document_dir.as_ref().map(PathBuf::from),
        runtime.cache_dir.clone(),
        runtime.cache_dir.clone(),
    )
    .with_downloads_dir(runtime.downloads_dir.clone());
    let spec = ScriptSpec {
        program: ProgramRequest {
            name,
            bytes: script,
            bytecode,
            modules,
            trace,
        },
        decoder: Arc::new(AssetDecoder {
            assets: Arc::clone(&runtime.assets),
        }),
        plugin_services: PluginServices {
            paths,
            ..PluginServices::default()
        },
        initial_url: req.launch_url,
        shared_state_group: req.shared_state,
        enable_devtools,
        devtools_source_map: None,
    };
    let script = runtime
        .runtime
        .create_script_context(spec)
        .map_err(|error| error.to_string())?;
    Ok(arc_into_i64(Arc::new(AndroidScriptObj {
        script,
        vm: runtime.vm.clone(),
        callback: Arc::new(Mutex::new(Some(Arc::new(req.callback)))),
    })))
}

fn set_process_thread_priority(nice: i32) -> bool {
    let Some(vm) = ANDROID_VM.get() else {
        return false;
    };
    let result = vm.attach_current_thread_for_scope(|env| {
        let result = env.call_static_method(
            jni::jni_str!("android/os/Process"),
            jni::jni_str!("setThreadPriority"),
            jni::jni_sig!("(I)V"),
            &[JValue::Int(nice)],
        );
        if result.is_err() && env.exception_check() {
            env.exception_clear();
        }
        result.map(|_| ())
    });
    if let Err(error) = &result {
        tracing::debug!(
            target: "impasto::shell",
            nice,
            %error,
            "Android Process.setThreadPriority unavailable"
        );
    }
    result.is_ok()
}
