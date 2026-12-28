//! Single-threaded serial `OH_NativeImage` consumer executor for zero-copy media & camera frames.
//!
//! Strictly enforces the `<native_image/native_image.h>` thread-safety contract:
//! 1. `onFrameAvailable` NEVER calls any `OH_NativeImage_*` function — it only flips an atomic
//!    flag and signals the dedicated serial consumer thread.
//! 2. All `OH_NativeImage_*` / `OH_ConsumerSurface_*` calls execute exclusively on the single
//!    `impasto-ohos-consumer` thread.
//! 3. Buffers leased to GPU/Skia via [`crate::plugin::NativeHardwareBuffer`] return through
//!    [`ConsumerCmd::ReturnBuffer`] so `ReleaseNativeWindowBuffer` and `OH_NativeImage_Destroy`
//!    never race across threads.

use crate::plugin::{Rotation, SurfaceTransform};

/// Maps OpenHarmony `<native_buffer/native_buffer.h>` `OH_NativeBuffer_TransformType` (`0..=11`)
/// into Impasto's canonical [`SurfaceTransform`].
pub fn map_native_buffer_transform(raw_transform: i32) -> SurfaceTransform {
    match raw_transform {
        0 => SurfaceTransform::IDENTITY,
        1 => SurfaceTransform {
            rotation: Rotation::Deg90,
            flip_x: false,
            flip_y: false,
        },
        2 => SurfaceTransform {
            rotation: Rotation::Deg180,
            flip_x: false,
            flip_y: false,
        },
        3 => SurfaceTransform {
            rotation: Rotation::Deg270,
            flip_x: false,
            flip_y: false,
        },
        4 => SurfaceTransform {
            rotation: Rotation::Deg0,
            flip_x: true,
            flip_y: false,
        },
        5 => SurfaceTransform {
            rotation: Rotation::Deg0,
            flip_x: false,
            flip_y: true,
        }
        .canonical(),
        6 => SurfaceTransform {
            rotation: Rotation::Deg90,
            flip_x: true,
            flip_y: false,
        }
        .canonical(),
        7 => SurfaceTransform {
            rotation: Rotation::Deg90,
            flip_x: false,
            flip_y: true,
        }
        .canonical(),
        8 => SurfaceTransform {
            rotation: Rotation::Deg180,
            flip_x: true,
            flip_y: false,
        }
        .canonical(),
        9 => SurfaceTransform {
            rotation: Rotation::Deg180,
            flip_x: false,
            flip_y: true,
        }
        .canonical(),
        10 => SurfaceTransform {
            rotation: Rotation::Deg270,
            flip_x: true,
            flip_y: false,
        }
        .canonical(),
        11 => SurfaceTransform {
            rotation: Rotation::Deg270,
            flip_x: false,
            flip_y: true,
        }
        .canonical(),
        _ => SurfaceTransform::IDENTITY,
    }
}

/// Maps `OH_Camera` `Camera_ImageRotation` (`0 | 90 | 180 | 270`) + front-camera mirror flag
/// to Impasto's canonical [`SurfaceTransform`].
pub fn map_camera_preview_transform(rotation_deg: i32, mirror_x: bool) -> SurfaceTransform {
    let rotation = match rotation_deg.rem_euclid(360) {
        90 => Rotation::Deg90,
        180 => Rotation::Deg180,
        270 => Rotation::Deg270,
        _ => Rotation::Deg0,
    };
    SurfaceTransform {
        rotation,
        flip_x: mirror_x,
        flip_y: false,
    }
    .canonical()
}

#[cfg(target_env = "ohos")]
mod runtime {
    use std::collections::{HashMap, HashSet};
    use std::ffi::{CStr, CString, c_int, c_void};
    use std::os::fd::{FromRawFd, IntoRawFd, OwnedFd};
    use std::ptr::NonNull;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{Arc, OnceLock, mpsc};

    use crate::Poster;
    use crate::plugin::{FrameGeometry, SurfaceTransform};
    use crate::types::{HardwareBufferHandle, PixelSize};

    use super::super::surface::OhosNativeWindow;
    use super::map_native_buffer_transform;

    // `<native_window/external_window.h>` `NativeWindowOperation::GET_TRANSFORM` (0-based index 15).
    const NATIVE_WINDOW_GET_TRANSFORM: c_int = 15;
    // `<native_buffer/native_buffer.h>` usage flags.
    const NATIVEBUFFER_USAGE_HW_TEXTURE: u64 = 1 << 9;
    const NATIVEBUFFER_USAGE_MEM_DMA: u64 = 1 << 3;

    #[repr(C)]
    struct OH_NativeImage {
        _opaque: [u8; 0],
    }

    type OnFrameAvailableFn = unsafe extern "C" fn(*mut c_void);

    #[repr(C)]
    struct OH_OnFrameAvailableListener {
        context: *mut c_void,
        on_frame_available: Option<OnFrameAvailableFn>,
    }

    #[repr(C)]
    struct OH_NativeBuffer_Config {
        width: i32,
        height: i32,
        format: i32,
        usage: i32,
        stride: i32,
    }

    struct NativeImageApi {
        _img_lib: libloading::Library,
        _buf_lib: libloading::Library,
        _win_lib: libloading::Library,
        consumer_create: Option<unsafe extern "C" fn() -> *mut OH_NativeImage>,
        legacy_create: unsafe extern "C" fn(u32, u32) -> *mut OH_NativeImage,
        set_default_usage: Option<unsafe extern "C" fn(*mut OH_NativeImage, u64) -> i32>,
        set_default_size: Option<unsafe extern "C" fn(*mut OH_NativeImage, i32, i32) -> i32>,
        acquire_native_window: unsafe extern "C" fn(*mut OH_NativeImage) -> *mut c_void,
        get_surface_id: unsafe extern "C" fn(*mut OH_NativeImage, *mut u64) -> i32,
        set_listener: unsafe extern "C" fn(*mut OH_NativeImage, OH_OnFrameAvailableListener) -> i32,
        unset_listener: unsafe extern "C" fn(*mut OH_NativeImage) -> i32,
        acquire_buffer:
            unsafe extern "C" fn(*mut OH_NativeImage, *mut *mut c_void, *mut i32) -> i32,
        release_buffer: unsafe extern "C" fn(*mut OH_NativeImage, *mut c_void, i32) -> i32,
        destroy: unsafe extern "C" fn(*mut *mut OH_NativeImage),
        from_window_buffer: unsafe extern "C" fn(*mut c_void, *mut *mut c_void) -> i32,
        buf_ref: unsafe extern "C" fn(*mut c_void) -> i32,
        buf_unref: unsafe extern "C" fn(*mut c_void) -> i32,
        buf_get_config: unsafe extern "C" fn(*mut c_void, *mut OH_NativeBuffer_Config),
        win_obj_ref: unsafe extern "C" fn(*mut c_void) -> i32,
        win_obj_unref: unsafe extern "C" fn(*mut c_void) -> i32,
        win_handle_opt: Option<unsafe extern "C" fn(*mut c_void, c_int, ...) -> i32>,
    }

    // SAFETY: Function pointers from immutable system `.so` libraries kept alive for `'static`.
    unsafe impl Send for NativeImageApi {}
    // SAFETY: See `Send` impl above.
    unsafe impl Sync for NativeImageApi {}

    fn native_image_api() -> Option<&'static NativeImageApi> {
        static API: OnceLock<Option<NativeImageApi>> = OnceLock::new();
        API.get_or_init(|| {
            // SAFETY: `libnative_image.so`, `libnative_buffer.so`, and `libnative_window.so` are
            // public OHOS NDK libraries loaded dynamically to keep ELF DT_NEEDED within API 12 baseline.
            unsafe {
                let img_lib = libloading::Library::new("libnative_image.so").ok()?;
                let buf_lib = libloading::Library::new("libnative_buffer.so").ok()?;
                let win_lib = libloading::Library::new("libnative_window.so").ok()?;

                let consumer_create = img_lib
                    .get::<unsafe extern "C" fn() -> *mut OH_NativeImage>(
                        b"OH_ConsumerSurface_Create\0",
                    )
                    .ok()
                    .map(|s| *s);
                let legacy_create = *img_lib
                    .get::<unsafe extern "C" fn(u32, u32) -> *mut OH_NativeImage>(
                        b"OH_NativeImage_Create\0",
                    )
                    .ok()?;
                let set_default_usage = img_lib
                    .get::<unsafe extern "C" fn(*mut OH_NativeImage, u64) -> i32>(
                        b"OH_ConsumerSurface_SetDefaultUsage\0",
                    )
                    .ok()
                    .map(|s| *s);
                let set_default_size = img_lib
                    .get::<unsafe extern "C" fn(*mut OH_NativeImage, i32, i32) -> i32>(
                        b"OH_ConsumerSurface_SetDefaultSize\0",
                    )
                    .ok()
                    .map(|s| *s);
                let acquire_native_window = *img_lib
                    .get::<unsafe extern "C" fn(*mut OH_NativeImage) -> *mut c_void>(
                        b"OH_NativeImage_AcquireNativeWindow\0",
                    )
                    .ok()?;
                let get_surface_id = *img_lib
                    .get::<unsafe extern "C" fn(*mut OH_NativeImage, *mut u64) -> i32>(
                        b"OH_NativeImage_GetSurfaceId\0",
                    )
                    .ok()?;
                let set_listener =
                    *img_lib
                        .get::<unsafe extern "C" fn(
                            *mut OH_NativeImage,
                            OH_OnFrameAvailableListener,
                        ) -> i32>(
                            b"OH_NativeImage_SetOnFrameAvailableListener\0"
                        )
                        .ok()?;
                let unset_listener = *img_lib
                    .get::<unsafe extern "C" fn(*mut OH_NativeImage) -> i32>(
                        b"OH_NativeImage_UnsetOnFrameAvailableListener\0",
                    )
                    .ok()?;
                let acquire_buffer = *img_lib
                    .get::<unsafe extern "C" fn(
                        *mut OH_NativeImage,
                        *mut *mut c_void,
                        *mut i32,
                    ) -> i32>(b"OH_NativeImage_AcquireNativeWindowBuffer\0")
                    .ok()?;
                let release_buffer = *img_lib
                    .get::<unsafe extern "C" fn(*mut OH_NativeImage, *mut c_void, i32) -> i32>(
                        b"OH_NativeImage_ReleaseNativeWindowBuffer\0",
                    )
                    .ok()?;
                let destroy = *img_lib
                    .get::<unsafe extern "C" fn(*mut *mut OH_NativeImage)>(
                        b"OH_NativeImage_Destroy\0",
                    )
                    .ok()?;

                let from_window_buffer = *buf_lib
                    .get::<unsafe extern "C" fn(*mut c_void, *mut *mut c_void) -> i32>(
                        b"OH_NativeBuffer_FromNativeWindowBuffer\0",
                    )
                    .ok()?;
                let buf_ref = *buf_lib
                    .get::<unsafe extern "C" fn(*mut c_void) -> i32>(b"OH_NativeBuffer_Reference\0")
                    .ok()?;
                let buf_unref = *buf_lib
                    .get::<unsafe extern "C" fn(*mut c_void) -> i32>(
                        b"OH_NativeBuffer_Unreference\0",
                    )
                    .ok()?;
                let buf_get_config = *buf_lib
                    .get::<unsafe extern "C" fn(*mut c_void, *mut OH_NativeBuffer_Config)>(
                        b"OH_NativeBuffer_GetConfig\0",
                    )
                    .ok()?;

                let win_obj_ref = *win_lib
                    .get::<unsafe extern "C" fn(*mut c_void) -> i32>(
                        b"OH_NativeWindow_NativeObjectReference\0",
                    )
                    .ok()?;
                let win_obj_unref = *win_lib
                    .get::<unsafe extern "C" fn(*mut c_void) -> i32>(
                        b"OH_NativeWindow_NativeObjectUnreference\0",
                    )
                    .ok()?;
                let win_handle_opt = win_lib
                    .get::<unsafe extern "C" fn(*mut c_void, c_int, ...) -> i32>(
                        b"OH_NativeWindow_NativeWindowHandleOpt\0",
                    )
                    .ok()
                    .map(|s| *s);

                Some(NativeImageApi {
                    _img_lib: img_lib,
                    _buf_lib: buf_lib,
                    _win_lib: win_lib,
                    consumer_create,
                    legacy_create,
                    set_default_usage,
                    set_default_size,
                    acquire_native_window,
                    get_surface_id,
                    set_listener,
                    unset_listener,
                    acquire_buffer,
                    release_buffer,
                    destroy,
                    from_window_buffer,
                    buf_ref,
                    buf_unref,
                    buf_get_config,
                    win_obj_ref,
                    win_obj_unref,
                    win_handle_opt,
                })
            }
        })
        .as_ref()
    }

    pub(crate) enum ConsumerCmd {
        CreateSlot {
            slot_id: u64,
            texture_name: String,
            default_size: Option<PixelSize>,
            poster: Poster,
            reply: mpsc::SyncSender<Result<ConsumerSurfaceHandle, String>>,
        },
        UpdateProducerFormat {
            slot_id: u64,
            active_size: Option<PixelSize>,
            transform_override: Option<SurfaceTransform>,
            pixel_aspect_ratio: f32,
        },
        FrameAvailable {
            slot_id: u64,
        },
        ReturnBuffer {
            slot_id: u64,
            win_buf_addr: usize,
            release_fence: Option<OwnedFd>,
        },
        DestroySlot {
            slot_id: u64,
        },
    }

    /// Thread-safe handle returned to C-API media/camera plugins; never exposes `OH_NativeImage*`.
    #[derive(Clone)]
    pub(crate) struct ConsumerSurfaceHandle {
        pub(crate) slot_id: u64,
        #[allow(
            dead_code,
            reason = "numeric OH_NativeImage surface id retained for diagnostics"
        )]
        pub(crate) surface_id: u64,
        pub(crate) surface_id_cstr: Arc<CStr>,
        pub(crate) producer_window: Arc<OhosNativeWindow>,
        tx: mpsc::Sender<ConsumerCmd>,
    }

    impl ConsumerSurfaceHandle {
        pub(crate) fn update_producer_format(
            &self,
            active_size: Option<PixelSize>,
            transform_override: Option<SurfaceTransform>,
            pixel_aspect_ratio: f32,
        ) {
            let _ = self.tx.send(ConsumerCmd::UpdateProducerFormat {
                slot_id: self.slot_id,
                active_size,
                transform_override,
                pixel_aspect_ratio,
            });
        }

        pub(crate) fn destroy(&self) {
            let _ = self.tx.send(ConsumerCmd::DestroySlot {
                slot_id: self.slot_id,
            });
        }
    }

    struct FrameSlotNotify {
        slot_id: u64,
        notified: AtomicBool,
        tx: mpsc::Sender<ConsumerCmd>,
    }

    unsafe extern "C" fn on_frame_available_cb(context: *mut c_void) {
        if context.is_null() {
            return;
        }
        // SAFETY: `context` is a raw pointer to an `Arc<FrameSlotNotify>` kept alive by
        // `ConsumerSlot::notify_raw` until after `OH_NativeImage_UnsetOnFrameAvailableListener`.
        // Strictly obeys the OHOS contract: zero `OH_NativeImage_*` calls inside this callback.
        let notify = unsafe { &*(context as *const FrameSlotNotify) };
        if !notify.notified.swap(true, Ordering::AcqRel) {
            let _ = notify.tx.send(ConsumerCmd::FrameAvailable {
                slot_id: notify.slot_id,
            });
        }
    }

    struct ConsumerSlot {
        image: *mut OH_NativeImage,
        producer_window: Arc<OhosNativeWindow>,
        texture_name: String,
        poster: Poster,
        active_size: Option<PixelSize>,
        transform_override: Option<SurfaceTransform>,
        pixel_aspect_ratio: f32,
        notify_raw: *const FrameSlotNotify,
        in_flight_buffers: HashSet<usize>,
        destroying: bool,
    }

    fn consumer_sender() -> Result<mpsc::Sender<ConsumerCmd>, String> {
        static SENDER: OnceLock<Result<mpsc::Sender<ConsumerCmd>, String>> = OnceLock::new();
        SENDER
            .get_or_init(|| {
                let api = native_image_api().ok_or_else(|| {
                    "libnative_image.so / libnative_buffer.so unavailable".to_owned()
                })?;
                let (tx, rx) = mpsc::channel::<ConsumerCmd>();
                let loop_tx = tx.clone();
                std::thread::Builder::new()
                    .name("impasto-ohos-consumer".into())
                    .spawn(move || run_consumer_loop(api, loop_tx, rx))
                    .map_err(|err| {
                        format!("failed to spawn impasto-ohos-consumer thread: {err}")
                    })?;
                Ok(tx)
            })
            .clone()
    }

    /// Creates a new zero-copy `OH_NativeImage` consumer slot on the dedicated serial thread.
    pub(crate) fn create_consumer_slot(
        texture_name: String,
        default_size: Option<PixelSize>,
        poster: Poster,
    ) -> Result<ConsumerSurfaceHandle, String> {
        static NEXT_SLOT_ID: AtomicU64 = AtomicU64::new(1);
        let tx = consumer_sender()?;
        let slot_id = NEXT_SLOT_ID.fetch_add(1, Ordering::Relaxed);
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        tx.send(ConsumerCmd::CreateSlot {
            slot_id,
            texture_name,
            default_size,
            poster,
            reply: reply_tx,
        })
        .map_err(|_| "impasto-ohos-consumer thread terminated".to_owned())?;
        reply_rx
            .recv()
            .map_err(|_| "impasto-ohos-consumer dropped CreateSlot reply".to_owned())?
    }

    fn run_consumer_loop(
        api: &'static NativeImageApi,
        tx: mpsc::Sender<ConsumerCmd>,
        rx: mpsc::Receiver<ConsumerCmd>,
    ) {
        let mut slots: HashMap<u64, ConsumerSlot> = HashMap::new();
        while let Ok(cmd) = rx.recv() {
            match cmd {
                ConsumerCmd::CreateSlot {
                    slot_id,
                    texture_name,
                    default_size,
                    poster,
                    reply,
                } => {
                    let result = handle_create_slot(
                        api,
                        &tx,
                        &mut slots,
                        slot_id,
                        texture_name,
                        default_size,
                        poster,
                    );
                    let _ = reply.send(result);
                }
                ConsumerCmd::UpdateProducerFormat {
                    slot_id,
                    active_size,
                    transform_override,
                    pixel_aspect_ratio,
                } => {
                    if let Some(slot) = slots.get_mut(&slot_id) {
                        if active_size.is_some() {
                            slot.active_size = active_size;
                        }
                        if transform_override.is_some() {
                            slot.transform_override = transform_override;
                        }
                        if pixel_aspect_ratio.is_finite() && pixel_aspect_ratio > 0.0 {
                            slot.pixel_aspect_ratio = pixel_aspect_ratio;
                        }
                    }
                }
                ConsumerCmd::FrameAvailable { slot_id } => {
                    if let Some(slot) = slots.get_mut(&slot_id) {
                        handle_frame_available(api, &tx, slot_id, slot);
                    }
                }
                ConsumerCmd::ReturnBuffer {
                    slot_id,
                    win_buf_addr,
                    release_fence,
                } => {
                    let should_remove = if let Some(slot) = slots.get_mut(&slot_id) {
                        let fence_fd = release_fence.map_or(-1, IntoRawFd::into_raw_fd);
                        let win_buf = win_buf_addr as *mut c_void;
                        // SAFETY: runs exclusively on the serial consumer thread; `slot.image`
                        // remains live until `in_flight_buffers` drains to zero.
                        unsafe {
                            let _ = (api.release_buffer)(slot.image, win_buf, fence_fd);
                            let _ = (api.win_obj_unref)(win_buf);
                        }
                        slot.in_flight_buffers.remove(&win_buf_addr);
                        slot.destroying && slot.in_flight_buffers.is_empty()
                    } else {
                        false
                    };
                    if should_remove && let Some(mut slot) = slots.remove(&slot_id) {
                        // SAFETY: listener was already unset on `DestroySlot` and no buffers remain.
                        unsafe {
                            (api.destroy)(&mut slot.image);
                        }
                    }
                }
                ConsumerCmd::DestroySlot { slot_id } => {
                    let destroy_now = if let Some(slot) = slots.get_mut(&slot_id) {
                        if !slot.destroying {
                            slot.destroying = true;
                            // SAFETY: unsetting listener first guarantees no future `onFrameAvailable`
                            // callback can dereference `slot.notify_raw`.
                            unsafe {
                                let _ = (api.unset_listener)(slot.image);
                                if !slot.notify_raw.is_null() {
                                    drop(Arc::from_raw(slot.notify_raw));
                                    slot.notify_raw = std::ptr::null();
                                }
                            }
                            slot.poster
                                .post(crate::PlatformCommand::ExternalGpuTexture {
                                    source: format!("external:{}", slot.texture_name),
                                    frame: None,
                                });
                        }
                        slot.in_flight_buffers.is_empty()
                    } else {
                        false
                    };
                    if destroy_now && let Some(mut slot) = slots.remove(&slot_id) {
                        // SAFETY: listener unset and zero in-flight buffers remain.
                        unsafe {
                            (api.destroy)(&mut slot.image);
                        }
                    }
                }
            }
        }
    }

    fn handle_create_slot(
        api: &'static NativeImageApi,
        tx: &mpsc::Sender<ConsumerCmd>,
        slots: &mut HashMap<u64, ConsumerSlot>,
        slot_id: u64,
        texture_name: String,
        default_size: Option<PixelSize>,
        poster: Poster,
    ) -> Result<ConsumerSurfaceHandle, String> {
        // SAFETY: creating `OH_NativeImage` on the single serial consumer thread.
        let mut image = unsafe {
            if let Some(create) = api.consumer_create {
                create()
            } else {
                (api.legacy_create)(0, 0)
            }
        };
        if image.is_null() {
            return Err("OH_ConsumerSurface_Create returned null".to_owned());
        }
        if let Some(set_usage) = api.set_default_usage {
            // SAFETY: `image` is live on the consumer thread.
            unsafe {
                let _ = set_usage(
                    image,
                    NATIVEBUFFER_USAGE_HW_TEXTURE | NATIVEBUFFER_USAGE_MEM_DMA,
                );
            }
        }
        if let (Some(set_size), Some(sz)) = (api.set_default_size, default_size) {
            if let (Ok(w), Ok(h)) = (i32::try_from(sz.width), i32::try_from(sz.height)) {
                // SAFETY: `image` is live on the consumer thread.
                unsafe {
                    let _ = set_size(image, w, h);
                }
            }
        }

        let mut surface_id: u64 = 0;
        // SAFETY: `image` is live on the consumer thread.
        let sid_status = unsafe { (api.get_surface_id)(image, &mut surface_id) };
        if sid_status != 0 {
            unsafe { (api.destroy)(&mut image) };
            return Err(format!("OH_NativeImage_GetSurfaceId failed: {sid_status}"));
        }
        let surface_id_cstr: Arc<CStr> = Arc::from(
            CString::new(surface_id.to_string())
                .map_err(|_| "invalid numeric surface id".to_owned())?
                .into_boxed_c_str(),
        );

        // SAFETY: `AcquireNativeWindow` returns an `OHNativeWindow*` retained via `OhosNativeWindow`.
        let raw_window = unsafe { (api.acquire_native_window)(image) };
        let Some(retained_window) = (unsafe { OhosNativeWindow::retain(raw_window) }) else {
            unsafe { (api.destroy)(&mut image) };
            return Err("OH_NativeImage_AcquireNativeWindow returned null".to_owned());
        };
        let producer_window = Arc::new(retained_window);

        let notify = Arc::new(FrameSlotNotify {
            slot_id,
            notified: AtomicBool::new(false),
            tx: tx.clone(),
        });
        let notify_raw = Arc::into_raw(notify);
        let listener = OH_OnFrameAvailableListener {
            context: notify_raw as *mut c_void,
            on_frame_available: Some(on_frame_available_cb),
        };
        // SAFETY: `notify_raw` stays alive until `DestroySlot` unsets the listener.
        let listen_status = unsafe { (api.set_listener)(image, listener) };
        if listen_status != 0 {
            unsafe {
                drop(Arc::from_raw(notify_raw));
                (api.destroy)(&mut image);
            }
            return Err(format!(
                "OH_NativeImage_SetOnFrameAvailableListener failed: {listen_status}"
            ));
        }

        slots.insert(
            slot_id,
            ConsumerSlot {
                image,
                producer_window: Arc::clone(&producer_window),
                texture_name,
                poster,
                active_size: default_size,
                transform_override: None,
                pixel_aspect_ratio: 1.0,
                notify_raw,
                in_flight_buffers: HashSet::new(),
                destroying: false,
            },
        );
        Ok(ConsumerSurfaceHandle {
            slot_id,
            surface_id,
            surface_id_cstr,
            producer_window,
            tx: tx.clone(),
        })
    }

    fn handle_frame_available(
        api: &'static NativeImageApi,
        tx: &mpsc::Sender<ConsumerCmd>,
        slot_id: u64,
        slot: &mut ConsumerSlot,
    ) {
        if slot.destroying {
            return;
        }
        if !slot.notify_raw.is_null() {
            // SAFETY: `slot.notify_raw` is valid while `!slot.destroying`.
            unsafe {
                (*slot.notify_raw).notified.store(false, Ordering::Release);
            }
        }

        // Drain all queued frames to present the freshest frame and immediately release superseded ones.
        let mut latest: Option<(*mut c_void, Option<OwnedFd>)> = None;
        loop {
            let mut win_buf: *mut c_void = std::ptr::null_mut();
            let mut fence_fd: i32 = -1;
            // SAFETY: runs exclusively on the serial consumer thread while `slot.image` is live.
            let status = unsafe { (api.acquire_buffer)(slot.image, &mut win_buf, &mut fence_fd) };
            if status != 0 || win_buf.is_null() {
                if fence_fd >= 0 {
                    // SAFETY: close any orphaned fd on failed acquire.
                    unsafe { drop(OwnedFd::from_raw_fd(fence_fd)) };
                }
                break;
            }
            // SAFETY: `fence_fd >= 0` is a newly acquired sync fd owned by us.
            let fence = (fence_fd >= 0).then(|| unsafe { OwnedFd::from_raw_fd(fence_fd) });
            if let Some((old_buf, old_fence)) = latest.replace((win_buf, fence)) {
                let old_fd = old_fence.map_or(-1, IntoRawFd::into_raw_fd);
                // SAFETY: `old_buf` was superseded before publication; release immediately on this thread.
                unsafe {
                    let _ = (api.release_buffer)(slot.image, old_buf, old_fd);
                }
            }
        }

        let Some((win_buf, acquire_fence)) = latest else {
            return;
        };

        // Retain `win_buf` and extract refcounted `OH_NativeBuffer*`.
        // SAFETY: `win_buf` was acquired above and stays live until `ReturnBuffer`.
        unsafe {
            let _ = (api.win_obj_ref)(win_buf);
        }
        let mut raw_native_buf: *mut c_void = std::ptr::null_mut();
        // SAFETY: `win_buf` is valid; `OH_NativeBuffer_FromNativeWindowBuffer` returns a borrowed handle.
        let conv_status = unsafe { (api.from_window_buffer)(win_buf, &mut raw_native_buf) };
        let Some(native_buf_nn) = (conv_status == 0)
            .then(|| NonNull::new(raw_native_buf))
            .flatten()
        else {
            let fd = acquire_fence.map_or(-1, IntoRawFd::into_raw_fd);
            unsafe {
                let _ = (api.release_buffer)(slot.image, win_buf, fd);
                let _ = (api.win_obj_unref)(win_buf);
            }
            return;
        };
        // SAFETY: take an explicit strong reference on `OH_NativeBuffer*`.
        if unsafe { (api.buf_ref)(native_buf_nn.as_ptr()) } != 0 {
            let fd = acquire_fence.map_or(-1, IntoRawFd::into_raw_fd);
            unsafe {
                let _ = (api.release_buffer)(slot.image, win_buf, fd);
                let _ = (api.win_obj_unref)(win_buf);
            }
            return;
        }

        let mut cfg = OH_NativeBuffer_Config {
            width: 0,
            height: 0,
            format: 0,
            usage: 0,
            stride: 0,
        };
        // SAFETY: `native_buf_nn` is retained above.
        unsafe { (api.buf_get_config)(native_buf_nn.as_ptr(), &mut cfg) };
        let phys_w = u32::try_from(cfg.width).unwrap_or(0);
        let phys_h = u32::try_from(cfg.height).unwrap_or(0);
        let active = match slot.active_size {
            Some(a) if a.width > 0 && a.height > 0 => PixelSize {
                width: if phys_w > 0 {
                    a.width.min(phys_w)
                } else {
                    a.width
                },
                height: if phys_h > 0 {
                    a.height.min(phys_h)
                } else {
                    a.height
                },
            },
            _ => PixelSize {
                width: phys_w,
                height: phys_h,
            },
        };
        if active.width == 0 || active.height == 0 {
            let fd = acquire_fence.map_or(-1, IntoRawFd::into_raw_fd);
            unsafe {
                let _ = (api.buf_unref)(native_buf_nn.as_ptr());
                let _ = (api.release_buffer)(slot.image, win_buf, fd);
                let _ = (api.win_obj_unref)(win_buf);
            }
            return;
        }

        let transform = slot.transform_override.unwrap_or_else(|| {
            let mut raw_tf: i32 = 0;
            if let Some(handle_opt) = api.win_handle_opt {
                // SAFETY: `GET_TRANSFORM` writes an `int32_t` (`OH_NativeBuffer_TransformType`).
                let ok = unsafe {
                    handle_opt(
                        slot.producer_window.as_ptr(),
                        NATIVE_WINDOW_GET_TRANSFORM,
                        &mut raw_tf as *mut i32,
                    )
                };
                if ok == 0 {
                    return map_native_buffer_transform(raw_tf);
                }
            }
            SurfaceTransform::IDENTITY
        });
        let geometry = FrameGeometry {
            transform,
            pixel_aspect_ratio: slot.pixel_aspect_ratio,
        };

        struct ConsumerBufferLease {
            api: &'static NativeImageApi,
            native_buf: NonNull<c_void>,
            win_buf_addr: usize,
            slot_id: u64,
            return_tx: mpsc::Sender<ConsumerCmd>,
        }
        // SAFETY: `OH_NativeBuffer*` is refcounted; `win_buf_addr` is only returned to `impasto-ohos-consumer`.
        unsafe impl Send for ConsumerBufferLease {}
        // SAFETY: See `Send` impl above.
        unsafe impl Sync for ConsumerBufferLease {}
        impl Drop for ConsumerBufferLease {
            fn drop(&mut self) {
                // SAFETY: `native_buf` was explicitly referenced for this lease.
                unsafe {
                    let _ = (self.api.buf_unref)(self.native_buf.as_ptr());
                }
                let _ = self.return_tx.send(ConsumerCmd::ReturnBuffer {
                    slot_id: self.slot_id,
                    win_buf_addr: self.win_buf_addr,
                    release_fence: None,
                });
            }
        }

        let win_buf_addr = win_buf as usize;
        slot.in_flight_buffers.insert(win_buf_addr);
        let lease = Arc::new(ConsumerBufferLease {
            api,
            native_buf: native_buf_nn,
            win_buf_addr,
            slot_id,
            return_tx: tx.clone(),
        });
        let fence_slot = std::sync::Mutex::new(acquire_fence);

        slot.poster
            .post(crate::PlatformCommand::ExternalGpuTexture {
                source: format!("external:{}", slot.texture_name),
                frame: Some(Box::new(move |raster| {
                    let raw_buf = lease.native_buf;
                    let hold = Arc::clone(&lease);
                    let fence = fence_slot
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .take();
                    // SAFETY: `hold` retains `OH_NativeBuffer*` and `OHNativeWindowBuffer*` until
                    // the GPU import release callback drops `hold`.
                    match unsafe {
                        raster.import_hardware_buffer(
                            HardwareBufferHandle::OhosNativeBuffer(raw_buf),
                            fence,
                            active,
                            Box::new(move || drop(hold)),
                        )
                    } {
                        Ok(Some(img)) => Some(img.with_geometry(geometry)),
                        Ok(None) | Err(_) => None,
                    }
                })),
            });
    }
}

#[cfg(target_env = "ohos")]
pub(crate) use runtime::{ConsumerSurfaceHandle, create_consumer_slot};

#[cfg(test)]
mod tests {
    use crate::plugin::{Rotation, SurfaceTransform};

    use super::{map_camera_preview_transform, map_native_buffer_transform};

    #[test]
    fn maps_all_ohos_native_buffer_transform_variants() {
        assert_eq!(map_native_buffer_transform(0), SurfaceTransform::IDENTITY);
        assert_eq!(
            map_native_buffer_transform(1),
            SurfaceTransform {
                rotation: Rotation::Deg90,
                flip_x: false,
                flip_y: false,
            }
        );
        assert_eq!(
            map_native_buffer_transform(2),
            SurfaceTransform {
                rotation: Rotation::Deg180,
                flip_x: false,
                flip_y: false,
            }
        );
        assert_eq!(
            map_native_buffer_transform(3),
            SurfaceTransform {
                rotation: Rotation::Deg270,
                flip_x: false,
                flip_y: false,
            }
        );
        assert_eq!(
            map_native_buffer_transform(4),
            SurfaceTransform {
                rotation: Rotation::Deg0,
                flip_x: true,
                flip_y: false,
            }
        );
        // Flip V == rotate 180 + flip H in canonical form.
        assert_eq!(
            map_native_buffer_transform(5),
            SurfaceTransform {
                rotation: Rotation::Deg180,
                flip_x: true,
                flip_y: false,
            }
        );
        assert_eq!(map_native_buffer_transform(99), SurfaceTransform::IDENTITY);
    }

    #[test]
    fn maps_camera_preview_rotation_and_front_mirror() {
        assert_eq!(
            map_camera_preview_transform(90, false),
            SurfaceTransform {
                rotation: Rotation::Deg90,
                flip_x: false,
                flip_y: false,
            }
        );
        assert_eq!(
            map_camera_preview_transform(270, true),
            SurfaceTransform {
                rotation: Rotation::Deg270,
                flip_x: true,
                flip_y: false,
            }
        );
    }
}
