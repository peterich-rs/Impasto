//! Off-window session opening and plugin wiring for [`super::ScriptCore::prepare_inner`].

use std::sync::{Arc, Mutex, Weak};

use embedder::{BootError, ScriptExecutionPolicy, ScriptSpec, ScriptState, TaskRunner};

use super::super::plugin_router::{BuildScriptPlugins, ScriptPlugins, build_for_script};
use super::ScriptCore;
use crate::host::exec::RtExec;
use crate::host::task_runner::WorkerTaskRunner;
use crate::session::{
    Delivery, IoEvent, ModuleConfig, ScriptExecution, Session, SessionOpen, Settle,
};

impl ScriptCore {
    pub(in super::super) fn prepare_inner(
        self: &Arc<Self>,
        on_ready: Box<dyn FnOnce(Result<(), BootError>) + Send>,
    ) {
        let spec = {
            let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            match inner.state {
                ScriptState::Ready | ScriptState::Attached | ScriptState::Detached => {
                    drop(inner);
                    on_ready(Ok(()));
                    return;
                }
                ScriptState::Failed => {
                    let error = inner.last_error.clone().unwrap_or(BootError::Cancelled);
                    drop(inner);
                    on_ready(Err(error));
                    return;
                }
                ScriptState::Disposed => {
                    drop(inner);
                    on_ready(Err(BootError::Cancelled));
                    return;
                }
                ScriptState::Preparing => {
                    drop(inner);
                    on_ready(Err(BootError::Platform(
                        "script context is already preparing".to_owned(),
                    )));
                    return;
                }
                ScriptState::Created => {
                    inner.state = ScriptState::Preparing;
                    inner.spec.take()
                }
            }
        };

        let Some(spec) = spec else {
            on_ready(Err(BootError::Cancelled));
            return;
        };

        let notify = Arc::new(Mutex::new(Some(on_ready)));
        let notify_in_lane = Arc::clone(&notify);
        let script = Arc::clone(self);
        let posted = self.lane.post(Box::new(move || {
            let validated_initial_url = spec
                .initial_url
                .as_deref()
                .and_then(super::super::validate_inbound_url);
            let open_result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                script.open_session_for_prepare(&spec, validated_initial_url)
            }))
            .unwrap_or(Err(BootError::Panicked));

            let final_result = {
                let mut inner = script
                    .inner
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                if inner.state == ScriptState::Disposed {
                    Err(BootError::Cancelled)
                } else {
                    match open_result {
                        Ok((mut session, plugins)) => {
                            if let Some(url) = validated_initial_url {
                                session.set_launch_url(url);
                            }
                            let next_wake = session.next_wake_ms();
                            script.session.install(session);
                            inner.plugins = Some(plugins);
                            inner.state = ScriptState::Ready;
                            drop(inner);
                            script.refresh_wake_timer(next_wake);
                            Ok(())
                        }
                        Err(error) => {
                            inner.state = ScriptState::Failed;
                            inner.last_error = Some(error.clone());
                            Err(error)
                        }
                    }
                }
            };
            if let Some(callback) = notify_in_lane
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .take()
            {
                callback(final_result);
            }
        }));

        if !posted {
            let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            inner.state = ScriptState::Failed;
            inner.last_error = Some(BootError::Cancelled);
            drop(inner);
            if let Some(callback) = notify
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .take()
            {
                callback(Err(BootError::Cancelled));
            }
        }
    }

    fn open_session_for_prepare(
        self: &Arc<Self>,
        spec: &ScriptSpec,
        validated_initial_url: Option<&str>,
    ) -> Result<(Box<dyn Session>, ScriptPlugins), BootError> {
        let shaper = self.fonts.create_shaper();
        let open = SessionOpen {
            shaper: Box::new(shaper),
            log: crate::host::console_log(),
        };
        let io: Arc<dyn TaskRunner> = Arc::new(WorkerTaskRunner::new(self.worker_pool.handle()));
        let weak_for_host_ev = Arc::downgrade(self);
        let post_event = Arc::new(move |event: embedder::plugin::abi::HostEvent| {
            let Some(target) = weak_for_host_ev.upgrade() else {
                return false;
            };
            if target.script_scope.cancel_token().is_cancelled() {
                return false;
            }
            target.deliver_io_event(IoEvent::Host(event));
            true
        });

        #[cfg(target_os = "android")]
        let android = self
            .initial_android
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();

        let main_runner: Arc<dyn TaskRunner> = Arc::clone(&self.main_runner) as Arc<dyn TaskRunner>;
        let snapshot_config = self.diagnostics.as_ref().and_then(|_| {
            self.runtime.upgrade().map(|rt| {
                let cfg = rt.config();
                crate::host::diagnostics::snapshot::SnapshotConfig {
                    source_map: spec.devtools_source_map.clone(),
                    os_version: crate::host::sys::host_os_version(),
                    dump: cfg.dump_path.clone(),
                    project_root: cfg.devtools.project_root.clone(),
                    framework_root: cfg.devtools.framework_root.clone(),
                    editor: cfg.devtools.editor.clone(),
                    trace_capture: cfg.trace_capture,
                }
            })
        });
        let (registry, script_plugins) = build_for_script(BuildScriptPlugins {
            bundle: self.bundle,
            runtime_scope: Arc::clone(&self.runtime_scope),
            script_scope: Arc::clone(&self.script_scope),
            initial_url: validated_initial_url.map(str::to_owned),
            runtime_handle: self.worker_pool.handle(),
            io: Arc::clone(&io),
            main: Arc::clone(&main_runner),
            post_event,
            diagnostics: self.diagnostics.clone(),
            snapshot_config,
            #[cfg(target_os = "android")]
            android,
        })?;

        let weak_for_settle = Arc::downgrade(self);
        let settle: Arc<dyn Fn(u64) -> Settle + Send + Sync> = Arc::new(move |token| {
            let weak = Weak::clone(&weak_for_settle);
            Settle::new(move |result| {
                if let Some(target) = weak.upgrade()
                    && !target.script_scope.cancel_token().is_cancelled()
                {
                    target.deliver_io_event(IoEvent::Plugin { token, result });
                }
            })
        });
        let weak_for_delivery = Arc::downgrade(self);
        let post_delivery = Arc::new(move |delivery: Delivery| {
            if let Some(target) = weak_for_delivery.upgrade()
                && !target.script_scope.cancel_token().is_cancelled()
            {
                target.deliver_js_io(delivery);
            }
        });

        let clock = Arc::clone(&self.lane);
        let decoder = Arc::clone(&spec.decoder);
        let script_execution = match self.execution_policy {
            ScriptExecutionPolicy::MainInteractive => ScriptExecution::PlatformUi,
            ScriptExecutionPolicy::BackgroundPool { .. } => ScriptExecution::DedicatedUi,
        };
        let config = ModuleConfig {
            registry: Arc::new(registry),
            exec: Arc::new(RtExec {
                runtime: self.worker_pool.handle(),
                io,
                main: Some(main_runner),
            }),
            settle,
            post_delivery: Some(post_delivery),
            transport_clock: Some(Arc::new(move || {
                crate::host::timing::ms_i64(clock.monotonic_ms())
            })),
            asset_reader: Some(Arc::new(move |relative, limit| {
                decoder.read_packaged_asset(relative, limit)
            })),
            platform_view_capabilities: None,
            script_execution,
        };
        let session = self
            .loader
            .open(&spec.program, open, config)
            .map_err(BootError::Session)?;
        Ok((session, script_plugins))
    }
}
