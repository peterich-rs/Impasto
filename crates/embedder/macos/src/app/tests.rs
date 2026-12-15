use super::{nonempty_url, skip_launch_duplicate};

#[test]
fn empty_text_is_not_a_url() {
    assert_eq!(nonempty_url(""), None);
    assert_eq!(nonempty_url("  "), None);
    assert_eq!(
        nonempty_url("https://app.example/item"),
        Some("https://app.example/item".into())
    );
    assert_eq!(nonempty_url(" myapp://open "), Some("myapp://open".into()));
}

#[test]
fn launch_duplicate_is_skipped_only_before_did_finish_launching() {
    let initial = Some("https://app.example/item");
    assert!(skip_launch_duplicate(
        false,
        initial,
        "https://app.example/item"
    ));
    assert!(!skip_launch_duplicate(
        false,
        initial,
        "https://app.example/other"
    ));
    assert!(!skip_launch_duplicate(
        true,
        initial,
        "https://app.example/item"
    ));
    assert!(!skip_launch_duplicate(
        false,
        None,
        "https://app.example/item"
    ));
}

#[test]
fn cold_start_close_with_exit_callback_records_no_error_on_cancellation() {
    use std::sync::{Arc, atomic::Ordering, mpsc};
    use std::time::Duration;

    use embedder::BootError;

    use super::AppExit;

    let exit = Arc::new(AppExit::new());
    let (entered, preparing) = mpsc::channel();
    let (proceed, released) = mpsc::channel();
    let (done_tx, done_rx) = mpsc::channel();
    let timeout = Duration::from_secs(5);
    let exit_cb = Arc::clone(&exit);
    let host_runtime = embedder::HostRuntime::new().expect("host runtime");
    let link = embedder::start_async_with_exit(
        host_runtime,
        move || {
            let _ = entered.send(());
            let _ = released.recv_timeout(timeout);
            Err(BootError::Platform("delayed cold-start".into()))
        },
        |_| {},
        move |result| {
            let is_cancelled = matches!(result, Err(BootError::Cancelled));
            if let Err(error) = result {
                exit_cb.record_error(error);
            }
            exit_cb.host_exited.store(true, Ordering::Release);
            let _ = done_tx.send(is_cancelled);
        },
    )
    .expect("start_async_with_exit");

    preparing.recv_timeout(timeout).expect("prepare started");
    link.request_shutdown();
    proceed.send(()).expect("release prepare");

    let is_cancelled = done_rx.recv_timeout(timeout).expect("on_exit fired");
    assert!(is_cancelled);
    assert!(exit.host_exited.load(Ordering::Acquire));
    assert!(
        exit.error
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .is_none()
    );
}

#[test]
fn cold_start_close_during_migrating_session_open_records_no_error() {
    use std::cell::Cell;
    use std::sync::{Arc, OnceLock, Weak, atomic::Ordering, mpsc};
    use std::time::Duration;

    use embedder::{
        AppPaths, Boot, BootError, FrameToken, ImageDecoder, ImageError, ImageHandle,
        Launch as EmbedderLaunch, PlatformTaskRunner, PluginServices, Services, SessionError,
        Vsync,
    };
    use engine::session::{FrameTime, ImeUpdate};

    thread_local! {
        static MOCK_PLATFORM_THREAD: Cell<bool> = const { Cell::new(false) };
    }
    struct ThreadFlagReset;
    impl Drop for ThreadFlagReset {
        fn drop(&mut self) {
            MOCK_PLATFORM_THREAD.set(false);
        }
    }
    fn is_mock_platform_thread() -> bool {
        MOCK_PLATFORM_THREAD.get()
    }

    struct TestServices(&'static [u8]);
    impl Services for TestServices {
        fn font(&self, family: &str) -> Option<&[u8]> {
            (family == "Sans").then_some(self.0)
        }
        fn apply_ime(&self, _: &ImeUpdate) {}
    }

    struct TestVsync;
    impl Vsync for TestVsync {
        fn bind(&self, _: Arc<dyn Fn(FrameToken, FrameTime) + Send + Sync>) {}
        fn request_frame(&self, _: FrameToken) {}
        fn cancel_if_token(&self, _: FrameToken) {}
    }

    struct TestDecoder;
    impl ImageDecoder for TestDecoder {
        fn decode(&self, _: &str) -> Result<ImageHandle, ImageError> {
            Err(ImageError::Missing)
        }
    }

    use super::AppExit;

    MOCK_PLATFORM_THREAD.set(true);
    let _reset = ThreadFlagReset;

    let font = raster::DEFAULT_SANS_FONT;
    let exit = Arc::new(AppExit::new());
    let (entered, opening) = mpsc::channel();
    let (proceed, released) = mpsc::channel();
    let (done_tx, done_rx) = mpsc::channel();
    let timeout = Duration::from_secs(5);
    let exit_cb = Arc::clone(&exit);

    let factory: embedder::SessionFactory = Box::new(move |_, _| {
        let _ = entered.send(());
        let _ = released.recv_timeout(timeout);
        Err(SessionError::Runtime)
    });
    #[expect(
        unsafe_code,
        reason = "test migrating factory owns no non-Send state across threads"
    )]
    // SAFETY: `factory` captures only Send channel handles and moves exclusively into ui-boot.
    let launch = unsafe { EmbedderLaunch::migrating(factory) };
    let boot = Boot {
        font_family: "Sans".to_owned(),
        launch,
        services: Box::new(TestServices(font)),
        vsync: Arc::new(TestVsync),
        decoder: Arc::new(TestDecoder),
        modules: Vec::new(),
        plugins: None,
        plugin_services: PluginServices {
            paths: AppPaths::new(None, None, None),
            ..PluginServices::default()
        },
        platform_runner: Some(PlatformTaskRunner::new(
            Arc::new(|_| {}),
            |_, _| {},
            is_mock_platform_thread,
        )),
        launch_url: engine::session::shared(None),
        open_raster: Box::new(|_| Err(raster::Status::DeviceLost)),
        open_surface: Box::new(|_, _| Err(raster::Status::SurfaceLost)),
        dump_list: false,
        inspect: None,
        devtools: None,
        devtools_source_map: None,
        inspect_dir: None,
        log_dir: None,
        config: embedder::HostConfig::default(),
    };

    let host_runtime = embedder::HostRuntime::new().expect("host runtime");
    let shutdown_slot: Arc<OnceLock<Weak<embedder::Link>>> = Arc::default();
    let link = Arc::new(
        embedder::start_async_with_exit(
            host_runtime,
            move || Ok(boot),
            |_| {},
            move |result| {
                let is_cancelled = matches!(result, Err(BootError::Cancelled));
                if let Err(error) = result {
                    exit_cb.record_error(error);
                }
                exit_cb.host_exited.store(true, Ordering::Release);
                let _ = done_tx.send(is_cancelled);
            },
        )
        .expect("start_async_with_exit"),
    );
    let _ = shutdown_slot.set(Arc::downgrade(&link));

    opening.recv_timeout(timeout).expect("session open started");
    if let Some(link) = shutdown_slot.get().and_then(Weak::upgrade) {
        link.request_shutdown();
    }
    proceed.send(()).expect("release session open");

    let is_cancelled = done_rx.recv_timeout(timeout).expect("on_exit fired");
    assert!(is_cancelled);
    assert!(exit.host_exited.load(Ordering::Acquire));
    assert!(
        exit.error
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .is_none()
    );
}
