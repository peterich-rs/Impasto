//! Accessibility semantics and autofill JNI entrypoints.

use crate::PlatformCommand;
use jni::EnvUnowned;
use jni::objects::{JObject, JString};
use jni::sys::{jboolean, jint, jlong};

use super::{java_string, jni_guard, with_env};
use crate::android::app::surface_handle;

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeSemanticsEnabled(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    surface: jlong,
    enabled: jboolean,
    autofill: jboolean,
) {
    jni_guard(|| {
        if let Some(surf) = surface_handle(surface) {
            surf.surface
                .post_command(PlatformCommand::SemanticsEnabled(enabled));
            surf.surface
                .post_command(PlatformCommand::AutofillEnabled(autofill));
        }
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeActivate(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    surface: jlong,
    id: jlong,
) {
    jni_guard(|| {
        let Some(surf) = surface_handle(surface) else {
            return;
        };
        surf.surface.post_command(PlatformCommand::SemanticsAction(
            crate::types::SemanticsAction::Activate(crate::types::SemanticsId(id as u64)),
        ));
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeScroll(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    surface: jlong,
    id: jlong,
    forward: jboolean,
) {
    jni_guard(|| {
        let Some(surf) = surface_handle(surface) else {
            return;
        };
        let id = crate::types::SemanticsId(id as u64);
        let (dx, dy) = {
            let nodes = surf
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
        surf.surface.post_command(PlatformCommand::SemanticsAction(
            crate::types::SemanticsAction::Scroll { id, dx, dy },
        ));
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeSetText<'local>(
    mut env: EnvUnowned<'local>,
    _class: JObject<'local>,
    surface: jlong,
    id: jlong,
    text: JString<'local>,
) {
    with_env(&mut env, |env| {
        let Some(surf) = surface_handle(surface) else {
            return Ok(());
        };
        let text = java_string(env, &text)?.unwrap_or_default();
        surf.surface.post_command(PlatformCommand::SemanticsAction(
            crate::types::SemanticsAction::SetText {
                id: crate::types::SemanticsId(id as u64),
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
    surface: jlong,
    id: jlong,
    text: JString<'local>,
) {
    with_env(&mut env, |env| {
        let Some(surf) = surface_handle(surface) else {
            return Ok(());
        };
        let text = java_string(env, &text)?.unwrap_or_default();
        surf.surface.post_command(PlatformCommand::SemanticsAction(
            crate::types::SemanticsAction::Autofill {
                id: crate::types::SemanticsId(id as u64),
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
    surface: jlong,
    id: jlong,
    start: jint,
    end: jint,
) {
    jni_guard(|| {
        if let (Some(surf), Ok(start), Ok(end)) = (
            surface_handle(surface),
            u32::try_from(start),
            u32::try_from(end),
        ) {
            surf.surface.post_command(PlatformCommand::SemanticsAction(
                crate::types::SemanticsAction::SetSelection {
                    id: crate::types::SemanticsId(id as u64),
                    start,
                    end,
                },
            ));
        }
    })
}
