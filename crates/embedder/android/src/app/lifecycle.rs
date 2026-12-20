//! Android host attach, boot, detach, and window teardown lifecycle.

use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use embedder::{Boot, BootError, Command, FramePerformanceHint, Launch, SessionError, Vsync};
use jni::Env;
use jni::objects::{Global, JObject, JString};
use jni::sys::jlong;

use super::{
    AndroidAssets, AssetDecoder, Bridge, FONT_FAMILY, HOSTS, Host, NEXT_HOST, Shared, Ui,
    destroy_surface, load_script,
};
use crate::adpf::AdpfHint;
use crate::decode;
use crate::surface::Renderer;
use crate::vsync::FrameClock;

pub(super) struct Attach {
    pub(super) view: Global<JObject<'static>>,
    pub(super) assets: Arc<AndroidAssets>,
    pub(super) script: Option<String>,
    pub(super) launch_url: Option<String>,
    pub(super) saved_state: Option<String>,
    pub(super) window_session: embedder::WindowSession,
    pub(super) replayed_intent: bool,
    pub(super) settings: engine::session::PlatformSettings,
    pub(super) renderer: Renderer,
}

fn cache_log_dir(env: &mut Env, view: &JObject<'_>) -> Option<std::path::PathBuf> {
    let context = env
        .call_method(
            view,
            jni::jni_str!("getContext"),
            jni::jni_sig!("()Landroid/content/Context;"),
            &[],
        )
        .ok()?
        .l()
        .ok()?;
    let file = env
        .call_method(
            &context,
            jni::jni_str!("getCacheDir"),
            jni::jni_sig!("()Ljava/io/File;"),
            &[],
        )
        .ok()?
        .l()
        .ok()?;
    let path = env
        .call_method(
            &file,
            jni::jni_str!("getAbsolutePath"),
            jni::jni_sig!("()Ljava/lang/String;"),
            &[],
        )
        .ok()?
        .l()
        .ok()?;
    let string = env.cast_local::<JString>(path).ok()?;
    let text = string.try_to_string(env).ok()?;
    Some(std::path::PathBuf::from(text.as_str()).join("logs"))
}

pub(super) fn attach(env: &mut Env, request: Attach) -> Result<jlong, String> {
    let _ = embedder::mono_ns();
    let log_dir = cache_log_dir(env, request.view.as_obj());
    let downloads_dir = env
        .call_method(
            request.view.as_obj(),
            jni::jni_str!("downloadsDirectory"),
            jni::jni_sig!("()Ljava/lang/String;"),
            &[],
        )
        .and_then(|value| value.l())
        .and_then(|value| env.cast_local::<JString>(value))
        .and_then(|value| value.try_to_string(env))
        .ok()
        .filter(|path| !path.is_empty())
        .map(std::path::PathBuf::from);
    let document_dir = env
        .call_method(
            request.view.as_obj(),
            jni::jni_str!("documentDirectory"),
            jni::jni_sig!("()Ljava/lang/String;"),
            &[],
        )
        .and_then(|value| value.l())
        .and_then(|value| env.cast_local::<JString>(value))
        .and_then(|value| value.try_to_string(env))
        .map_err(|error| error.to_string())?;
    let restoration = embedder::Restoration::new(request.saved_state);
    let launch_url = request
        .launch_url
        .filter(|_| !request.replayed_intent || !restoration.has_entries());
    let vm = env.get_java_vm().map_err(|error| error.to_string())?;
    let _ = ANDROID_VM.set(vm.clone());
    impasto::thread::register_android_priority_setter(set_process_thread_priority);
    let adpf = AdpfHint::new(impasto::thread::current_tid());
    let bridge = Arc::new_cyclic(|bridge: &std::sync::Weak<Bridge>| {
        let native_channel = impasto::os::NativeChannel::new({
            let bridge = std::sync::Weak::clone(bridge);
            move |id, operation, payload| {
                let Some(bridge) = bridge.upgrade() else {
                    return false;
                };
                let Ok(id) = i64::try_from(id) else {
                    return false;
                };
                let mut accepted = false;
                bridge.call(|env, view| {
                    let operation = env.new_string(operation)?;
                    let payload = env.new_string(payload)?;
                    accepted = env
                        .call_method(
                            view,
                            jni::jni_str!("dispatchNativeRequest"),
                            jni::jni_sig!("(JLjava/lang/String;Ljava/lang/String;)Z"),
                            &[
                                jni::objects::JValue::Long(id),
                                jni::objects::JValue::Object(&operation),
                                jni::objects::JValue::Object(&payload),
                            ],
                        )?
                        .z()?;
                    Ok(())
                });
                accepted
            }
        });
        let native_events = impasto::os::NativeEventChannel::new(native_channel.clone());
        Bridge {
            vm,
            view: Mutex::new(Some(Arc::new(request.view))),
            assets: Arc::clone(&request.assets),
            document_dir: (!document_dir.is_empty()).then_some(document_dir),
            downloads_dir,
            font: OnceLock::new(),
            semantics: Mutex::new(Vec::new()),
            semantics_revision: AtomicI64::new(0),
            native_channel,
            native_events,
            restoration,
            window_session: request.window_session,
            back_enabled: AtomicBool::new(false),
            hardware_buffers: Arc::default(),
            adpf,
        }
    });
    let bridge_for_clock = Arc::clone(&bridge);
    let clock = FrameClock::new(Arc::new(move |order, request| {
        bridge_for_clock.schedule_frame(order, request)
    }));
    let platform_runner = crate::main_runner::main_runner()?;
    let settings = request.settings;
    let callback = Arc::clone(&bridge);
    let boot_bridge = Arc::clone(&bridge);
    let boot_clock = Arc::clone(&clock);
    let host_runtime = shared_host_runtime().map_err(|error| error.to_string())?;
    let link = embedder::start_async(
        host_runtime,
        move || {
            android_boot(
                boot_bridge,
                boot_clock,
                request.script,
                launch_url,
                log_dir,
                request.renderer,
                platform_runner,
            )
        },
        move |result| callback.session_started(result),
    )
    .map_err(|error| error.to_string())?;
    link.post(Command::Settings(settings));
    let handle = NEXT_HOST.fetch_add(1, Ordering::Relaxed);
    HOSTS
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .insert(
            handle,
            Arc::new(Host {
                link,
                clock,
                bridge,
                ui: Mutex::new(Ui::new()),
                #[cfg(debug_assertions)]
                development: Mutex::default(),
            }),
        );
    Ok(handle)
}

fn shared_host_runtime() -> Result<embedder::HostRuntime, BootError> {
    static SHARED_RUNTIME: Mutex<embedder::WeakHostRuntime> =
        Mutex::new(embedder::WeakHostRuntime::new());
    let mut slot = SHARED_RUNTIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(existing) = slot.upgrade() {
        return Ok(existing);
    }
    let created = embedder::HostRuntime::new()?;
    *slot = created.downgrade();
    Ok(created)
}

fn android_boot(
    bridge: Arc<Bridge>,
    clock: Arc<FrameClock>,
    requested: Option<String>,
    initial_url: Option<String>,
    log_dir: Option<std::path::PathBuf>,
    renderer: Renderer,
    platform_runner: Arc<dyn embedder::TaskRunner>,
) -> Result<Boot, BootError> {
    let bridge_for_surface = Arc::clone(&bridge);
    let pipeline_cache = log_dir
        .as_deref()
        .and_then(std::path::Path::parent)
        .map(std::path::Path::to_owned);
    let script_assets = Arc::clone(&bridge.assets);
    let launch_url = engine::session::shared(initial_url);
    let (name, script) = load_script(&script_assets, requested.as_deref())?;
    let modules = decode::read_bytes(&script_assets, c"app.modules")
        .map(|bytes| String::from_utf8(bytes).map_err(|_| SessionError::Runtime))
        .transpose()?
        .map(|text| {
            text.split(',')
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
                .collect::<Vec<_>>()
        });
    let devtools = modules
        .as_ref()
        .is_none_or(|enabled| enabled.iter().any(|name| name == "devtools"));
    let trace = decode::read_bytes(&script_assets, c"app.trace").is_some();
    let adpf_for_raster = Arc::clone(&bridge.adpf);
    let factory: embedder::SessionFactory = Box::new(move |open, host| {
        // ActivityHost publishes the first focused resume after the view is attached.
        let program = if name.ends_with(".bin") {
            // SAFETY: `script` is an asset named `*.bin`. The host packages
            // that file from `impasto build`, which writes this toolchain's
            // `compile` output. It is not network input. The envelope does
            // not prove the payload is valid bytecode.
            let trusted = unsafe { javascript::runtime::TrustedBytecode::from_bytes(&script) };
            runtime_js::ScriptProgram::Bytecode(trusted)
        } else {
            runtime_js::ScriptProgram::Source(&script)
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
    // SAFETY: The factory keeps the shaper, VM and log callback in the JS session.
    let launch = unsafe { Launch::migrating(factory) };
    #[cfg(feature = "app-entry")]
    let plugins = crate::installed_plugins();
    #[cfg(all(feature = "bundled-plugins", not(feature = "app-entry")))]
    let plugins = Some(embedder::PluginBundle::bundled(
        impasto_bundled_plugins::register,
    ));
    #[cfg(not(any(feature = "app-entry", feature = "bundled-plugins")))]
    let plugins = None;
    Ok(Boot {
        font_family: FONT_FAMILY.to_string(),
        launch,
        services: Box::new(Shared(Arc::clone(&bridge))),
        vsync: clock as Arc<dyn Vsync>,
        decoder: Arc::new(AssetDecoder {
            assets: Arc::clone(&bridge.assets),
        }),
        modules: Vec::new(),
        plugins,
        plugin_services: embedder::PluginServices {
            android: Some(embedder::AndroidContext::new(bridge.vm.clone(), {
                let bridge = Arc::downgrade(&bridge);
                move || bridge.upgrade()?.current_view()
            })),
            initial_lifecycle: impasto::Lifecycle::Inactive,
            native_channel: Some(bridge.native_channel.clone()),
            native_events: Some(bridge.native_events.clone()),
            paths: embedder::AppPaths::new(
                bridge.document_dir.as_ref().map(std::path::PathBuf::from),
                pipeline_cache.clone(),
                pipeline_cache.clone(),
            )
            .with_downloads_dir(bridge.downloads_dir.clone()),
        },
        platform_runner: Some(platform_runner),
        launch_url: Arc::clone(&launch_url),
        open_raster: Box::new(move |fonts| {
            adpf_for_raster.register_raster_thread(impasto::thread::current_tid());
            let mut raster = renderer.create_raster(fonts)?;
            if let Some(directory) = &pipeline_cache {
                // SAFETY: cache_log_dir derives this directory from Context.getCacheDir().
                unsafe {
                    raster.set_pipeline_cache_directory(directory.join("impasto-pipeline-cache"));
                }
            }
            if let Err(status) = raster.init_gpu() {
                tracing::warn!(
                    target: "impasto::gpu",
                    ?status,
                    "eager Android GPU context init failed; deferring to surface attach"
                );
            }
            Ok(raster)
        }),
        open_surface: Renderer::surfaces(Arc::clone(&bridge.hardware_buffers), move |id| {
            bridge_for_surface.first_frame(id)
        }),
        dump_list: false,
        inspect: std::env::var_os("IMPASTO_INSPECT").map(std::path::PathBuf::from),
        devtools: devtools.then(|| Arc::new(embedder::DiagnosticsHub::new())),
        devtools_source_map: None,
        inspect_dir: None,
        log_dir,
        config: embedder::HostConfig::from_lookup(|key| std::env::var_os(key)),
    })
}

static ANDROID_VM: OnceLock<jni::JavaVM> = OnceLock::new();

fn set_process_thread_priority(nice: i32) -> bool {
    let Some(vm) = ANDROID_VM.get() else {
        return false;
    };
    let result = vm.attach_current_thread_for_scope(|env| {
        let result = env.call_static_method(
            jni::jni_str!("android/os/Process"),
            jni::jni_str!("setThreadPriority"),
            jni::jni_sig!("(I)V"),
            &[jni::objects::JValue::Int(nice)],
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

pub(super) fn detach(handle: jlong) {
    let Some(host) = HOSTS
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .remove(&handle)
    else {
        return;
    };
    host.bridge.adpf.set_active(false);
    host.bridge.native_events.close();
    host.bridge.native_channel.close();
    host.link
        .post(Command::Lifecycle(embedder::Lifecycle::Detached));
    destroy_surface(&host);
    host.link.request_shutdown();
}

pub(super) fn release_window(host: &Host, keep_plugin_state: bool) {
    if !keep_plugin_state {
        host.bridge.native_events.detach_window();
    }
    let prior = host
        .bridge
        .view
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .take();
    drop(prior);
    if !keep_plugin_state {
        host.bridge.native_channel.cancel_pending();
    }
    host.link.post(Command::WindowFocus(false));
    host.link.post(Command::ImeDismissed);
    host.link
        .post(Command::Lifecycle(embedder::Lifecycle::Hidden));
    host.link.post(Command::SemanticsEnabled(false));
    host.link.post(Command::AutofillEnabled(false));
    destroy_surface(host);
    host.ui(|ui| {
        let ready = ui.session_ready;
        *ui = Ui::new();
        ui.session_ready = ready;
    });
}
