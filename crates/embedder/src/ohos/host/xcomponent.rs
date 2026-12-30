//! OHOS `OH_NativeXComponent`, `OH_ArkUI_SurfaceHolder`, and `OH_NativeBuffer` frame bindings.

use super::*;

// ---- XComponent & SurfaceHolder binding ----

fn read_xcomponent_id(component: *mut sys::OH_NativeXComponent) -> Option<String> {
    let mut buf = [0u8; sys::OH_XCOMPONENT_ID_LEN_MAX + 1];
    let mut len = (buf.len() - 1) as u64;
    // SAFETY: `component` is live and `buf` has capacity `len + 1`.
    let status = unsafe {
        sys::OH_NativeXComponent_GetXComponentId(component, buf.as_mut_ptr().cast(), &mut len)
    };
    if status != sys::OH_NATIVEXCOMPONENT_RESULT_SUCCESS {
        return None;
    }
    let actual = usize::try_from(len).unwrap_or(0).min(buf.len() - 1);
    let end = buf[..actual].iter().position(|&b| b == 0).unwrap_or(actual);
    std::str::from_utf8(&buf[..end]).ok().map(str::to_owned)
}

fn read_xcomponent_size(
    component: *mut sys::OH_NativeXComponent,
    window: *const c_void,
) -> PixelSize {
    let (mut w, mut h) = (0u64, 0u64);
    // SAFETY: `component` and `window` are live for the callback.
    let status =
        unsafe { sys::OH_NativeXComponent_GetXComponentSize(component, window, &mut w, &mut h) };
    if status != sys::OH_NATIVEXCOMPONENT_RESULT_SUCCESS {
        return PixelSize::new(0, 0);
    }
    PixelSize::new(u32::try_from(w).unwrap_or(0), u32::try_from(h).unwrap_or(0))
}

pub(crate) fn register_xcomponent(component: *mut sys::OH_NativeXComponent) {
    if component.is_null() {
        return;
    }
    let Some(id) = read_xcomponent_id(component) else {
        sys::early_log("OH_NativeXComponent_GetXComponentId failed");
        return;
    };
    let raw_key = component as usize;
    COMPONENT_TO_ID
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(raw_key, id.clone());
    let binding_id = NEXT_BINDING_ID.fetch_add(1, Ordering::Relaxed);
    {
        let mut map = XCOMPONENTS.lock().unwrap_or_else(|e| e.into_inner());
        let entry = map.entry(id).or_insert_with(|| XComponentSlot {
            binding_id,
            component: raw_key,
            pending_window: None,
            surface: None,
        });
        entry.binding_id = binding_id;
        entry.component = raw_key;
    }

    let cb = XCOMPONENT_CALLBACK.get_or_init(|| sys::OH_NativeXComponent_Callback {
        OnSurfaceCreated: Some(on_surface_created),
        OnSurfaceChanged: Some(on_surface_changed),
        OnSurfaceDestroyed: Some(on_surface_destroyed),
        DispatchTouchEvent: Some(on_touch_event),
    });
    let mouse_cb = MOUSE_CALLBACK.get_or_init(|| sys::OH_NativeXComponent_MouseEvent_Callback {
        DispatchMouseEvent: Some(on_mouse_event),
        DispatchHoverEvent: Some(on_hover_event),
    });
    // SAFETY: `component` is live and `cb`/`mouse_cb` live for `'static`.
    unsafe {
        let _ = sys::OH_NativeXComponent_RegisterCallback(
            component,
            (cb as *const sys::OH_NativeXComponent_Callback).cast_mut(),
        );
        let _ = sys::OH_NativeXComponent_RegisterMouseEventCallback(
            component,
            (mouse_cb as *const sys::OH_NativeXComponent_MouseEvent_Callback).cast_mut(),
        );
        let _ = sys::OH_NativeXComponent_RegisterFocusEventCallback(component, on_focus_event);
        let _ = sys::OH_NativeXComponent_RegisterBlurEventCallback(component, on_blur_event);
        let _ = sys::OH_NativeXComponent_RegisterKeyEventCallback(component, on_key_event);
    }
    let xc_ext = &OhosNdkVTable::get().xcomponent_ext;
    if let Some(reg_show) = xc_ext.register_surface_show {
        // SAFETY: `component` is live and `on_surface_show` is a static C callback.
        unsafe {
            let _ = reg_show(component, on_surface_show);
        }
    }
    if let Some(reg_hide) = xc_ext.register_surface_hide {
        // SAFETY: `component` is live and `on_surface_hide` is a static C callback.
        unsafe {
            let _ = reg_hide(component, on_surface_hide);
        }
    }
    if let Some(reg_axis) = xc_ext.register_ui_input_event {
        // SAFETY: `component` is live and `on_axis_event` handles `ARKUI_UIINPUTEVENT_TYPE_AXIS`.
        unsafe {
            let _ = reg_axis(component, on_axis_event, ARKUI_UIINPUTEVENT_TYPE_AXIS);
        }
    }
}

/// API 19+ `OH_ArkUI_SurfaceHolder` attachment from an ArkTS `FrameNode`.
pub(crate) fn attach_surface_holder(
    env: sys::napi_env,
    surf: &Arc<OhosSurfaceObj>,
    frame_node_val: sys::napi_value,
) -> bool {
    let table = OhosNdkVTable::get();
    let (Some(native_node), Some(sh_fns)) =
        (table.native_node.as_ref(), table.surface_holder.as_ref())
    else {
        return false;
    };
    let mut node: ArkUiNodeHandle = std::ptr::null_mut();
    // SAFETY: called on the ArkTS UI main thread with a live `FrameNode` napi_value.
    if unsafe { (native_node.get_node_handle_from_napi)(env, frame_node_val, &mut node) } != 0
        || node.is_null()
    {
        return false;
    }
    // SAFETY: `node` is a live ArkUI XComponent `FrameNode` handle.
    let holder = unsafe { (sh_fns.create)(node) };
    if holder.is_null() {
        return false;
    }
    // SAFETY: `sh_fns.callback_create` allocates a new ArkUI surface callback handle.
    let callback = unsafe { (sh_fns.callback_create)() };
    if callback.is_null() {
        // SAFETY: `holder` was just created above and is uniquely owned here.
        unsafe { (sh_fns.dispose)(holder) };
        return false;
    }
    let user_data = Box::into_raw(Box::new(Arc::downgrade(surf)));
    // SAFETY: `holder`, `callback`, `node`, and `user_data` are all live and owned here.
    unsafe {
        let _ = (sh_fns.set_user_data)(holder, user_data.cast::<c_void>());
        (sh_fns.set_created)(callback, sh_on_surface_created);
        (sh_fns.set_changed)(callback, sh_on_surface_changed);
        (sh_fns.set_destroyed)(callback, sh_on_surface_destroyed);
        if let Some(set_show) = sh_fns.set_show {
            set_show(callback, sh_on_surface_show);
        }
        if let Some(set_hide) = sh_fns.set_hide {
            set_hide(callback, sh_on_surface_hide);
        }
        if (sh_fns.add_callback)(holder, callback) != 0 {
            (sh_fns.callback_dispose)(callback);
            (sh_fns.dispose)(holder);
            drop(Box::from_raw(user_data));
            return false;
        }
        if let Some(set_rate) = sh_fns.set_expected_rate_range {
            let peak_hz = query_current_display().map_or(120, |d| d.current_refresh_hz.max(120));
            let range = ExpectedRateRange::from_hint(crate::FrameRateHint::Interactive, peak_hz);
            let _ = set_rate(node, range);
        }
    }
    *surf
        .surface_holder
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = Some(SurfaceHolderBinding {
        holder,
        callback,
        user_data,
        _node: node,
    });
    true
}

pub(crate) fn set_window_system_bars(win: &OhosWindowObj, status_bar: bool, nav_bar: bool) -> bool {
    let wid = win.window_id.load(Ordering::Acquire);
    let Some(wm) = OhosNdkVTable::get().window_mgr.as_ref() else {
        return false;
    };
    if wid <= 0 {
        return false;
    }
    let mut ok = true;
    if let Some(f) = wm.set_status_bar_enabled {
        // SAFETY: `wid` is a live ArkUI window id.
        ok &= unsafe { f(wid, status_bar, true) } == 0;
    }
    if let Some(f) = wm.set_navigation_bar_enabled {
        // SAFETY: `wid` is a live ArkUI window id.
        ok &= unsafe { f(wid, nav_bar, true) } == 0;
    }
    ok
}

pub(crate) fn set_window_keep_screen_on(win: &OhosWindowObj, keep_on: bool) -> bool {
    let wid = win.window_id.load(Ordering::Acquire);
    let Some(wm) = OhosNdkVTable::get().window_mgr.as_ref() else {
        return false;
    };
    let Some(f) = wm.set_keep_screen_on else {
        return false;
    };
    if wid <= 0 {
        return false;
    }
    // SAFETY: `wid` is a live ArkUI window id.
    unsafe { f(wid, keep_on) == 0 }
}

unsafe fn surface_from_holder(holder: ArkUiSurfaceHolder) -> Option<Arc<OhosSurfaceObj>> {
    let fns = OhosNdkVTable::get().surface_holder.as_ref()?;
    // SAFETY: `holder` carries our boxed `Weak<OhosSurfaceObj>` while callback is registered.
    let ptr = unsafe { (fns.get_user_data)(holder) }.cast::<Weak<OhosSurfaceObj>>();
    if ptr.is_null() {
        return None;
    }
    // SAFETY: `SurfaceHolderBinding::drop` unregisters the callback before freeing `ptr`.
    unsafe { &*ptr }.upgrade()
}

unsafe extern "C" fn sh_on_surface_created(holder: ArkUiSurfaceHolder) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let Some(fns) = OhosNdkVTable::get().surface_holder.as_ref() else {
            return;
        };
        // SAFETY: `holder` is live for this callback.
        let Some(surf) = (unsafe { surface_from_holder(holder) }) else {
            return;
        };
        // SAFETY: `holder` is live for this callback.
        let raw_win = unsafe { (fns.get_native_window)(holder) };
        // SAFETY: `raw_win` is a live `OHNativeWindow*` returned by ArkUI.
        let Some(retained) = (unsafe { OhosNativeWindow::retain(raw_win) }) else {
            return;
        };
        let pixels = surf.ui(|ui| {
            ui.viewport.as_ref().map_or(PixelSize::new(0, 0), |vp| {
                PixelSize::new(
                    u32::try_from(vp.width_px).unwrap_or(0),
                    u32::try_from(vp.height_px).unwrap_or(0),
                )
            })
        });
        open_surface(&surf, retained, pixels);
    }));
}

unsafe extern "C" fn sh_on_surface_changed(holder: ArkUiSurfaceHolder, width: u64, height: u64) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: `holder` is live for this callback.
        let Some(surf) = (unsafe { surface_from_holder(holder) }) else {
            return;
        };
        let pixels = PixelSize::new(
            u32::try_from(width).unwrap_or(0),
            u32::try_from(height).unwrap_or(0),
        );
        surf.ui(|ui| {
            if let Some(surface) = ui.window.as_mut() {
                surface.pixels = pixels;
            }
        });
        publish_metrics(&surf);
    }));
}

unsafe extern "C" fn sh_on_surface_destroyed(holder: ArkUiSurfaceHolder) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: `holder` is live for this callback.
        if let Some(surf) = unsafe { surface_from_holder(holder) } {
            destroy_surface(&surf);
        }
    }));
}

unsafe extern "C" fn sh_on_surface_show(holder: ArkUiSurfaceHolder) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: `holder` is live for this callback.
        if let Some(surf) = unsafe { surface_from_holder(holder) } {
            surf.surface
                .post_command(PlatformCommand::Lifecycle(crate::Lifecycle::Resumed));
        }
    }));
}

unsafe extern "C" fn sh_on_surface_hide(holder: ArkUiSurfaceHolder) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // SAFETY: `holder` is live for this callback.
        if let Some(surf) = unsafe { surface_from_holder(holder) } {
            surf.surface
                .post_command(PlatformCommand::Lifecycle(crate::Lifecycle::Hidden));
        }
    }));
}

unsafe extern "C" fn on_surface_show(
    component: *mut sys::OH_NativeXComponent,
    _window: *mut c_void,
) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if let Some(surf) = surface_for_component(component) {
            surf.surface
                .post_command(PlatformCommand::Lifecycle(crate::Lifecycle::Resumed));
        }
    }));
}

unsafe extern "C" fn on_surface_hide(
    component: *mut sys::OH_NativeXComponent,
    _window: *mut c_void,
) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if let Some(surf) = surface_for_component(component) {
            surf.surface
                .post_command(PlatformCommand::Lifecycle(crate::Lifecycle::Hidden));
        }
    }));
}

unsafe extern "C" fn on_axis_event(
    component: *mut sys::OH_NativeXComponent,
    event: ArkUiInputEvent,
    event_type: i32,
) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if event.is_null() || event_type != ARKUI_UIINPUTEVENT_TYPE_AXIS {
            return;
        }
        let Some(surf) = surface_for_component(component) else {
            return;
        };
        let Some(ui_fns) = OhosNdkVTable::get().ui_input_ext.as_ref() else {
            return;
        };
        // SAFETY: `event` is a live `ArkUI_UIInputEvent*` for this callback duration.
        let (action, x_px, y_px, dx, dy, pinch, ts_ns, modifiers) = unsafe {
            let action = (ui_fns.get_axis_action)(event);
            let x_px = (ui_fns.get_x)(event);
            let y_px = (ui_fns.get_y)(event);
            let dy = (ui_fns.get_vertical_axis)(event);
            let dx = (ui_fns.get_horizontal_axis)(event);
            let pinch = (ui_fns.get_pinch_scale)(event);
            let ts_ns = (ui_fns.get_event_time)(event);
            let mut mod_bits: u64 = 0;
            let modifiers = if let Some(get_mods) = ui_fns.get_modifier_states
                && get_mods(event, &mut mod_bits) == 0
            {
                input::modifiers_from_ohos_bits(mod_bits)
            } else {
                surf.modifier_tracker
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .modifiers()
            };
            (action, x_px, y_px, dx, dy, pinch, ts_ns, modifiers)
        };
        let density = surf.ui(|ui| ui.density);
        if let Some(pointer) =
            input::build_axis_event(action, x_px, y_px, dx, dy, pinch, ts_ns, density, modifiers)
        {
            surf.surface.post_command(PlatformCommand::Pointer(pointer));
            surf.vsync_driver.prime_touch();
        }
    }));
}

pub(crate) fn bind_xcomponent_arc(surf: &Arc<OhosSurfaceObj>, xcomponent_id: &str) -> bool {
    surf.ui(|ui| {
        ui.xcomponent_id = Some(xcomponent_id.to_owned());
    });
    let (binding_id, component_ptr, pending) = {
        let mut map = XCOMPONENTS.lock().unwrap_or_else(|e| e.into_inner());
        let entry = map
            .entry(xcomponent_id.to_owned())
            .or_insert_with(|| XComponentSlot {
                binding_id: NEXT_BINDING_ID.fetch_add(1, Ordering::Relaxed),
                component: 0,
                pending_window: None,
                surface: None,
            });
        entry.surface = Some(Arc::downgrade(surf));
        (
            entry.binding_id,
            entry.component,
            entry.pending_window.take(),
        )
    };
    if component_ptr != 0 {
        let raw_xc = component_ptr as *mut sys::OH_NativeXComponent;
        surf.bridge.a11y.attach_xcomponent(raw_xc);
        surf.vsync_driver
            .bind_xcomponent(binding_id, NonNull::new(raw_xc));
    }
    if let Some((window, pixels)) = pending {
        open_surface(surf, window, pixels);
    }
    true
}

fn surface_for_component(component: *mut sys::OH_NativeXComponent) -> Option<Arc<OhosSurfaceObj>> {
    let id = COMPONENT_TO_ID
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(component as usize))
        .cloned()?;
    let weak = XCOMPONENTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&id)
        .and_then(|slot| slot.surface.clone())?;
    weak.upgrade()
}

unsafe extern "C" fn on_surface_created(
    component: *mut sys::OH_NativeXComponent,
    window: *mut c_void,
) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let Some(id) = COMPONENT_TO_ID
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&(component as usize))
            .cloned()
        else {
            return;
        };
        // SAFETY: `window` is a live `OHNativeWindow*` passed by ArkUI.
        let Some(retained) = (unsafe { OhosNativeWindow::retain(window) }) else {
            return;
        };
        let pixels = read_xcomponent_size(component, window);
        let (binding_id, bound) = {
            let mut map = XCOMPONENTS.lock().unwrap_or_else(|e| e.into_inner());
            let entry = map.entry(id).or_insert_with(|| XComponentSlot {
                binding_id: NEXT_BINDING_ID.fetch_add(1, Ordering::Relaxed),
                component: component as usize,
                pending_window: None,
                surface: None,
            });
            entry.component = component as usize;
            if let Some(surf) = entry.surface.as_ref().and_then(Weak::upgrade) {
                (entry.binding_id, Some(surf))
            } else {
                entry.pending_window = Some((retained, pixels));
                return;
            }
        };
        if let Some(surf) = bound {
            surf.bridge.a11y.attach_xcomponent(component);
            surf.vsync_driver
                .bind_xcomponent(binding_id, NonNull::new(component));
            open_surface(&surf, retained, pixels);
        }
    }));
}

unsafe extern "C" fn on_surface_changed(
    component: *mut sys::OH_NativeXComponent,
    window: *mut c_void,
) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let Some(surf) = surface_for_component(component) else {
            return;
        };
        let pixels = read_xcomponent_size(component, window);
        surf.ui(|ui| {
            if let Some(surface) = ui.window.as_mut()
                && surface.pixels != pixels
            {
                surface.pixels = pixels;
            }
        });
        publish_metrics(&surf);
    }));
}

unsafe extern "C" fn on_surface_destroyed(
    component: *mut sys::OH_NativeXComponent,
    _window: *mut c_void,
) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if let Some(id) = COMPONENT_TO_ID
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&(component as usize))
            .cloned()
        {
            let mut map = XCOMPONENTS.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(slot) = map.get_mut(&id) {
                slot.pending_window = None;
            }
        }
        if let Some(surf) = surface_for_component(component) {
            surf.vsync_driver.bind_xcomponent(0, None);
            destroy_surface(&surf);
        }
    }));
}

unsafe extern "C" fn on_touch_event(component: *mut sys::OH_NativeXComponent, window: *mut c_void) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let Some(surf) = surface_for_component(component) else {
            return;
        };
        let density = surf.ui(|ui| ui.density);
        if input::dispatch_xcomponent_touch(component, window, density, surf.surface.as_ref()) {
            surf.vsync_driver.prime_touch();
        }
    }));
}

unsafe extern "C" fn on_mouse_event(component: *mut sys::OH_NativeXComponent, window: *mut c_void) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let Some(surf) = surface_for_component(component) else {
            return;
        };
        let mut raw = std::mem::MaybeUninit::<sys::OH_NativeXComponent_MouseEvent>::zeroed();
        // SAFETY: `component` and `window` are live for this callback.
        if unsafe { sys::OH_NativeXComponent_GetMouseEvent(component, window, raw.as_mut_ptr()) }
            != sys::OH_NATIVEXCOMPONENT_RESULT_SUCCESS
        {
            return;
        }
        // SAFETY: `GetMouseEvent` succeeded.
        let mouse = unsafe { raw.assume_init() };
        let density = surf.ui(|ui| ui.density);
        if let Some(event) = input::build_mouse_event(
            mouse.action,
            mouse.button,
            mouse.x,
            mouse.y,
            mouse.timestamp,
            density,
        ) {
            surf.surface.post_command(PlatformCommand::Pointer(event));
            surf.vsync_driver.prime_touch();
        }
    }));
}

unsafe extern "C" fn on_hover_event(component: *mut sys::OH_NativeXComponent, is_hover: bool) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if is_hover {
            return;
        }
        let Some(surf) = surface_for_component(component) else {
            return;
        };
        let exit = crate::types::PointerEvent {
            pointer: crate::types::PointerId(0),
            kind: crate::types::PointerKind::Mouse,
            phase: crate::types::Phase::Move,
            x: -1.0,
            y: -1.0,
            time_ms: 0.0,
            button: crate::types::Button::None,
            buttons: crate::types::Buttons::empty(),
            modifiers: crate::types::Modifiers::empty(),
            dx: 0.0,
            dy: 0.0,
            scroll_phase: crate::types::ScrollPhase::Discrete,
            zoom: 0.0,
            pen: None,
        };
        surf.surface
            .post_command(PlatformCommand::PointerExit(exit));
    }));
}

unsafe extern "C" fn on_focus_event(
    component: *mut sys::OH_NativeXComponent,
    _window: *mut c_void,
) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if let Some(surf) = surface_for_component(component) {
            surf.surface.request_focus();
        }
    }));
}

unsafe extern "C" fn on_blur_event(component: *mut sys::OH_NativeXComponent, _window: *mut c_void) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if let Some(surf) = surface_for_component(component) {
            surf.modifier_tracker
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
        }
    }));
}

unsafe extern "C" fn on_key_event(component: *mut sys::OH_NativeXComponent, _window: *mut c_void) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let Some(surf) = surface_for_component(component) else {
            return;
        };
        let mut key_event: *mut sys::OH_NativeXComponent_KeyEvent = std::ptr::null_mut();
        // SAFETY: `component` is live for this callback.
        if unsafe { sys::OH_NativeXComponent_GetKeyEvent(component, &mut key_event) }
            != sys::OH_NATIVEXCOMPONENT_RESULT_SUCCESS
            || key_event.is_null()
        {
            return;
        }
        let (mut action, mut code) = (-1, -1);
        // SAFETY: `key_event` is valid for this callback.
        unsafe {
            let _ = sys::OH_NativeXComponent_GetKeyEventAction(key_event, &mut action);
            let _ = sys::OH_NativeXComponent_GetKeyEventCode(key_event, &mut code);
        }
        if code == input::KEY_BACK {
            return;
        }
        let down = action == sys::OH_NATIVEXCOMPONENT_KEY_ACTION_DOWN;
        let tracked_mods = {
            let mut tracker = surf
                .modifier_tracker
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            tracker.update(code, down);
            tracker.modifiers()
        };
        let modifiers =
            if let Some(get_mods) = OhosNdkVTable::get().xcomponent_ext.get_key_modifiers {
                let mut mod_bits: u64 = 0;
                // SAFETY: `key_event` is valid for this callback.
                if unsafe { get_mods(key_event, &mut mod_bits) } == 0 {
                    input::modifiers_from_ohos_bits(mod_bits)
                } else {
                    tracked_mods
                }
            } else {
                tracked_mods
            };
        if let Some(event) = input::map_key_event(down, code, modifiers) {
            surf.surface.post_command(PlatformCommand::Input(event));
        }
    }));
}

// ---- OH_NativeBuffer hardware texture lease (`libnative_buffer.so`) ----

type NativeBufferRefFn = unsafe extern "C" fn(*mut c_void) -> i32;

struct NativeBufferApi {
    _lib: libloading::Library,
    reference: NativeBufferRefFn,
    unreference: NativeBufferRefFn,
}

fn native_buffer_api() -> Option<&'static NativeBufferApi> {
    static API: OnceLock<Option<NativeBufferApi>> = OnceLock::new();
    API.get_or_init(|| {
        // SAFETY: `libnative_buffer.so` is an OHOS NDK API 9+ system library.
        unsafe {
            let lib = libloading::Library::new("libnative_buffer.so").ok()?;
            let reference = *lib
                .get::<NativeBufferRefFn>(b"OH_NativeBuffer_Reference\0")
                .ok()?;
            let unreference = *lib
                .get::<NativeBufferRefFn>(b"OH_NativeBuffer_Unreference\0")
                .ok()?;
            Some(NativeBufferApi {
                _lib: lib,
                reference,
                unreference,
            })
        }
    })
    .as_ref()
}

/// Retained `OH_NativeBuffer*` + optional sync fence imported on the render thread.
pub(crate) struct OhosHardwareFrame {
    buffer: NonNull<c_void>,
    fence: Mutex<Option<OwnedFd>>,
    size: PixelSize,
}

// SAFETY: `OH_NativeBuffer*` is refcounted by `OH_NativeBuffer_Reference`/`Unreference`.
unsafe impl Send for OhosHardwareFrame {}
// SAFETY: See `Send` impl above.
unsafe impl Sync for OhosHardwareFrame {}

impl OhosHardwareFrame {
    /// Retain `raw_buffer` (`OH_NativeBuffer*`) and optionally adopt `fence_fd` (>= 0).
    ///
    /// # Safety
    /// `raw_buffer` must be a live `OH_NativeBuffer*` and any non-negative `fence_fd` must
    /// transfer unique ownership of a valid sync fence fd.
    pub(crate) unsafe fn retain(
        raw_buffer: *mut c_void,
        fence_fd: i32,
        size: PixelSize,
    ) -> Option<Arc<Self>> {
        let api = native_buffer_api()?;
        let buffer = NonNull::new(raw_buffer)?;
        // SAFETY: `buffer` is a live `OH_NativeBuffer*`.
        if unsafe { (api.reference)(buffer.as_ptr()) } != 0 {
            return None;
        }
        let fence = if fence_fd >= 0 {
            // SAFETY: caller transferred ownership of `fence_fd`.
            Some(unsafe { OwnedFd::from_raw_fd(fence_fd) })
        } else {
            None
        };
        Some(Arc::new(Self {
            buffer,
            fence: Mutex::new(fence),
            size,
        }))
    }

    pub(crate) fn import_image(
        self: &Arc<Self>,
        raster: &dyn RasterBackendHost,
    ) -> Option<GpuImageBox> {
        let acquire_fence = self.fence.lock().unwrap_or_else(|e| e.into_inner()).take();
        let hold = Arc::clone(self);
        // SAFETY: `self.buffer` is retained by `hold` until the release closure runs.
        match unsafe {
            raster.import_hardware_buffer(
                HardwareBufferHandle::OhosNativeBuffer(self.buffer),
                acquire_fence,
                self.size,
                Box::new(move || drop(hold)),
            )
        } {
            Ok(image) => image,
            Err(Status::DeviceLost | Status::OutOfMemory) => None,
            Err(error) => {
                tracing::debug!(target: "impasto::gpu", %error, "OHOS NativeBuffer import failed");
                None
            }
        }
    }
}

impl Drop for OhosHardwareFrame {
    fn drop(&mut self) {
        if let Some(api) = native_buffer_api() {
            // SAFETY: `self.buffer` was retained in `retain()` and is uniquely released here.
            unsafe {
                let _ = (api.unreference)(self.buffer.as_ptr());
            }
        }
    }
}
