//! Accessibility semantics and autofill JNI entrypoints.

use embedder::Command;
use jni::EnvUnowned;
use jni::objects::{JObject, JString};
use jni::sys::{jboolean, jint, jlong};

use super::{java_string, jni_guard, with_env};
use crate::app::host;

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeSemanticsEnabled(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    handle: jlong,
    enabled: jboolean,
    autofill: jboolean,
) {
    jni_guard(|| {
        if let Some(host) = host(handle) {
            host.link.post(Command::SemanticsEnabled(enabled));
            host.link.post(Command::AutofillEnabled(autofill));
        }
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeActivate(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    handle: jlong,
    id: jlong,
) {
    jni_guard(|| {
        let Some(host) = host(handle) else {
            return;
        };
        host.link.post(Command::SemanticsAction(
            engine::semantics::SemanticsAction::Activate(engine::semantics::SemanticsId(id as u64)),
        ));
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeScroll(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    handle: jlong,
    id: jlong,
    forward: jboolean,
) {
    jni_guard(|| {
        let Some(host) = host(handle) else {
            return;
        };
        let id = engine::semantics::SemanticsId(id as u64);
        let (dx, dy) = {
            let nodes = host
                .bridge
                .semantics
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let Some(node) = nodes.iter().find(|node| node.id == id) else {
                return;
            };
            if forward {
                node.scroll_forward
            } else {
                node.scroll_backward
            }
        };
        if dx == 0.0 && dy == 0.0 {
            return;
        }
        host.link.post(Command::SemanticsAction(
            engine::semantics::SemanticsAction::Scroll { id, dx, dy },
        ));
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeSetText<'local>(
    mut env: EnvUnowned<'local>,
    _class: JObject<'local>,
    handle: jlong,
    id: jlong,
    text: JString<'local>,
) {
    with_env(&mut env, |env| {
        let Some(host) = host(handle) else {
            return Ok(());
        };
        let text = java_string(env, &text)?.unwrap_or_default();
        host.link.post(Command::SemanticsAction(
            engine::semantics::SemanticsAction::SetText {
                id: engine::semantics::SemanticsId(id as u64),
                text,
            },
        ));
        Ok(())
    });
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeAutofill<'local>(
    mut env: EnvUnowned<'local>,
    _class: JObject<'local>,
    handle: jlong,
    id: jlong,
    text: JString<'local>,
) {
    with_env(&mut env, |env| {
        let Some(host) = host(handle) else {
            return Ok(());
        };
        let text = java_string(env, &text)?.unwrap_or_default();
        host.link.post(Command::SemanticsAction(
            engine::semantics::SemanticsAction::Autofill {
                id: engine::semantics::SemanticsId(id as u64),
                text,
            },
        ));
        Ok(())
    });
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeSetSelection(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    handle: jlong,
    id: jlong,
    start: jint,
    end: jint,
) {
    jni_guard(|| {
        if let (Some(host), Ok(start), Ok(end)) =
            (host(handle), u32::try_from(start), u32::try_from(end))
        {
            host.link.post(Command::SemanticsAction(
                engine::semantics::SemanticsAction::SetSelection {
                    id: engine::semantics::SemanticsId(id as u64),
                    start,
                    end,
                },
            ));
        }
    })
}
