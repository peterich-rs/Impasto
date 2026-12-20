//! Back, pointer, zoom, key, and context-menu JNI entrypoints.

use embedder::Command;
use engine::session::{InputEvent as EditEvent, Key};
use jni::EnvUnowned;
use jni::objects::{JDoubleArray, JObject};
use jni::sys::{jint, jlong};

use super::{jni_guard, with_env};
use crate::app::{edit_event, host};
use crate::insets::scene_point;
use crate::motion::android_wheel;
use crate::textinput::{self, KeyOutcome};

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeBack(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    handle: jlong,
) {
    jni_guard(|| {
        let Some(host) = host(handle) else {
            return;
        };
        host.clear_pending();
        let visible = host.ui(|ui| ui.ime.ime_client || ui.ime.ime_bottom > 0);
        if visible {
            host.link.post(Command::ImeDismissed);
        } else {
            host.link.post(Command::Input(EditEvent::Back));
        }
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeBackGesture(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    handle: jlong,
    phase: jint,
    value: f32,
) {
    jni_guard(|| {
        use engine::session::BackGesture;
        let Some(host) = host(handle) else {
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
        host.link.post(Command::BackGesture(event));
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativePointer<'local>(
    mut env: EnvUnowned<'local>,
    _class: JObject<'local>,
    handle: jlong,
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
    use engine::input::{PointerHistory, PointerSample};

    let Some(host) = host(handle) else {
        return;
    };
    let (x, y) = match scene_point(x, y, density) {
        Some(point) => point,
        None if phase == 3 => (f32::NAN, f32::NAN),
        None => return,
    };
    let kind = match kind {
        1 => engine::input::PointerKind::Mouse,
        2 => engine::input::PointerKind::Pen,
        _ => engine::input::PointerKind::Touch,
    };
    let button = match button {
        1 => engine::input::Button::Primary,
        2 => engine::input::Button::Secondary,
        3 => engine::input::Button::Auxiliary,
        _ => engine::input::Button::None,
    };
    if phase == 5 {
        let Some((dx, dy)) = android_wheel(wheel_x, wheel_y) else {
            return;
        };
        let mut event = engine::input::PointerEvent::wheel(x, y, time_ms as f64, dx, dy);
        event.pointer = engine::input::PointerId(pointer_id as u64);
        event.kind = kind;
        event.modifiers = engine::input::Modifiers::from_bits(modifiers as u8);
        host.link.post(Command::Pointer(event));
        return;
    }
    let (x, y) = if phase == 6 { (-1.0, -1.0) } else { (x, y) };
    let phase = match phase {
        0 => engine::input::Phase::Down,
        1 | 4 | 6 => engine::input::Phase::Move,
        2 => engine::input::Phase::Up,
        3 => engine::input::Phase::Cancel,
        _ => return,
    };
    let button = if phase == engine::input::Phase::Cancel {
        engine::input::Button::None
    } else if kind == engine::input::PointerKind::Touch && button == engine::input::Button::None {
        engine::input::Button::Primary
    } else {
        button
    };
    let event = engine::input::PointerEvent {
        pointer: engine::input::PointerId(pointer_id as u64),
        kind,
        phase,
        x,
        y,
        time_ms: time_ms as f64,
        button,
        buttons: engine::input::Buttons::from_bits(buttons as u8),
        modifiers: engine::input::Modifiers::from_bits(modifiers as u8),
        dx: 0.0,
        dy: 0.0,
        scroll_phase: engine::input::ScrollPhase::Discrete,
        zoom: 0.0,
        pen: None,
    };
    if phase == engine::input::Phase::Move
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
            host.link.post(Command::PointerMoves { event, history });
            return;
        }
    }
    host.link.post(Command::Pointer(event));
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeZoom(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    handle: jlong,
    scale: f32,
    x: f32,
    y: f32,
    time_ms: jlong,
    density: f32,
) {
    jni_guard(|| {
        let Some(host) = host(handle) else {
            return;
        };
        let Some((x, y)) = scene_point(x, y, density) else {
            return;
        };
        if !scale.is_finite() || scale <= 0.0 {
            return;
        }
        let mut event = engine::input::PointerEvent::zoom(x, y, time_ms as f64, scale);
        event.kind = engine::input::PointerKind::Touch;
        host.link.post(Command::Pointer(event));
    })
}

#[cfg_attr(not(feature = "app-entry"), unsafe(no_mangle))]
pub extern "system" fn Java_dev_impasto_host_NativeBridge_nativeKey(
    _env: EnvUnowned<'_>,
    _class: JObject<'_>,
    handle: jlong,
    action: jint,
    key_code: jint,
    meta: jint,
    unicode: jint,
) {
    jni_guard(|| {
        let Some(host) = host(handle) else {
            return;
        };
        let down = action == 0;
        let shift = meta & 1 != 0;
        let ctrl = meta & 2 != 0;
        let ime = host.ui(|ui| ui.ime.ime_client);
        let modifiers = engine::input::Modifiers::from_bits(meta as u8);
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
                host.link.post(Command::Input(EditEvent::KeyUp(
                    engine::session::KeyPress::with_modifiers(key, modifiers),
                )));
            }
            return;
        }
        if down {
            let code = key_code as u32;
            if code == textinput::KEY_COPY {
                host.clear_pending();
                host.link.post(Command::Input(EditEvent::Copy));
                return;
            }
            if code == textinput::KEY_CUT {
                host.clear_pending();
                host.link.post(Command::Input(EditEvent::Cut));
                return;
            }
            if code == textinput::KEY_PASTE {
                host.clear_pending();
                let text = host.bridge.clipboard_text();
                host.link.post(Command::Input(EditEvent::Paste {
                    plain: text,
                    html: None,
                }));
                return;
            }
            if !ime && let Some(text) = character {
                host.link.post(Command::Input(EditEvent::Key(
                    engine::session::KeyPress::with_modifiers(Key::Char(text), modifiers),
                )));
                if ctrl || modifiers.contains(engine::input::Modifiers::META) || text == ' ' {
                    return;
                }
                let edits = host.ui(|ui| ui.ime.client.commit(&text.to_string()));
                host.post_edits(edits);
                return;
            }
        }
        match textinput::map_key(down, key_code as u32, ime, shift, ctrl) {
            Some(KeyOutcome::Dismiss) => {
                host.clear_pending();
                host.link.post(Command::ImeDismissed);
            }
            Some(KeyOutcome::Back) => {
                host.clear_pending();
                host.link.post(Command::Input(EditEvent::Back));
            }
            Some(KeyOutcome::Edit { edit, shift }) => {
                host.clear_pending();
                if let Some(event) = edit_event(edit, shift) {
                    host.link.post(Command::Input(event));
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
    handle: jlong,
    kind: jint,
) {
    jni_guard(|| {
        let Some(host) = host(handle) else {
            return;
        };
        host.clear_pending();
        match kind {
            1 => host.link.post(Command::Input(EditEvent::Copy)),
            2 => host.link.post(Command::Input(EditEvent::Cut)),
            3 => {
                let text = host.bridge.clipboard_text();
                host.link.post(Command::Input(EditEvent::Paste {
                    plain: text,
                    html: None,
                }));
            }
            4 => host.link.post(Command::Input(EditEvent::SelectAll)),
            _ => {}
        }
    })
}
