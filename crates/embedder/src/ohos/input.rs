//! HarmonyOS XComponent touch, mouse, hover, and key event translation.

use crate::types::{
    Button, Buttons, InputEvent, Key, KeyPress, Modifiers, Phase, PointerEvent, PointerId,
    PointerKind, ScrollPhase,
};

use super::scene_point;

// OHOS `native_xcomponent_key_event.h` key codes.
pub const KEY_BACK: i32 = 2;
pub const KEY_0: i32 = 2000;
pub const KEY_9: i32 = 2009;
pub const KEY_DPAD_UP: i32 = 2012;
pub const KEY_DPAD_DOWN: i32 = 2013;
pub const KEY_DPAD_LEFT: i32 = 2014;
pub const KEY_DPAD_RIGHT: i32 = 2015;
pub const KEY_A: i32 = 2017;
pub const KEY_Z: i32 = 2042;
pub const KEY_COMMA: i32 = 2043;
pub const KEY_PERIOD: i32 = 2044;
pub const KEY_ALT_LEFT: i32 = 2045;
pub const KEY_ALT_RIGHT: i32 = 2046;
pub const KEY_SHIFT_LEFT: i32 = 2047;
pub const KEY_SHIFT_RIGHT: i32 = 2048;
pub const KEY_TAB: i32 = 2049;
pub const KEY_SPACE: i32 = 2050;
pub const KEY_ENTER: i32 = 2054;
pub const KEY_DEL: i32 = 2055;
pub const KEY_MINUS: i32 = 2057;
pub const KEY_EQUALS: i32 = 2058;
pub const KEY_SLASH: i32 = 2064;
pub const KEY_ESCAPE: i32 = 2070;
pub const KEY_FORWARD_DEL: i32 = 2071;
pub const KEY_CTRL_LEFT: i32 = 2072;
pub const KEY_CTRL_RIGHT: i32 = 2073;
pub const KEY_META_LEFT: i32 = 2076;
pub const KEY_META_RIGHT: i32 = 2077;
pub const KEY_MOVE_HOME: i32 = 2081;
pub const KEY_MOVE_END: i32 = 2082;

pub const UI_AXIS_ACTION_BEGIN: i32 = 1;
pub const UI_AXIS_ACTION_UPDATE: i32 = 2;
pub const UI_AXIS_ACTION_END: i32 = 3;
pub const UI_AXIS_ACTION_CANCEL: i32 = 4;

// `<arkui/ui_input_event.h>` `ArkUI_ModifierKeyName` bit flags.
pub const ARKUI_MODIFIER_KEY_CTRL: u64 = 1 << 0;
pub const ARKUI_MODIFIER_KEY_SHIFT: u64 = 1 << 1;
pub const ARKUI_MODIFIER_KEY_ALT: u64 = 1 << 2;
pub const ARKUI_MODIFIER_KEY_FN: u64 = 1 << 3;

/// Converts OHOS API 20+ `OH_NativeXComponent_GetKeyEventModifierKeyStates` /
/// `OH_ArkUI_UIInputEvent_GetModifierKeyStates` bit flags into Impasto [`Modifiers`].
pub fn modifiers_from_ohos_bits(bits: u64) -> Modifiers {
    let mut mask = 0u8;
    if bits & ARKUI_MODIFIER_KEY_SHIFT != 0 {
        mask |= Modifiers::SHIFT;
    }
    if bits & ARKUI_MODIFIER_KEY_CTRL != 0 {
        mask |= Modifiers::CONTROL;
    }
    if bits & ARKUI_MODIFIER_KEY_ALT != 0 {
        mask |= Modifiers::ALT;
    }
    if bits & ARKUI_MODIFIER_KEY_FN != 0 {
        mask |= Modifiers::META;
    }
    Modifiers::from_bits(mask)
}

/// API 12..=19 fallback keyboard modifier state machine (cleared on window blur to avoid stuck keys).
#[derive(Clone, Copy, Debug, Default)]
pub struct OhosModifierTracker {
    left_shift: bool,
    right_shift: bool,
    left_ctrl: bool,
    right_ctrl: bool,
    left_alt: bool,
    right_alt: bool,
    left_meta: bool,
    right_meta: bool,
}

impl OhosModifierTracker {
    pub fn update(&mut self, key_code: i32, down: bool) {
        match key_code {
            KEY_SHIFT_LEFT => self.left_shift = down,
            KEY_SHIFT_RIGHT => self.right_shift = down,
            KEY_CTRL_LEFT => self.left_ctrl = down,
            KEY_CTRL_RIGHT => self.right_ctrl = down,
            KEY_ALT_LEFT => self.left_alt = down,
            KEY_ALT_RIGHT => self.right_alt = down,
            KEY_META_LEFT => self.left_meta = down,
            KEY_META_RIGHT => self.right_meta = down,
            _ => {}
        }
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn modifiers(&self) -> Modifiers {
        let mut mask = 0u8;
        if self.left_shift || self.right_shift {
            mask |= Modifiers::SHIFT;
        }
        if self.left_ctrl || self.right_ctrl {
            mask |= Modifiers::CONTROL;
        }
        if self.left_alt || self.right_alt {
            mask |= Modifiers::ALT;
        }
        if self.left_meta || self.right_meta {
            mask |= Modifiers::META;
        }
        Modifiers::from_bits(mask)
    }
}

/// Translates an `ArkUI_UIInputEvent` axis event (mouse wheel, trackpad scroll, or pinch zoom)
/// into an Impasto [`PointerEvent`].
#[expect(
    clippy::too_many_arguments,
    clippy::cast_possible_truncation,
    reason = "explicit geometric fields from ArkUI axis event avoid hidden host state; scroll/zoom deltas fit in f32"
)]
pub fn build_axis_event(
    action: i32,
    x_px: f32,
    y_px: f32,
    dx: f64,
    dy: f64,
    pinch_scale: f64,
    timestamp_ns: i64,
    density: f32,
    modifiers: Modifiers,
) -> Option<PointerEvent> {
    let (x, y) = scene_point(x_px, y_px, density)?;
    let scroll_phase = match action {
        UI_AXIS_ACTION_BEGIN => ScrollPhase::Began,
        UI_AXIS_ACTION_UPDATE => ScrollPhase::Changed,
        UI_AXIS_ACTION_END => ScrollPhase::Ended,
        UI_AXIS_ACTION_CANCEL => ScrollPhase::Cancelled,
        _ => ScrollPhase::Discrete,
    };
    let is_pinch = pinch_scale.is_finite()
        && pinch_scale > 0.0
        && (pinch_scale - 1.0).abs() > 1e-4
        && dx.abs() < 1e-4
        && dy.abs() < 1e-4;
    let (phase, out_dx, out_dy, zoom) = if is_pinch {
        (Phase::Zoom, 0.0, 0.0, pinch_scale as f32)
    } else {
        if !dx.is_finite() || !dy.is_finite() {
            return None;
        }
        (Phase::Wheel, dx as f32, dy as f32, 0.0)
    };
    Some(PointerEvent {
        pointer: PointerId(0),
        kind: PointerKind::Mouse,
        phase,
        x,
        y,
        time_ms: timestamp_ns as f64 / 1_000_000.0,
        button: Button::None,
        buttons: Buttons::empty(),
        modifiers,
        dx: out_dx,
        dy: out_dy,
        scroll_phase,
        zoom,
        pen: None,
    })
}

pub const TOUCH_DOWN: i32 = 0;
pub const TOUCH_UP: i32 = 1;
pub const TOUCH_MOVE: i32 = 2;
pub const TOUCH_CANCEL: i32 = 3;

pub const MOUSE_PRESS: i32 = 1;
pub const MOUSE_RELEASE: i32 = 2;
pub const MOUSE_MOVE: i32 = 3;
pub const MOUSE_CANCEL: i32 = 4;

pub const MOUSE_BUTTON_LEFT: i32 = 0x01;
pub const MOUSE_BUTTON_RIGHT: i32 = 0x02;
pub const MOUSE_BUTTON_MIDDLE: i32 = 0x04;

pub fn touch_phase(kind: i32) -> Option<Phase> {
    match kind {
        TOUCH_DOWN => Some(Phase::Down),
        TOUCH_MOVE => Some(Phase::Move),
        TOUCH_UP => Some(Phase::Up),
        TOUCH_CANCEL => Some(Phase::Cancel),
        _ => None,
    }
}

pub fn mouse_phase(action: i32) -> Option<Phase> {
    match action {
        MOUSE_PRESS => Some(Phase::Down),
        MOUSE_MOVE => Some(Phase::Move),
        MOUSE_RELEASE => Some(Phase::Up),
        MOUSE_CANCEL => Some(Phase::Cancel),
        _ => None,
    }
}

pub fn mouse_button(button: i32) -> Button {
    match button {
        MOUSE_BUTTON_LEFT => Button::Primary,
        MOUSE_BUTTON_RIGHT => Button::Secondary,
        MOUSE_BUTTON_MIDDLE => Button::Auxiliary,
        _ => Button::None,
    }
}

/// Translate an OHOS `TouchPoint` into an Impasto [`PointerEvent`].
pub fn build_touch_event(
    pointer_id: i32,
    phase: Phase,
    x_px: f32,
    y_px: f32,
    timestamp_ns: i64,
    density: f32,
) -> Option<PointerEvent> {
    let (x, y) = match scene_point(x_px, y_px, density) {
        Some(point) => point,
        None if phase == Phase::Cancel => (f32::NAN, f32::NAN),
        None => return None,
    };
    let (button, buttons) = match phase {
        Phase::Down | Phase::Move => (Button::Primary, Buttons::from_bits(1)),
        Phase::Up => (Button::Primary, Buttons::empty()),
        Phase::Cancel | Phase::Wheel | Phase::Zoom => (Button::None, Buttons::empty()),
    };
    Some(PointerEvent {
        pointer: PointerId(pointer_id as u64),
        kind: PointerKind::Touch,
        phase,
        x,
        y,
        time_ms: timestamp_ns as f64 / 1_000_000.0,
        button,
        buttons,
        modifiers: Modifiers::empty(),
        dx: 0.0,
        dy: 0.0,
        scroll_phase: ScrollPhase::Discrete,
        zoom: 0.0,
        pen: None,
    })
}

/// Translate an OHOS `MouseEvent` into an Impasto [`PointerEvent`].
pub fn build_mouse_event(
    action: i32,
    button_bits: i32,
    x_px: f32,
    y_px: f32,
    timestamp_ns: i64,
    density: f32,
) -> Option<PointerEvent> {
    let phase = mouse_phase(action)?;
    let (x, y) = scene_point(x_px, y_px, density)?;
    let button = mouse_button(button_bits);
    let buttons = match phase {
        Phase::Down | Phase::Move => {
            let mut mask = 0u8;
            if button_bits & MOUSE_BUTTON_LEFT != 0 {
                mask |= 1;
            }
            if button_bits & MOUSE_BUTTON_RIGHT != 0 {
                mask |= 2;
            }
            if button_bits & MOUSE_BUTTON_MIDDLE != 0 {
                mask |= 4;
            }
            Buttons::from_bits(mask)
        }
        Phase::Up | Phase::Cancel | Phase::Wheel | Phase::Zoom => Buttons::empty(),
    };
    Some(PointerEvent {
        pointer: PointerId(0),
        kind: PointerKind::Mouse,
        phase,
        x,
        y,
        time_ms: timestamp_ns as f64 / 1_000_000.0,
        button,
        buttons,
        modifiers: Modifiers::empty(),
        dx: 0.0,
        dy: 0.0,
        scroll_phase: ScrollPhase::Discrete,
        zoom: 0.0,
        pen: None,
    })
}

/// Translate an OHOS hardware key code into an Impasto [`InputEvent`].
pub fn map_key_event(action_down: bool, key_code: i32, modifiers: Modifiers) -> Option<InputEvent> {
    if key_code == KEY_BACK {
        return action_down.then_some(InputEvent::Back);
    }
    let shift = modifiers.contains(Modifiers::SHIFT);
    let ctrl = modifiers.contains(Modifiers::CONTROL);
    let key = match key_code {
        KEY_DEL if ctrl => Key::DeleteWord,
        KEY_DEL => Key::Backspace,
        KEY_FORWARD_DEL if ctrl => Key::DeleteWordForward,
        KEY_FORWARD_DEL => Key::Delete,
        KEY_ENTER => Key::Enter,
        KEY_TAB => Key::Tab,
        KEY_ESCAPE => Key::Escape,
        KEY_DPAD_LEFT if ctrl => Key::WordLeft,
        KEY_DPAD_LEFT => Key::Left,
        KEY_DPAD_RIGHT if ctrl => Key::WordRight,
        KEY_DPAD_RIGHT => Key::Right,
        KEY_DPAD_UP => Key::Up,
        KEY_DPAD_DOWN => Key::Down,
        KEY_MOVE_HOME if ctrl => Key::DocumentStart,
        KEY_MOVE_HOME => Key::Home,
        KEY_MOVE_END if ctrl => Key::DocumentEnd,
        KEY_MOVE_END => Key::End,
        KEY_SPACE => Key::Char(' '),
        KEY_COMMA => Key::Char(if shift { '<' } else { ',' }),
        KEY_PERIOD => Key::Char(if shift { '>' } else { '.' }),
        KEY_MINUS => Key::Char(if shift { '_' } else { '-' }),
        KEY_EQUALS => Key::Char(if shift { '+' } else { '=' }),
        KEY_SLASH => Key::Char(if shift { '?' } else { '/' }),
        KEY_0..=KEY_9 => {
            let offset = u8::try_from(key_code - KEY_0).ok()?;
            let ch = char::from(b'0' + offset);
            Key::Char(ch)
        }
        KEY_A..=KEY_Z => {
            let base = if shift { b'A' } else { b'a' };
            let offset = u8::try_from(key_code - KEY_A).ok()?;
            let ch = char::from(base + offset);
            Key::Char(ch)
        }
        _ => return None,
    };
    let press = KeyPress::with_modifiers(key, modifiers);
    Some(if action_down {
        InputEvent::Key(press)
    } else {
        InputEvent::KeyUp(press)
    })
}

#[cfg(target_env = "ohos")]
pub(crate) fn dispatch_xcomponent_touch(
    component: *mut super::sys::OH_NativeXComponent,
    window: *mut std::ffi::c_void,
    density: f32,
    surface: &dyn crate::SurfaceHandle,
) -> bool {
    use crate::types::{PointerHistory, PointerSample};

    let mut raw = std::mem::MaybeUninit::<super::sys::OH_NativeXComponent_TouchEvent>::zeroed();
    // SAFETY: `component` and `window` are live for the callback duration.
    let status = unsafe {
        super::sys::OH_NativeXComponent_GetTouchEvent(component, window, raw.as_mut_ptr())
    };
    if status != super::sys::OH_NATIVEXCOMPONENT_RESULT_SUCCESS {
        return false;
    }
    // SAFETY: `GetTouchEvent` succeeded and populated `raw`.
    let touch = unsafe { raw.assume_init() };
    let should_prime = matches!(touch.type_, TOUCH_DOWN | TOUCH_MOVE);
    let count = (touch.numPoints as usize).min(super::sys::OH_MAX_TOUCH_POINTS_NUMBER);
    let points = if count > 0 {
        &touch.touchPoints[..count]
    } else {
        &[]
    };

    // Collect historical samples for Move events so velocity estimators get full 120/240Hz fidelity.
    let mut historical_by_id: Vec<(i32, PointerSample)> = Vec::new();
    if touch.type_ == TOUCH_MOVE {
        let mut hist_count: i32 = 0;
        let mut hist_ptr: *mut super::sys::OH_NativeXComponent_HistoricalPoint =
            std::ptr::null_mut();
        // SAFETY: `component` and `window` are live; `hist_ptr` is owned by ArkUI for the callback.
        let h_status = unsafe {
            super::sys::OH_NativeXComponent_GetHistoricalPoints(
                component,
                window,
                &mut hist_count,
                &mut hist_ptr,
            )
        };
        if h_status == super::sys::OH_NATIVEXCOMPONENT_RESULT_SUCCESS
            && hist_count > 0
            && !hist_ptr.is_null()
        {
            // SAFETY: `hist_ptr` points to `hist_count` valid elements for this callback.
            let slice = unsafe { std::slice::from_raw_parts(hist_ptr, hist_count as usize) };
            for sample in slice {
                if let Some((x, y)) = scene_point(sample.x, sample.y, density) {
                    historical_by_id.push((
                        sample.id,
                        PointerSample {
                            x,
                            y,
                            time_ms: sample.timeStamp as f64 / 1_000_000.0,
                        },
                    ));
                }
            }
        }
    }

    if points.is_empty() {
        if let Some(phase) = touch_phase(touch.type_)
            && let Some(event) =
                build_touch_event(touch.id, phase, touch.x, touch.y, touch.timeStamp, density)
        {
            surface.post_command(crate::PlatformCommand::Pointer(event));
        }
        return should_prime;
    }

    let mut commands = Vec::with_capacity(points.len());
    for point in points {
        let Some(phase) = touch_phase(point.type_) else {
            continue;
        };
        // Only emit the changed finger on Down/Up; emit all fingers on Move/Cancel.
        if matches!(phase, Phase::Down | Phase::Up) && point.id != touch.id {
            continue;
        }
        let Some(event) =
            build_touch_event(point.id, phase, point.x, point.y, point.timeStamp, density)
        else {
            continue;
        };
        if phase == Phase::Move && !historical_by_id.is_empty() {
            let mut history = Box::new(PointerHistory::default());
            for (id, sample) in &historical_by_id {
                if *id == point.id && sample.time_ms.is_finite() && sample.time_ms < event.time_ms {
                    history.push(*sample);
                }
            }
            if !history.as_slice().is_empty() {
                commands.push(crate::PlatformCommand::PointerMoves { event, history });
                continue;
            }
        }
        commands.push(crate::PlatformCommand::Pointer(event));
    }
    if !commands.is_empty() {
        let mut iter = commands.into_iter();
        surface.post_command_batch(&mut iter);
    }
    should_prime
}

#[cfg(test)]
mod tests {
    use crate::types::{Button, InputEvent, Key, Modifiers, Phase, PointerKind};

    use super::{
        KEY_A, KEY_BACK, KEY_DEL, KEY_DPAD_LEFT, KEY_ENTER, MOUSE_BUTTON_LEFT, MOUSE_PRESS,
        TOUCH_DOWN, build_mouse_event, build_touch_event, map_key_event, touch_phase,
    };

    #[test]
    fn maps_touch_and_mouse_events_with_density() {
        assert_eq!(touch_phase(TOUCH_DOWN), Some(Phase::Down));
        let touch = build_touch_event(3, Phase::Down, 300.0, 600.0, 5_000_000, 3.0);
        assert!(touch.is_some());
        if let Some(ev) = touch {
            assert_eq!(ev.pointer.0, 3);
            assert_eq!(ev.kind, PointerKind::Touch);
            assert_eq!(ev.x, 100.0);
            assert_eq!(ev.y, 200.0);
            assert_eq!(ev.time_ms, 5.0);
            assert_eq!(ev.button, Button::Primary);
        }

        let mouse = build_mouse_event(MOUSE_PRESS, MOUSE_BUTTON_LEFT, 90.0, 120.0, 10_000_000, 2.0);
        assert!(mouse.is_some());
        if let Some(ev) = mouse {
            assert_eq!(ev.kind, PointerKind::Mouse);
            assert_eq!(ev.phase, Phase::Down);
            assert_eq!(ev.x, 45.0);
            assert_eq!(ev.y, 60.0);
            assert_eq!(ev.button, Button::Primary);
        }
    }

    #[test]
    fn maps_ohos_keycodes_and_modifiers() {
        assert_eq!(
            map_key_event(true, KEY_BACK, Modifiers::empty()),
            Some(InputEvent::Back)
        );
        assert_eq!(map_key_event(false, KEY_BACK, Modifiers::empty()), None);

        let enter = map_key_event(true, KEY_ENTER, Modifiers::empty());
        assert!(matches!(enter, Some(InputEvent::Key(p)) if p.key == Key::Enter));

        let word_left = map_key_event(
            true,
            KEY_DPAD_LEFT,
            Modifiers::from_bits(Modifiers::CONTROL),
        );
        assert!(matches!(word_left, Some(InputEvent::Key(p)) if p.key == Key::WordLeft));

        let del_word = map_key_event(true, KEY_DEL, Modifiers::from_bits(Modifiers::CONTROL));
        assert!(matches!(del_word, Some(InputEvent::Key(p)) if p.key == Key::DeleteWord));

        let upper_a = map_key_event(true, KEY_A, Modifiers::from_bits(Modifiers::SHIFT));
        assert!(matches!(upper_a, Some(InputEvent::Key(p)) if p.key == Key::Char('A')));
    }

    #[test]
    fn tracks_modifiers_and_translates_axis_wheel_and_pinch() {
        use super::{
            ARKUI_MODIFIER_KEY_ALT, ARKUI_MODIFIER_KEY_CTRL, ARKUI_MODIFIER_KEY_SHIFT,
            KEY_CTRL_LEFT, KEY_SHIFT_LEFT, KEY_SHIFT_RIGHT, OhosModifierTracker,
            UI_AXIS_ACTION_UPDATE, build_axis_event, modifiers_from_ohos_bits,
        };
        use crate::types::ScrollPhase;

        let bits = ARKUI_MODIFIER_KEY_SHIFT | ARKUI_MODIFIER_KEY_CTRL | ARKUI_MODIFIER_KEY_ALT;
        let m = modifiers_from_ohos_bits(bits);
        assert!(m.contains(Modifiers::SHIFT));
        assert!(m.contains(Modifiers::CONTROL));
        assert!(m.contains(Modifiers::ALT));
        assert!(!m.contains(Modifiers::META));

        let mut tracker = OhosModifierTracker::default();
        tracker.update(KEY_SHIFT_LEFT, true);
        tracker.update(KEY_SHIFT_RIGHT, true);
        tracker.update(KEY_CTRL_LEFT, true);
        assert!(tracker.modifiers().contains(Modifiers::SHIFT));
        assert!(tracker.modifiers().contains(Modifiers::CONTROL));
        tracker.update(KEY_SHIFT_LEFT, false);
        assert!(tracker.modifiers().contains(Modifiers::SHIFT));
        tracker.clear();
        assert_eq!(tracker.modifiers(), Modifiers::empty());

        let wheel = build_axis_event(
            UI_AXIS_ACTION_UPDATE,
            300.0,
            600.0,
            -12.0,
            24.0,
            0.0,
            8_000_000,
            3.0,
            Modifiers::from_bits(Modifiers::CONTROL),
        )
        .expect("wheel event");
        assert_eq!(wheel.phase, Phase::Wheel);
        assert_eq!(wheel.scroll_phase, ScrollPhase::Changed);
        assert_eq!(wheel.dx, -12.0);
        assert_eq!(wheel.dy, 24.0);
        assert!(wheel.modifiers.contains(Modifiers::CONTROL));

        let zoom = build_axis_event(
            UI_AXIS_ACTION_UPDATE,
            300.0,
            600.0,
            0.0,
            0.0,
            1.25,
            9_000_000,
            3.0,
            Modifiers::empty(),
        )
        .expect("zoom event");
        assert_eq!(zoom.phase, Phase::Zoom);
        assert_eq!(zoom.zoom, 1.25);
    }
}
