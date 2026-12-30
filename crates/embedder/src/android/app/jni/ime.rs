//! IME input-connection synchronization and action JNI entrypoints.

use crate::PlatformCommand;
use crate::types::{InputEvent as EditEvent, Key};
use jni::EnvUnowned;
use jni::objects::{JObject, JString};
use jni::sys::{jboolean, jint, jlong};

use super::{java_string, jni_guard, with_env};
use crate::android::app::{IME_HIDE, IME_UPDATE, surface_handle};

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeDismissIme(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    surface: jlong,
) {
    jni_guard(|| {
        if let Some(surf) = surface_handle(surface) {
            surf.surface.post_command(PlatformCommand::ImeDismissed);
        }
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeSync<'local>(
    mut env: EnvUnowned<'local>,
    _class: JObject<'local>,
    surface: jlong,
    client: jlong,
    sequence: jlong,
    text: JString<'local>,
    sel_start: jint,
    sel_end: jint,
    comp_start: jint,
    comp_end: jint,
) {
    with_env(&mut env, |env| {
        let Some(surf) = surface_handle(surface) else {
            return Ok(());
        };
        let text = java_string(env, &text)?.unwrap_or_default();
        let start = u32::try_from(sel_start).unwrap_or(0);
        let end = u32::try_from(sel_end).unwrap_or(start);
        let compose = if comp_start >= 0 && comp_end > comp_start {
            Some((comp_start as u32)..(comp_end as u32))
        } else {
            None
        };
        let client = u64::from_ne_bytes(client.to_ne_bytes());
        let sequence = u64::from_ne_bytes(sequence.to_ne_bytes());
        let accepted = surf.ui(|ui| {
            if client == 0 || ui.ime.editing_client != client || sequence <= ui.ime.edit_sequence {
                return false;
            }
            ui.ime.edit_sequence = sequence;
            ui.ime.client.apply_state(&text, start..end, compose);
            ui.ime.pending_user = Some(text.clone());
            true
        });
        if !accepted {
            return Ok(());
        }
        surf.surface
            .post_command(PlatformCommand::Input(EditEvent::ReplaceIme {
                client,
                sequence,
                text,
                start,
                end,
                compose_start: comp_start,
                compose_end: comp_end,
            }));
        Ok(())
    });
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeAction(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    surface: jlong,
) {
    jni_guard(|| {
        let Some(surf) = surface_handle(surface) else {
            return;
        };
        surf.clear_pending();
        surf.surface
            .post_command(PlatformCommand::Input(EditEvent::Key(
                crate::types::KeyPress::new(Key::Enter),
            )));
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeImeAction(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    surface: jlong,
    client: jlong,
    action: jint,
) {
    jni_guard(|| {
        use crate::types::TextInputAction;

        let Some(surf) = surface_handle(surface) else {
            return;
        };
        let action = match action {
            2 => TextInputAction::Go,
            3 => TextInputAction::Search,
            4 => TextInputAction::Send,
            5 => TextInputAction::Next,
            6 => TextInputAction::Done,
            7 => TextInputAction::Previous,
            _ => TextInputAction::None,
        };
        surf.clear_pending();
        surf.surface
            .post_command(PlatformCommand::Input(EditEvent::ImeAction {
                client: u64::from_ne_bytes(client.to_ne_bytes()),
                action,
            }));
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeAccept<'local>(
    mut env: EnvUnowned<'local>,
    _class: JObject<'local>,
    surface: jlong,
    op: jint,
    client: jlong,
    text: JString<'local>,
    sel_start: jint,
    sel_end: jint,
    comp_start: jint,
    comp_end: jint,
) -> jboolean {
    with_env(&mut env, |env| {
        let Some(surf) = surface_handle(surface) else {
            return Ok(false);
        };
        let text = java_string(env, &text)?.unwrap_or_default();
        let client = u64::from_ne_bytes(client.to_ne_bytes());
        let accept = surf.ui(|ui| {
            if op == IME_HIDE {
                ui.ime.client.apply_state("", 0..0, None);
                ui.ime.pending_user = None;
                ui.ime.ime_client = false;
                ui.ime.editing_client = 0;
                ui.ime.edit_sequence = 0;
                return true;
            }
            if op == IME_UPDATE
                && client == ui.ime.editing_client
                && ui
                    .ime
                    .pending_user
                    .as_deref()
                    .is_some_and(|expected| expected != text)
            {
                return false;
            }
            ui.ime.pending_user = None;
            ui.ime.ime_client = true;
            if ui.ime.editing_client != client {
                ui.ime.editing_client = client;
                ui.ime.edit_sequence = 0;
            }
            let compose = if comp_start < 0 || comp_end < comp_start {
                None
            } else {
                Some((comp_start as u32)..(comp_end as u32))
            };
            let start = u32::try_from(sel_start).unwrap_or(0);
            let end = u32::try_from(sel_end).unwrap_or(start);
            ui.ime.client.apply_state(&text, start..end, compose);
            true
        });
        Ok(accept)
    })
}
