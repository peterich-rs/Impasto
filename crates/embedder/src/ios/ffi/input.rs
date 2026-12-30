//! iOS `ImpastoSurface` keyboard, IME, key, semantics, back, and pointer/pen C ABI.

use super::*;

/// Updates keyboard occlusion geometry and animation curve on `surface`.
///
/// # Safety
/// `surface` must be null or a live surface handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_surface_keyboard_geometry(
    surface: *mut Arc<IosSurfaceObj>,
    layer_id: u64,
    bottom: f32,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    duration_ms: u32,
    curve: i32,
) {
    ffi_guard(|| {
        if MainThreadMarker::new().is_none() {
            return;
        }
        // SAFETY: `surface` is live for this call.
        let Some(surf) = (unsafe { arc_clone_raw(surface) }) else {
            return;
        };
        if !surf.current_layer(layer_id)
            || [bottom, x, y, w, h].iter().any(|value| !value.is_finite())
        {
            return;
        }
        let previous = *surf
            .viewport
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(mut m) = previous {
            m.view_insets.bottom = bottom.clamp(0.0, m.height);
            m.inset_bottom = m.padding.bottom.max(m.view_insets.bottom);
            m.keyboard_occlusion = (w > 0.0 && h > 0.0).then_some(Rect { x, y, w, h });
            m.keyboard_animation = (duration_ms > 0).then_some(KeyboardAnimation {
                duration_ms,
                curve: match curve {
                    0 => KeyboardCurve::EaseInOut,
                    1 => KeyboardCurve::EaseIn,
                    2 => KeyboardCurve::EaseOut,
                    3 => KeyboardCurve::Linear,
                    7 => KeyboardCurve::PlatformKeyboard,
                    _ => KeyboardCurve::Unknown,
                },
            });
            let bounds = Rect {
                x: 0.0,
                y: 0.0,
                w: m.width,
                h: m.height,
            };
            surf.update_viewport(layer_id, bounds, m);
        }
    });
}

/// Replaces IME text/selection/composition on `surface`.
///
/// # Safety
/// `surface` must be live; `text` must contain `length` readable UTF-8 bytes when non-empty.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_surface_ime_replace(
    surface: *mut Arc<IosSurfaceObj>,
    layer_id: u64,
    client: u64,
    sequence: u64,
    text: *const u8,
    length: usize,
    start: u32,
    end: u32,
    compose_start: i32,
    compose_end: i32,
) {
    ffi_guard(|| {
        if MainThreadMarker::new().is_none() {
            return;
        }
        // SAFETY: `surface` is live for this call.
        let Some(surf) = (unsafe { arc_clone_raw(surface) }) else {
            return;
        };
        if !surf.current_layer(layer_id) || client == 0 || sequence == 0 {
            return;
        }
        // SAFETY: caller supplies the string's byte buffer for this C call.
        let Some(text) = (unsafe { copy_text(text, length) }) else {
            return;
        };
        let compose_valid = match (u32::try_from(compose_start), u32::try_from(compose_end)) {
            (Ok(from), Ok(to)) => {
                from <= to && utf16_boundary(&text, from) && utf16_boundary(&text, to)
            }
            (Err(_), Err(_)) => compose_start == -1 && compose_end == -1,
            _ => false,
        };
        if start <= end
            && utf16_boundary(&text, start)
            && utf16_boundary(&text, end)
            && compose_valid
        {
            surf.surface
                .post_command(PlatformCommand::Input(InputEvent::ReplaceIme {
                    client,
                    sequence,
                    text,
                    start,
                    end,
                    compose_start,
                    compose_end,
                }));
        }
    });
}

/// Dismisses IME session on `surface`.
///
/// # Safety
/// `surface` must be null or a live surface handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_surface_ime_dismiss(
    surface: *mut Arc<IosSurfaceObj>,
    layer_id: u64,
    client: u64,
) {
    ffi_guard(|| {
        if MainThreadMarker::new().is_none() {
            return;
        }
        // SAFETY: `surface` is live for this call.
        if let Some(surf) = unsafe { arc_clone_raw(surface) }
            && surf.current_layer(layer_id)
        {
            surf.surface
                .post_command(PlatformCommand::Input(InputEvent::DismissIme(client)));
        }
    });
}

/// Dispatches an IME action on `surface`.
///
/// # Safety
/// `surface` must be null or a live surface handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_surface_ime_action(
    surface: *mut Arc<IosSurfaceObj>,
    layer_id: u64,
    client: u64,
    action: i32,
) {
    ffi_guard(|| {
        if MainThreadMarker::new().is_none() {
            return;
        }
        // SAFETY: `surface` is live for this call.
        if let Some(surf) = unsafe { arc_clone_raw(surface) }
            && surf.current_layer(layer_id)
        {
            surf.surface
                .post_command(PlatformCommand::Input(InputEvent::ImeAction {
                    client,
                    action: TextInputAction::from_code(action),
                }));
        }
    });
}

/// Dispatches a hardware key press or release (bit 31 of `modifiers`) on `surface`.
///
/// # Safety
/// `surface` and `key` must be null or valid for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_surface_key(
    surface: *mut Arc<IosSurfaceObj>,
    layer_id: u64,
    key: *const c_char,
    modifiers: u32,
) {
    ffi_guard(|| {
        if MainThreadMarker::new().is_none() {
            return;
        }
        // SAFETY: `surface` is live for this call.
        let Some(surf) = (unsafe { arc_clone_raw(surface) }) else {
            return;
        };
        if !surf.current_layer(layer_id) {
            return;
        }
        // SAFETY: `key` is borrowed for this call.
        let Some(key) = (unsafe { string(key) }) else {
            return;
        };
        let released = modifiers & (1 << 31) != 0;
        let modifiers = Modifiers::from_bits(u8::try_from(modifiers & 15).unwrap_or_default());
        if released {
            if let Some(key) = named_key(&key) {
                surf.surface
                    .post_command(PlatformCommand::Input(InputEvent::KeyUp(
                        crate::types::KeyPress::with_modifiers(key, modifiers),
                    )));
            }
            return;
        }
        let key = match key.as_str() {
            "Copy" => InputEvent::Copy,
            "Cut" => InputEvent::Cut,
            "SelectAll" => InputEvent::SelectAll,
            "Undo" => InputEvent::Edit(Edit::Undo),
            "Redo" => InputEvent::Edit(Edit::Redo),
            _ => {
                let Some(key) = named_key(&key) else { return };
                InputEvent::Key(crate::types::KeyPress::with_modifiers(key, modifiers))
            }
        };
        surf.surface.post_command(PlatformCommand::Input(key));
    });
}

/// Toggles VoiceOver semantics and autofill emission on `surface`.
///
/// # Safety
/// `surface` must be null or a live surface handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_surface_semantics_enabled(
    surface: *mut Arc<IosSurfaceObj>,
    enabled: bool,
    autofill: bool,
) {
    ffi_guard(|| {
        if MainThreadMarker::new().is_none() {
            return;
        }
        // SAFETY: `surface` is live for this call.
        if let Some(surf) = unsafe { arc_clone_raw(surface) } {
            surf.surface
                .post_command(PlatformCommand::SemanticsEnabled(enabled));
            surf.surface
                .post_command(PlatformCommand::AutofillEnabled(autofill));
        }
    });
}

/// Dispatches an accessibility semantics action on `surface`.
///
/// # Safety
/// `surface` must be live; `text` must contain `length` readable UTF-8 bytes when used.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_surface_semantics_action(
    surface: *mut Arc<IosSurfaceObj>,
    layer_id: u64,
    id: u64,
    action: u32,
    dx: f32,
    dy: f32,
    start: u32,
    end: u32,
    text: *const u8,
    length: usize,
) {
    ffi_guard(|| {
        if MainThreadMarker::new().is_none() {
            return;
        }
        // SAFETY: `surface` is live for this call.
        let Some(surf) = (unsafe { arc_clone_raw(surface) }) else {
            return;
        };
        if !surf.current_layer(layer_id) {
            return;
        }
        let id = SemanticsId(id);
        let action = match action {
            0 => SemanticsAction::Activate(id),
            1 if dx.is_finite() && dy.is_finite() => SemanticsAction::Scroll { id, dx, dy },
            2 | 4 => {
                // SAFETY: caller keeps UTF-8 buffer alive for this call.
                let Some(text) = (unsafe { copy_text(text, length) }) else {
                    return;
                };
                if action == 2 {
                    SemanticsAction::SetText { id, text }
                } else {
                    SemanticsAction::Autofill { id, text }
                }
            }
            3 => SemanticsAction::SetSelection { id, start, end },
            5 => SemanticsAction::Focus(id),
            _ => return,
        };
        surf.surface
            .post_command(PlatformCommand::SemanticsAction(action));
    });
}

/// Dispatches a predictive back gesture phase on `surface`.
///
/// # Safety
/// `surface` must be null or a live surface handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_surface_back(
    surface: *mut Arc<IosSurfaceObj>,
    layer_id: u64,
    phase: u32,
    progress: f32,
    from_right: bool,
) {
    ffi_guard(|| {
        if MainThreadMarker::new().is_none() {
            return;
        }
        // SAFETY: `surface` is live for this call.
        let Some(surf) = (unsafe { arc_clone_raw(surface) }) else {
            return;
        };
        if !surf.current_layer(layer_id) {
            return;
        }
        let gesture = match phase {
            0 => BackGesture::Started { from_right },
            1 if progress.is_finite() => BackGesture::Progress(progress.clamp(0.0, 1.0)),
            2 => BackGesture::Cancelled,
            3 => BackGesture::Committed,
            _ => return,
        };
        surf.surface
            .post_command(PlatformCommand::BackGesture(gesture));
    });
}

/// Dispatches a pointer event on `surface`.
///
/// # Safety
/// `surface` must be null or a live surface handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_surface_pointer(
    surface: *mut Arc<IosSurfaceObj>,
    pointer: u64,
    kind: u32,
    phase: u32,
    x: f32,
    y: f32,
    seconds: f64,
    button: u32,
    buttons: u32,
    modifiers: u32,
    dx: f32,
    dy: f32,
    zoom: f32,
) {
    ffi_guard(|| {
        if MainThreadMarker::new().is_none() {
            return;
        }
        // SAFETY: `surface` is live for this call.
        let Some(surf) = (unsafe { arc_clone_raw(surface) }) else {
            return;
        };
        let Some(kind) = [
            PointerKind::Touch,
            PointerKind::Mouse,
            PointerKind::Pen,
            PointerKind::Trackpad,
        ]
        .get(kind as usize) else {
            return;
        };
        let Some(phase) = [
            Phase::Down,
            Phase::Move,
            Phase::Up,
            Phase::Cancel,
            Phase::Wheel,
            Phase::Zoom,
        ]
        .get(phase as usize) else {
            return;
        };
        let Some(button) = [
            Button::None,
            Button::Primary,
            Button::Secondary,
            Button::Auxiliary,
        ]
        .get(button as usize) else {
            return;
        };
        if !seconds.is_finite()
            || [x, y, dx, dy, zoom]
                .into_iter()
                .any(|value| !value.is_finite())
        {
            return;
        }
        surf.surface
            .post_command(PlatformCommand::Pointer(PointerEvent {
                pointer: PointerId(pointer),
                kind: *kind,
                phase: *phase,
                x,
                y,
                time_ms: seconds * 1_000.0,
                button: *button,
                buttons: Buttons::from_bits(u8::try_from(buttons & 0b111).unwrap_or_default()),
                modifiers: Modifiers::from_bits(
                    u8::try_from(modifiers & 0b1111).unwrap_or_default(),
                ),
                dx,
                dy,
                scroll_phase: ScrollPhase::Discrete,
                zoom,
                pen: None,
            }));
    });
}

/// Dispatches an Apple Pencil event on `surface`.
///
/// # Safety
/// `surface` must be null or a live surface handle.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_surface_pen(
    surface: *mut Arc<IosSurfaceObj>,
    layer_id: u64,
    pointer: u64,
    phase: u32,
    x: f32,
    y: f32,
    seconds: f64,
    force: f32,
    radius: f32,
    altitude: f32,
    azimuth: f32,
    modifiers: u32,
) {
    ffi_guard(|| {
        if MainThreadMarker::new().is_none() {
            return;
        }
        // SAFETY: `surface` is live for this call.
        let Some(surf) = (unsafe { arc_clone_raw(surface) }) else {
            return;
        };
        if !surf.current_layer(layer_id)
            || !seconds.is_finite()
            || [x, y, force, radius, altitude, azimuth]
                .iter()
                .any(|v| !v.is_finite())
        {
            return;
        }
        let Some(phase) = [Phase::Down, Phase::Move, Phase::Up, Phase::Cancel].get(phase as usize)
        else {
            return;
        };
        let held = matches!(phase, Phase::Down | Phase::Move) && force > 0.0;
        let mut event = PointerEvent::new(*phase, x, y, seconds * 1_000.0);
        event.pointer = PointerId(pointer);
        event.kind = PointerKind::Pen;
        event.button = if *phase == Phase::Move {
            Button::None
        } else {
            Button::Primary
        };
        event.buttons = Buttons::from_bits(if held { Buttons::PRIMARY } else { 0 });
        event.modifiers = Modifiers::from_bits(u8::try_from(modifiers & 15).unwrap_or_default());
        event.pen = Some(PenSample {
            force: force.clamp(0.0, 1.0),
            radius: radius.max(0.0),
            altitude,
            azimuth,
        });
        surf.surface.post_command(PlatformCommand::Pointer(event));
    });
}

/// Dispatches a pointer move sample with optional coalesced history on `surface`.
///
/// # Safety
/// `surface` must be live; a non-null `history` must contain `length` initialized points.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_surface_pointer_move(
    surface: *mut Arc<IosSurfaceObj>,
    layer_id: u64,
    pointer: u64,
    kind: u32,
    latest: ImpastoIOSPointerPoint,
    buttons: u32,
    modifiers: u32,
    force: f32,
    radius: f32,
    altitude: f32,
    azimuth: f32,
    history: *const ImpastoIOSPointerPoint,
    length: usize,
) {
    ffi_guard(|| {
        if MainThreadMarker::new().is_none() {
            return;
        }
        // SAFETY: `surface` is live for this call.
        let Some(surf) = (unsafe { arc_clone_raw(surface) }) else {
            return;
        };
        if !surf.current_layer(layer_id) {
            return;
        }
        let Some(kind) = [
            PointerKind::Touch,
            PointerKind::Mouse,
            PointerKind::Pen,
            PointerKind::Trackpad,
        ]
        .get(kind as usize) else {
            return;
        };
        let Some(latest) = pointer_point(latest.x, latest.y, latest.seconds) else {
            return;
        };
        let pen = (*kind == PointerKind::Pen
            && [force, radius, altitude, azimuth]
                .into_iter()
                .all(f32::is_finite))
        .then_some(PenSample {
            force: force.clamp(0.0, 1.0),
            radius: radius.max(0.0),
            altitude,
            azimuth,
        });
        let event = PointerEvent {
            pointer: PointerId(pointer),
            kind: *kind,
            button: Button::None,
            buttons: Buttons::from_bits(u8::try_from(buttons & 7).unwrap_or_default()),
            modifiers: Modifiers::from_bits(u8::try_from(modifiers & 15).unwrap_or_default()),
            pen,
            ..PointerEvent::new(Phase::Move, latest.x, latest.y, latest.time_ms)
        };
        if history.is_null() || !(1..=PointerHistory::CAPACITY).contains(&length) {
            surf.surface.post_command(PlatformCommand::Pointer(event));
            return;
        }
        // SAFETY: Swift borrows the contiguous point array for the whole call.
        let positions = unsafe { std::slice::from_raw_parts(history, length) };
        let mut history = Box::new(PointerHistory::default());
        for &point in positions {
            if let Some(sample) = pointer_point(point.x, point.y, point.seconds)
                && sample.time_ms < latest.time_ms
            {
                history.push(sample);
            }
        }
        surf.surface
            .post_command(PlatformCommand::PointerMoves { event, history });
    });
}

/// Closes `surface`, retiring any attached layer and consuming the handle.
///
/// # Safety
/// `surface` must be null or a live handle not used again after this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_ios_surface_close(surface: *mut Arc<IosSurfaceObj>) {
    ffi_guard(|| {
        if MainThreadMarker::new().is_none() {
            return;
        }
        // SAFETY: caller transfers unique ownership of `surface`.
        if let Some(surf) = unsafe { arc_take_raw(surface) } {
            surf.shutdown();
        }
    });
}
