//! Back, pointer, zoom, key, and context-menu JNI entrypoints.

use crate::PlatformCommand;
use crate::types::{BackGesture, InputEvent as EditEvent, Key};
use jni::EnvUnowned;
use jni::objects::{JDoubleArray, JObject};
use jni::sys::{jboolean, jint, jlong};

use super::{jni_guard, with_env};
use crate::android::app::{edit_event, surface_handle, window_handle};
use crate::android::insets::scene_point;
use crate::android::motion::android_wheel;
use crate::android::textinput::{self, KeyOutcome};

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeWindowBack(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    window: jlong,
) -> jboolean {
    jni_guard(|| {
        window_handle(window).is_some_and(|win| win.window.dispatch_back(BackGesture::Committed))
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeWindowBackGesture(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    window: jlong,
    phase: jint,
    value: f32,
) -> jboolean {
    jni_guard(|| {
        let Some(win) = window_handle(window) else {
            return false;
        };
        let event = match phase {
            0 => BackGesture::Started {
                from_right: value > 0.0,
            },
            1 if value.is_finite() => BackGesture::Progress(value.clamp(0.0, 1.0)),
            2 => BackGesture::Cancelled,
            3 => BackGesture::Committed,
            _ => return false,
        };
        win.window.dispatch_back(event)
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeBack(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    surface: jlong,
) {
    jni_guard(|| {
        let Some(surf) = surface_handle(surface) else {
            return;
        };
        surf.clear_pending();
        let visible = surf.ui(|ui| ui.ime.ime_client || ui.ime.ime_bottom > 0);
        if visible {
            surf.surface.post_command(PlatformCommand::ImeDismissed);
        } else {
            surf.surface
                .post_command(PlatformCommand::Input(EditEvent::Back));
        }
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeBackGesture(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    surface: jlong,
    phase: jint,
    value: f32,
) {
    jni_guard(|| {
        let Some(surf) = surface_handle(surface) else {
            return;
        };
        let event = match phase {
            0 => BackGesture::Started {
                from_right: value > 0.0,
            },
            1 if value.is_finite() => BackGesture::Progress(value.clamp(0.0, 1.0)),
            2 => BackGesture::Cancelled,
            3 => BackGesture::Committed,
            _ => return,
        };
        surf.surface
            .post_command(PlatformCommand::BackGesture(event));
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativePointer<'local>(
    mut env: EnvUnowned<'local>,
    _class: JObject<'local>,
    surface: jlong,
    phase: jint,
    pointer_id: jlong,
    x: f32,
    y: f32,
    time_ms: jlong,
    kind: jint,
    button: jint,
    buttons: jint,
    modifiers: jint,
    wheel_x: f32,
    wheel_y: f32,
    density: f32,
    positions: JDoubleArray<'local>,
    history_count: jint,
) {
    use crate::types::{PointerHistory, PointerSample};

    let Some(surf) = surface_handle(surface) else {
        return;
    };
    let (x, y) = match scene_point(x, y, density) {
        Some(point) => point,
        None if phase == 3 => (f32::NAN, f32::NAN),
        None => return,
    };
    let kind = match kind {
        1 => crate::types::PointerKind::Mouse,
        2 => crate::types::PointerKind::Pen,
        _ => crate::types::PointerKind::Touch,
    };
    let button = match button {
        1 => crate::types::Button::Primary,
        2 => crate::types::Button::Secondary,
        3 => crate::types::Button::Auxiliary,
        _ => crate::types::Button::None,
    };
    if phase == 5 {
        let Some((dx, dy)) = android_wheel(wheel_x, wheel_y) else {
            return;
        };
        let mut event = crate::types::PointerEvent::wheel(x, y, time_ms as f64, dx, dy);
        event.pointer = crate::types::PointerId(pointer_id as u64);
        event.kind = kind;
        event.modifiers = crate::types::Modifiers::from_bits(modifiers as u8);
        surf.surface.post_command(PlatformCommand::Pointer(event));
        return;
    }
    let (x, y) = if phase == 6 { (-1.0, -1.0) } else { (x, y) };
    let phase = match phase {
        0 => crate::types::Phase::Down,
        1 | 4 | 6 => crate::types::Phase::Move,
        2 => crate::types::Phase::Up,
        3 => crate::types::Phase::Cancel,
        _ => return,
    };
    let button = if phase == crate::types::Phase::Cancel {
        crate::types::Button::None
    } else if kind == crate::types::PointerKind::Touch && button == crate::types::Button::None {
        crate::types::Button::Primary
    } else {
        button
    };
    let event = crate::types::PointerEvent {
        pointer: crate::types::PointerId(pointer_id as u64),
        kind,
        phase,
        x,
        y,
        time_ms: time_ms as f64,
        button,
        buttons: crate::types::Buttons::from_bits(buttons as u8),
        modifiers: crate::types::Modifiers::from_bits(modifiers as u8),
        dx: 0.0,
        dy: 0.0,
        scroll_phase: crate::types::ScrollPhase::Discrete,
        zoom: 0.0,
        pen: None,
    };
    if phase == crate::types::Phase::Move
        && let Ok(count) = usize::try_from(history_count)
        && (1..=PointerHistory::CAPACITY).contains(&count)
    {
        let mut packed = [0.0; PointerHistory::CAPACITY * 3];
        let values = &mut packed[..count * 3];
        let read = with_env(&mut env, |env| {
            if positions.is_null() || positions.len(env)? < values.len() {
                return Ok(false);
            }
            positions.get_region(env, 0, values)?;
            Ok(true)
        });
        if read {
            let mut history = Box::new(PointerHistory::default());
            for &[x, y, time_ms] in values.as_chunks::<3>().0 {
                if let Some((x, y)) = scene_point(x as f32, y as f32, density)
                    && time_ms.is_finite()
                    && time_ms < event.time_ms
                {
                    history.push(PointerSample { x, y, time_ms });
                }
            }
            surf.surface
                .post_command(PlatformCommand::PointerMoves { event, history });
            return;
        }
    }
    surf.surface.post_command(PlatformCommand::Pointer(event));
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeZoom(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    surface: jlong,
    scale: f32,
    x: f32,
    y: f32,
    time_ms: jlong,
    density: f32,
) {
    jni_guard(|| {
        let Some(surf) = surface_handle(surface) else {
            return;
        };
        let Some((x, y)) = scene_point(x, y, density) else {
            return;
        };
        if !scale.is_finite() || scale <= 0.0 {
            return;
        }
        let mut event = crate::types::PointerEvent::zoom(x, y, time_ms as f64, scale);
        event.kind = crate::types::PointerKind::Touch;
        surf.surface.post_command(PlatformCommand::Pointer(event));
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeKey(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    surface: jlong,
    action: jint,
    key_code: jint,
    meta: jint,
    unicode: jint,
) {
    jni_guard(|| {
        let Some(surf) = surface_handle(surface) else {
            return;
        };
        let down = action == 0;
        let shift = meta & 1 != 0;
        let ctrl = meta & 2 != 0;
        let ime = surf.ui(|ui| ui.ime.ime_client);
        let modifiers = crate::types::Modifiers::from_bits(meta as u8);
        let character = char::from_u32(unicode as u32).filter(|ch| !ch.is_control());
        if !down {
            let key = character.map(Key::Char).or_else(|| {
                let KeyOutcome::Edit { edit, shift } =
                    textinput::map_key(true, key_code as u32, ime, shift, ctrl)?
                else {
                    return None;
                };
                let EditEvent::Key(press) = edit_event(edit, shift)? else {
                    return None;
                };
                Some(press.key)
            });
            if action == 1
                && let Some(key) = key
            {
                surf.surface
                    .post_command(PlatformCommand::Input(EditEvent::KeyUp(
                        crate::types::KeyPress::with_modifiers(key, modifiers),
                    )));
            }
            return;
        }
        if down {
            let code = key_code as u32;
            if code == textinput::KEY_COPY {
                surf.clear_pending();
                surf.surface
                    .post_command(PlatformCommand::Input(EditEvent::Copy));
                return;
            }
            if code == textinput::KEY_CUT {
                surf.clear_pending();
                surf.surface
                    .post_command(PlatformCommand::Input(EditEvent::Cut));
                return;
            }
            if code == textinput::KEY_PASTE {
                surf.clear_pending();
                let text = surf.bridge.clipboard_text();
                surf.surface
                    .post_command(PlatformCommand::Input(EditEvent::Paste {
                        plain: text,
                        html: None,
                    }));
                return;
            }
            if !ime && let Some(text) = character {
                let key_cmd = PlatformCommand::Input(EditEvent::Key(
                    crate::types::KeyPress::with_modifiers(Key::Char(text), modifiers),
                ));
                if ctrl || modifiers.contains(crate::types::Modifiers::META) || text == ' ' {
                    surf.surface.post_command(key_cmd);
                    return;
                }
                let edits = surf.ui(|ui| {
                    let edits = ui.ime.client.commit(&text.to_string());
                    if !edits.is_empty() {
                        ui.ime.pending_user = Some(ui.ime.client.text());
                    }
                    edits
                });
                let mut batch = std::iter::once(key_cmd).chain(
                    edits
                        .into_iter()
                        .filter_map(|edit| edit_event(edit, false).map(PlatformCommand::Input)),
                );
                surf.surface.post_command_batch(&mut batch);
                return;
            }
        }
        match textinput::map_key(down, key_code as u32, ime, shift, ctrl) {
            Some(KeyOutcome::Dismiss) => {
                surf.clear_pending();
                surf.surface.post_command(PlatformCommand::ImeDismissed);
            }
            Some(KeyOutcome::Back) => {
                surf.clear_pending();
                surf.surface
                    .post_command(PlatformCommand::Input(EditEvent::Back));
            }
            Some(KeyOutcome::Edit { edit, shift }) => {
                surf.clear_pending();
                if let Some(event) = edit_event(edit, shift) {
                    surf.surface.post_command(PlatformCommand::Input(event));
                }
            }
            None => {}
        }
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeContext(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    surface: jlong,
    kind: jint,
) {
    jni_guard(|| {
        let Some(surf) = surface_handle(surface) else {
            return;
        };
        surf.clear_pending();
        match kind {
            1 => surf
                .surface
                .post_command(PlatformCommand::Input(EditEvent::Copy)),
            2 => surf
                .surface
                .post_command(PlatformCommand::Input(EditEvent::Cut)),
            3 => {
                let text = surf.bridge.clipboard_text();
                surf.surface
                    .post_command(PlatformCommand::Input(EditEvent::Paste {
                        plain: text,
                        html: None,
                    }));
            }
            4 => surf
                .surface
                .post_command(PlatformCommand::Input(EditEvent::SelectAll)),
            _ => {}
        }
    })
}
