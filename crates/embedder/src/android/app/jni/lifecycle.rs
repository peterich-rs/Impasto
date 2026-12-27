//! Host lifecycle, window session, settings, and platform channel JNI entrypoints.

use std::sync::Arc;

use crate::Lifecycle;
use jni::EnvUnowned;
use jni::objects::{JObject, JString};
use jni::sys::{jboolean, jlong};

use super::{asset_manager, early_log, java_string, jni_guard, with_env};
use crate::android::app::{
    Attach, NEXT_HOST, WINDOW_SESSIONS, attach, detach, host, publish_metrics, release_window,
};
use crate::android::surface::Renderer;

fn settings_from(
    locale: String,
    text_scale: f32,
    dark: bool,
    reduce_motion: bool,
    bold_text: bool,
    high_contrast: bool,
) -> crate::types::PlatformSettings {
    crate::types::PlatformSettings {
        locale,
        text_scale: if text_scale.is_finite() && text_scale > 0.0 {
            text_scale
        } else {
            1.0
        },
        brightness: if dark {
            crate::types::Brightness::Dark
        } else {
            crate::types::Brightness::Light
        },
        reduce_motion,
        reduce_transparency: false,
        bold_text,
        high_contrast,
    }
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeCreateWindowSession(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
) -> jlong {
    jni_guard(|| {
        let id = NEXT_HOST.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        WINDOW_SESSIONS
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(id, crate::WindowSession::default());
        id
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeCloseWindowSession(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    id: jlong,
) {
    jni_guard(|| {
        WINDOW_SESSIONS
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(&id);
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeAttach<'local>(
    mut env: EnvUnowned<'local>,
    _class: JObject<'local>,
    view: JObject<'local>,
    assets: JObject<'local>,
    script: JString<'local>,
    launch_url: JString<'local>,
    saved_state: JString<'local>,
    replayed_intent: jboolean,
    renderer: JString<'local>,
    locale: JString<'local>,
    text_scale: f32,
    dark: jboolean,
    reduce_motion: jboolean,
    bold_text: jboolean,
    high_contrast: jboolean,
    window_session_id: jlong,
) -> jlong {
    with_env(&mut env, |env| {
        let _ = crate::mono_ns();
        let script = java_string(env, &script)?;
        let launch_url = crate::android::nonempty_url(java_string(env, &launch_url)?.as_deref());
        let saved_state = java_string(env, &saved_state)?;
        let renderer = match java_string(env, &renderer)?.as_deref() {
            None | Some("auto") => Renderer::Auto,
            Some("vulkan") => Renderer::Vulkan,
            Some("gles") => Renderer::Gles,
            Some(other) => {
                early_log(&format!("unknown Android renderer {other}"));
                return Ok(0);
            }
        };
        let locale = java_string(env, &locale)?.unwrap_or_default();
        let assets = match asset_manager(env, &assets) {
            Ok(assets) => assets,
            Err(message) => {
                early_log(&message);
                return Ok(0);
            }
        };
        let window_session = if window_session_id == 0 {
            crate::WindowSession::default()
        } else {
            let sessions = WINDOW_SESSIONS
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let Some(session) = sessions.get(&window_session_id) else {
                return Ok(0);
            };
            session.clone()
        };
        let view = env.new_global_ref(&view)?;
        let request = Attach {
            view,
            assets,
            script,
            launch_url,
            saved_state,
            window_session,
            replayed_intent,
            renderer,
            settings: settings_from(
                locale,
                text_scale,
                dark,
                reduce_motion,
                bold_text,
                high_contrast,
            ),
        };
        match attach(env, request) {
            Ok(handle) => Ok(handle),
            Err(message) => {
                early_log(&message);
                Ok(0)
            }
        }
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeSavedState<'local>(
    mut env: EnvUnowned<'local>,
    _class: JObject<'local>,
    handle: jlong,
) -> JString<'local> {
    with_env(&mut env, |env| {
        host(handle)
            .and_then(|host| host.bridge.restoration.saved_state())
            .map_or_else(|| Ok(JString::null()), |state| env.new_string(state))
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativePlatformPending(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    handle: jlong,
    request: jlong,
) -> jboolean {
    jni_guard(|| {
        host(handle).is_some_and(|host| {
            u64::try_from(request).is_ok_and(|id| host.bridge.native_channel.contains(id))
        })
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeDetach(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    handle: jlong,
) {
    jni_guard(|| {
        detach(handle);
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeReleaseWindow(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    handle: jlong,
    keep_plugin_state: jboolean,
) {
    jni_guard(|| {
        if let Some(host) = host(handle) {
            release_window(&host, keep_plugin_state);
        }
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeAttachWindow<'local>(
    mut env: EnvUnowned<'local>,
    _class: JObject<'local>,
    handle: jlong,
    view: JObject<'local>,
) -> jboolean {
    with_env(&mut env, |env| {
        let Some(host) = host(handle) else {
            return Ok(false);
        };
        let view = Arc::new(env.new_global_ref(&view)?);
        {
            let mut slot = host
                .bridge
                .view
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if slot.is_some() {
                return Ok(false);
            }
            *slot = Some(Arc::clone(&view));
        }
        let enabled = host
            .bridge
            .back_enabled
            .load(std::sync::atomic::Ordering::Acquire);
        env.call_method(
            view.as_obj(),
            jni::jni_str!("setBackEnabled"),
            jni::jni_sig!("(Z)V"),
            &[jni::objects::JValue::Bool(enabled)],
        )?;
        Ok(true)
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeSessionReady(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    handle: jlong,
) {
    jni_guard(|| {
        let Some(host) = host(handle) else {
            return;
        };
        let first = host.ui(|ui| !std::mem::replace(&mut ui.session_ready, true));
        if first {
            publish_metrics(&host);
        }
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativePlatformResult<'local>(
    mut env: EnvUnowned<'local>,
    _class: JObject<'local>,
    handle: jlong,
    request: jlong,
    payload: JString<'local>,
    error: JString<'local>,
) -> jboolean {
    with_env(&mut env, |env| {
        let (Some(host), Ok(id)) = (host(handle), u64::try_from(request)) else {
            return Ok(false);
        };
        let result = if let Some(error) = java_string(env, &error)? {
            Err(crate::plugin::os::ChannelError::Platform(error))
        } else {
            Ok(java_string(env, &payload)?)
        };
        Ok(host.bridge.native_channel.complete(id, result))
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativePlatformEvent<'local>(
    mut env: EnvUnowned<'local>,
    _class: JObject<'local>,
    handle: jlong,
    topic: JString<'local>,
    payload: JString<'local>,
) -> jboolean {
    with_env(&mut env, |env| {
        let Some(host) = host(handle) else {
            return Ok(false);
        };
        let (Some(topic), Some(payload)) = (java_string(env, &topic)?, java_string(env, &payload)?)
        else {
            return Ok(false);
        };
        Ok(host.bridge.native_events.emit(&topic, &payload))
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeResume(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    handle: jlong,
) {
    jni_guard(|| {
        let Some(host) = host(handle) else {
            return;
        };
        host.link
            .post(crate::PlatformCommand::Lifecycle(Lifecycle::Resumed));
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeInactive(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    handle: jlong,
) {
    jni_guard(|| {
        let Some(host) = host(handle) else {
            return;
        };
        host.link
            .post(crate::PlatformCommand::Lifecycle(Lifecycle::Inactive));
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeHidden(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    handle: jlong,
) {
    jni_guard(|| {
        let Some(host) = host(handle) else {
            return;
        };
        host.link
            .post(crate::PlatformCommand::Lifecycle(Lifecycle::Hidden));
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeTrimMemory(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    handle: jlong,
) {
    jni_guard(|| {
        let Some(host) = host(handle) else {
            return;
        };
        host.link.post(crate::PlatformCommand::MemoryWarning);
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeFocus(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    handle: jlong,
    focused: jboolean,
) {
    jni_guard(|| {
        let Some(host) = host(handle) else {
            return;
        };
        host.link.post(crate::PlatformCommand::WindowFocus(focused));
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeSettings<'local>(
    mut env: EnvUnowned<'local>,
    _class: JObject<'local>,
    handle: jlong,
    locale: JString<'local>,
    text_scale: f32,
    dark: jboolean,
    reduce_motion: jboolean,
    bold_text: jboolean,
    high_contrast: jboolean,
) {
    with_env(&mut env, |env| {
        let Some(host) = host(handle) else {
            return Ok(());
        };
        let locale = java_string(env, &locale)?.unwrap_or_default();
        host.link
            .post(crate::PlatformCommand::Settings(settings_from(
                locale,
                text_scale,
                dark,
                reduce_motion,
                bold_text,
                high_contrast,
            )));
        Ok(())
    });
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeLaunchUrl<'local>(
    mut env: EnvUnowned<'local>,
    _class: JObject<'local>,
    handle: jlong,
    url: JString<'local>,
) {
    with_env(&mut env, |env| {
        let Some(host) = host(handle) else {
            return Ok(());
        };
        if let Some(url) = crate::android::nonempty_url(java_string(env, &url)?.as_deref()) {
            host.link.post(crate::PlatformCommand::LaunchUrl(url));
        }
        Ok(())
    });
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeInvalidate(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    handle: jlong,
) {
    jni_guard(|| {
        if let Some(host) = host(handle) {
            host.link.post(crate::PlatformCommand::Invalidate);
        }
    })
}
