#[cfg(debug_assertions)]
use std::rc::Rc;
use std::sync::Arc;

#[cfg(debug_assertions)]
use crate::session::FrameTime;
use crate::session::{Metrics, PlatformSettings};

use super::raster_engine::RasterEngine;
use super::{UiEngine, arm, flush_gpu, refresh_wake, session_call};
use crate::host::command::Command;
use crate::host::error::BootError;

pub(super) fn handle(
    runtime: &mut UiEngine,
    command: Command,
    input_entry_ns: Option<u64>,
) -> Result<bool, BootError> {
    match command {
        #[cfg(any(debug_assertions, feature = "devtools-server"))]
        Command::Devtools { query, reply } => {
            if !reply.is_closed()
                || matches!(
                    query,
                    crate::host::command::DevtoolsQuery::ClearOverlay { .. }
                        | crate::host::command::DevtoolsQuery::ClearSampler { .. }
                )
            {
                let _ = reply.send(devtools(runtime, query));
            }
            Ok(false)
        }
        #[cfg(debug_assertions)]
        Command::Development { action, reply } => {
            let _ = reply.try_send(development(runtime, action));
            Ok(false)
        }
        command @ (Command::Pointer(_)
        | Command::PointerMoves { .. }
        | Command::Input(_)
        | Command::ImeDismissed
        | Command::Metrics(_)) => input(runtime, command, input_entry_ns),
        command @ (Command::Lifecycle(_)
        | Command::BackGesture(_)
        | Command::WindowDisplay(_)
        | Command::PowerSource(_)
        | Command::WindowStateChanged(_)
        | Command::Settings(_)
        | Command::PointerExit(_)
        | Command::WindowFocus(_)
        | Command::SemanticsEnabled(_)
        | Command::AutofillEnabled(_)
        | Command::SemanticsAction(_)
        | Command::LaunchUrl(_)) => session(runtime, command, input_entry_ns),
        Command::JsIo(delivery) => {
            io_done(runtime, |session| session.io_delivery(delivery));
            Ok(false)
        }
        Command::Io(event) => {
            io_done(runtime, |session| session.io_event(event));
            Ok(false)
        }
        _ => Ok(false),
    }
}

fn input(
    runtime: &mut UiEngine,
    command: Command,
    input_entry_ns: Option<u64>,
) -> Result<bool, BootError> {
    match command {
        Command::Pointer(event) => {
            if matches!(event.phase, crate::input::Phase::Down)
                && let Some(hint) = runtime.loop_state.performance_hint.as_ref()
            {
                hint.notify_interaction();
            }
            if runtime.host.input.push_pointer_at(event, input_entry_ns) {
                arm(runtime);
            }
        }
        Command::PointerMoves { event, history } => {
            if runtime
                .host
                .input
                .push_pointer_moves_at(event, history, input_entry_ns)
            {
                arm(runtime);
            }
        }
        Command::Input(event) => {
            if runtime.host.input.push_input_at(event, input_entry_ns) {
                arm(runtime);
            }
        }
        Command::ImeDismissed => {
            if runtime.host.input.dismiss_ime_at(input_entry_ns) {
                arm(runtime);
            }
        }
        Command::Metrics(metrics) => metrics_cmd(runtime, metrics),
        _ => {}
    }
    Ok(false)
}

fn session(
    runtime: &mut UiEngine,
    command: Command,
    input_entry_ns: Option<u64>,
) -> Result<bool, BootError> {
    match command {
        Command::Lifecycle(state) => lifecycle(runtime, state),
        Command::BackGesture(event) => {
            if let Some(session) = runtime.host.session.as_mut() {
                let mut handled = true;
                session_call(|| handled = session.back_gesture(event));
                if !handled {
                    runtime.host.services.unhandled_back();
                }
                runtime.host.input.note_direct_input(input_entry_ns);
                arm(runtime);
            }
        }
        Command::WindowDisplay(display) => {
            runtime
                .host
                .diagnostics
                .note_refresh_rate(display.refresh_rate);
            if let Some(session) = runtime.host.session.as_mut() {
                session_call(|| session.window_display(display));
                arm(runtime);
            }
        }
        Command::PowerSource(source) => {
            runtime.loop_state.power_source = source;
            let policy = super::effective_frame_rate_policy(runtime);
            runtime.loop_state.compositor.mode.set_policy(policy);
        }
        Command::Settings(settings) => settings_cmd(runtime, &settings),
        Command::WindowStateChanged(key) => {
            if let Some(plugins) = &runtime.host.plugins {
                plugins.window_state_changed(&key);
            }
            io_done(runtime, |session| session.window_state_changed(key));
        }
        Command::PointerExit(event) => {
            if let Some(session) = runtime.host.session.as_mut() {
                session_call(|| session.pointer_exit(event));
                runtime.host.input.note_direct_input(input_entry_ns);
                arm(runtime);
            }
        }
        Command::WindowFocus(focused) => {
            if let Some(plugins) = &runtime.host.plugins {
                plugins.window_focus(focused);
            }
            if let Some(session) = runtime.host.session.as_mut() {
                session_call(|| session.window_focus(focused));
                if !focused {
                    arm(runtime);
                }
            }
        }
        Command::SemanticsEnabled(enabled) => {
            if std::mem::replace(&mut runtime.host.accessibility.semantics_enabled, enabled)
                != enabled
            {
                if let Some(session) = runtime.host.session.as_mut() {
                    session_call(|| session.set_semantics_enabled(enabled));
                }
                arm(runtime);
            }
        }
        Command::AutofillEnabled(enabled) => {
            if std::mem::replace(&mut runtime.host.accessibility.autofill_enabled, enabled)
                != enabled
            {
                if let Some(session) = runtime.host.session.as_mut() {
                    session_call(|| session.set_autofill_enabled(enabled));
                }
                arm(runtime);
            }
        }
        Command::SemanticsAction(action) => {
            if let Some(session) = runtime.host.session.as_mut() {
                session_call(|| session.semantics_action(action));
                runtime.host.input.note_direct_input(input_entry_ns);
                arm(runtime);
            }
        }
        Command::LaunchUrl(url) => launch_url(runtime, url),
        _ => {}
    }
    Ok(false)
}

fn metrics_cmd(runtime: &mut UiEngine, metrics: Metrics) {
    super::note_scale(runtime, metrics.device_pixel_ratio);
    if let Some(devtools) = runtime.host.diagnostics.telemetry.as_ref() {
        devtools.note_metrics(metrics);
    }
    if runtime.host.input.set_metrics(metrics) {
        runtime.loop_state.surface.raster_dirty = true;
        arm(runtime);
    }
}

fn lifecycle(runtime: &mut UiEngine, state: crate::session::Lifecycle) {
    if let Some(plugins) = &runtime.host.plugins {
        plugins.lifecycle(state);
    }
    if let Some(session) = runtime.host.session.as_mut() {
        session_call(|| session.lifecycle(state));
    }
    let arm_frame = match (state, runtime.host.input.is_paused()) {
        (crate::session::Lifecycle::Hidden | crate::session::Lifecycle::Paused, _) => {
            if let Some(hint) = runtime.loop_state.performance_hint.as_ref() {
                hint.set_active(false);
            }
            if let Some(service) = runtime.host.images.service.as_ref() {
                service.pause_animations();
            }
            runtime.graphics.post(RasterEngine::persist_pipeline_cache);
            flush_gpu(runtime, "trim");
            runtime.host.idle_gc.cancel();
            if runtime.host.input.pause() {
                super::ui_frame::flush_frozen_input_on_pause(runtime);
            }
            false
        }
        (crate::session::Lifecycle::Resumed, _) | (crate::session::Lifecycle::Inactive, true) => {
            if let Some(hint) = runtime.loop_state.performance_hint.as_ref() {
                hint.set_active(true);
            }
            let resumed_animations = runtime
                .host
                .images
                .service
                .as_ref()
                .map(|service| service.take_paused_animations())
                .unwrap_or_default();
            if !resumed_animations.is_empty() {
                let reqs = Arc::clone(&runtime.host.images.requirements);
                runtime.graphics.post(move |graphics| {
                    for source in resumed_animations {
                        if reqs.iter().any(|(req, _)| req == &source) {
                            graphics.reload_image(&source);
                        }
                    }
                });
            }
            runtime.loop_state.surface.revision =
                runtime.loop_state.surface.revision.wrapping_add(1);
            runtime.loop_state.surface.raster_dirty = true;
            runtime.update_raster(RasterEngine::resume_and_rearm_surface, |ui, rearmed| {
                if rearmed {
                    ui.loop_state.surface.try_open = true;
                    if !ui.host.input.is_paused() {
                        arm(ui);
                    }
                }
            });
            runtime.loop_state.surface.present_retry_at = None;
            // A stuck armed token cannot be replaced by `arm`. Drop it so resume
            // can post a fresh vsync even if the surface never went away.
            runtime.cancel_vsync();
            let arm = runtime.host.input.resume();
            super::idle_gc::resume(runtime, std::time::Instant::now());
            arm
        }
        (crate::session::Lifecycle::Inactive, false) => false,
        (crate::session::Lifecycle::Detached, _) => {
            if let Some(hint) = runtime.loop_state.performance_hint.as_ref() {
                hint.set_active(false);
            }
            false
        }
    };
    if arm_frame {
        arm(runtime);
    }
    refresh_wake(runtime);
}

fn settings_cmd(runtime: &mut UiEngine, settings: &PlatformSettings) {
    if let Some(session) = runtime.host.session.as_mut() {
        session_call(|| session.settings(settings));
        if session.wants_frame() {
            arm(runtime);
        }
    }
}

fn launch_url(runtime: &mut UiEngine, url: String) {
    if url.is_empty() {
        return;
    }
    if let Some(plugins) = &runtime.host.plugins {
        plugins.open_url(&url);
    }
    if let Some(session) = runtime.host.session.as_mut() {
        session_call(|| session.set_launch_url(&url));
        // A navigation listener can queue reactive work that only flushes
        // on the next frame, before the session reports any frame demand.
        arm(runtime);
    }
}

#[cfg(debug_assertions)]
fn update_source(
    runtime: &mut UiEngine,
    patch: bool,
    source: &str,
) -> Result<&'static str, String> {
    let session = runtime
        .host
        .session
        .as_mut()
        .ok_or("the UI session is unavailable")?;
    if patch {
        if !session.apply_source_patch(source)? {
            return Err("the running script has no hot module graph".to_owned());
        }
        session.set_dev_error(None);
        arm(runtime);
        return Ok("patched");
    }
    let restoration = runtime.host.services.restoration();
    let staged = restoration
        .as_ref()
        .map(crate::host::Restoration::stage_update);
    let now = runtime.loop_state.wake.runner.monotonic_ms();
    let result = session.update_source(
        source,
        Box::new(Rc::clone(&runtime.host.shaper)),
        FrameTime {
            vsync_ms: now,
            target_ms: now,
            interval_ms: 16.0,
            mono_ms: now,
        },
    );
    if result.is_ok() {
        if let Some(update) = staged {
            update.commit();
        }
        runtime.host.input.reset_for_source_update();
        runtime.loop_state.surface.pending_present_input_ns = None;
        runtime.loop_state.surface.revision = runtime.loop_state.surface.revision.wrapping_add(1);
        runtime.loop_state.surface.raster_dirty = true;
        runtime.graphics.post(RasterEngine::invalidate_pictures);
        runtime.host.accessibility.semantics = None;
        runtime.host.diagnostics.diag_armed = false;
        let services = &*runtime.host.services;
        services.apply_ime(&crate::session::ImeUpdate::Hide);
        services.semantics(&[]);
        runtime.host.accessibility.platform_views = Arc::default();
        runtime.host.accessibility.published_views = None;
        if let Some(surface) = runtime.loop_state.surface.active {
            services.platform_views(surface, &[]);
        }
        arm(runtime);
    }
    result.map(|()| "reloaded")
}

#[cfg(debug_assertions)]
fn development(
    runtime: &mut UiEngine,
    action: crate::host::dev_channel::Action,
) -> Result<&'static str, String> {
    use crate::host::dev_channel::{Action, runtime_overlay};
    use crate::session::DevErrorCategory;

    match action {
        Action::Source { patch, code } => {
            let result = update_source(runtime, patch, &code);
            if let Err(error) = &result {
                let category = if patch {
                    DevErrorCategory::HmrRejected
                } else {
                    DevErrorCategory::Runtime
                };
                tracing::error!(target: "impasto::script", "{error}");
                if let Some(session) = &mut runtime.host.session {
                    session.set_dev_error(Some(runtime_overlay(
                        category,
                        "Script update failed",
                        error,
                        "",
                    )));
                }
                arm(runtime);
            }
            result
        }
        Action::Image(path) => {
            let (stem, extension) = path.rsplit_once('.').unwrap_or((&path, ""));
            let base = stem
                .strip_suffix("@2x")
                .or_else(|| stem.strip_suffix("@3x"))
                .unwrap_or(stem);
            let _ =
                super::cache_cmds::handle(runtime, Command::ReloadImage(format!("asset:{base}")));
            let _ = super::cache_cmds::handle(
                runtime,
                Command::ReloadImage(format!("asset:{base}.{extension}")),
            );
            if base != stem {
                let _ = super::cache_cmds::handle(
                    runtime,
                    Command::ReloadImage(format!("asset:{path}")),
                );
            }
            Ok("asset")
        }
        Action::Font { path, bytes } => {
            if let Some(session) = &mut runtime.host.session {
                session.reload_dev_font(&path, bytes)?;
            }
            arm(runtime);
            Ok("asset")
        }
        Action::Overlay(error) => {
            if let Some(session) = &mut runtime.host.session {
                session.set_dev_error(error);
            }
            arm(runtime);
            Ok("overlay")
        }
    }
}

/// Session-side IO completion: deliver the event, arm a frame if the session asks.
fn io_done(runtime: &mut UiEngine, dispatch: impl FnOnce(&mut dyn crate::session::Session)) {
    if let Some(session) = runtime.host.session.as_mut() {
        session_call(|| dispatch(session.as_mut()));
        let wants_frame = session.wants_frame();
        refresh_wake(runtime);
        if wants_frame {
            arm(runtime);
        }
    }
}

#[cfg(any(debug_assertions, feature = "devtools-server"))]
fn devtools(
    runtime: &mut UiEngine,
    query: crate::host::command::DevtoolsQuery,
) -> Result<Vec<u8>, String> {
    use crate::host::command::DevtoolsQuery;

    let session = runtime.host.session.as_mut().ok_or("session closed")?;
    let mut value = None;
    use crate::host::diagnostics::remote_runtime;
    match query {
        DevtoolsQuery::JsMemoryDetail => session_call(|| {
            value = session
                .js_memory_detail()
                .map(|detail| remote_runtime::memory(detail).to_string());
        }),
        DevtoolsQuery::JsResources => session_call(|| {
            value = session
                .js_resources_snapshot()
                .map(|snapshot| remote_runtime::resources(snapshot).to_string());
        }),
        DevtoolsQuery::JsEval { source } => {
            if !runtime.host.diagnostics.console_eval_enabled() {
                return Err("Console evaluation is disabled".to_owned());
            }
            let mut output = Err("Console evaluation interrupted".to_owned());
            session_call(|| output = session.devtools_eval(&source));
            arm(runtime);
            value = Some(serde_json::json!({"result": output?}).to_string());
        }
        DevtoolsQuery::JsRunGc => session_call(|| {
            value = session
                .run_js_gc()
                .map(|result| remote_runtime::gc(result).to_string());
        }),
        DevtoolsQuery::SetSampler { owner, config } => {
            let mut applied = false;
            session_call(|| applied = session.set_js_sampler_config(config));
            if applied {
                runtime.host.diagnostics.set_sampler_owner(owner);
            }
            return if applied {
                Ok(b"true".to_vec())
            } else {
                Err("sampler unavailable".to_owned())
            };
        }
        DevtoolsQuery::ClearSampler { owner } => {
            if runtime.host.diagnostics.clear_sampler_owner(owner) {
                session_call(|| {
                    session.set_js_sampler_config(crate::session::SamplerConfig::default());
                });
            }
            return Ok(b"true".to_vec());
        }

        DevtoolsQuery::ViewLayoutIssues => session_call(|| value = session.inspect_layout_issues()),
        DevtoolsQuery::ViewSnapshot { max_nodes } => {
            session_call(|| value = session.inspector_snapshot_limited(max_nodes))
        }
        DevtoolsQuery::ViewProbe { x, y } => session_call(|| value = session.inspector_probe(x, y)),
        DevtoolsQuery::ViewSetOverlay { owner, config } => {
            let highlight = config
                .highlight_node
                .as_deref()
                .map(str::parse::<u64>)
                .transpose()
                .map_err(|_| "invalid highlight node")?
                .map(crate::NodeId::from_raw);
            session_call(|| {
                session.set_remote_overlay(crate::session::RemoteOverlayConfig {
                    highlight,
                    pick_mode: config.pick_mode,
                    repaint_rainbow: config.repaint_rainbow,
                    layout_scan: config.layout_scan,
                })
            });
            runtime.host.diagnostics.set_overlay_owner(owner);
            arm(runtime);
            return Ok(b"true".to_vec());
        }
        DevtoolsQuery::ClearOverlay { owner } => {
            if runtime.host.diagnostics.clear_overlay_owner(owner) {
                session_call(|| {
                    session.set_remote_overlay(crate::session::RemoteOverlayConfig::default())
                });
                arm(runtime);
            }
            return Ok(b"true".to_vec());
        }
        DevtoolsQuery::ViewRepaintLeaderboard { limit } => {
            session_call(|| {
                let records = session.repaint_leaderboard(limit);
                value =
                    Some(crate::host::diagnostics::remote_views::leaderboard(&records).to_string());
            });
        }
    };
    value
        .map(String::into_bytes)
        .ok_or_else(|| "query unsupported by this session".to_owned())
}
