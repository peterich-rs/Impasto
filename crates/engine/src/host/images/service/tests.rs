use embedder::plugin::image::{ImageOutput, ImageRequest as ProviderRequest};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use super::jobs::{
    JobOutcome, JobState, Loader, MAX_CONCURRENT_PREFETCHES, SharedJob, wait_job_outcome,
};
use super::{ImageSink, lock, start};
use crate::host::images::{self, ImageDecoder, ImageError, ImageHandle, ImageReady};

struct NoopImageSink;

impl ImageSink for NoopImageSink {
    fn on_image_ready(&self, _: ImageReady) {}
    fn on_prefetch_ready(&self, _: Arc<str>, _: u8, _: ImageReady) {}
    fn on_disk_cache_cleared(&self, _: u64, _: crate::session::ImageCacheScope) {}
    fn on_animation_frame(
        &self,
        _: u8,
        _: ImageHandle,
        _: Arc<embedder::plugin::CancelToken>,
    ) -> bool {
        false
    }
}

#[derive(Default)]
struct SlowDecoder {
    started: AtomicUsize,
    release: (Mutex<bool>, Condvar),
}

impl ImageDecoder for SlowDecoder {
    fn decode(&self, _: &str) -> Result<ImageHandle, ImageError> {
        self.started.fetch_add(1, Ordering::SeqCst);
        let (open, signal) = &self.release;
        let (_guard, timeout) = signal
            .wait_timeout_while(lock(open), Duration::from_secs(10), |open| !*open)
            .unwrap();
        assert!(!timeout.timed_out(), "blocking worker starved");
        Err(ImageError::Missing)
    }
}

#[tokio::test]
async fn shared_outcome_wakes_all_waiting_decodes() {
    use std::future::Future as _;
    let job = SharedJob {
        cancel: embedder::plugin::CancelToken::new(),
        state: Mutex::new(JobState {
            visible: 2,
            prefetch: 0,
            prefetch_gen: 0,
            promoted: true,
            outcome: None,
        }),
        done: tokio::sync::Notify::new(),
        promote: tokio::sync::Notify::new(),
    };
    let mut first = std::pin::pin!(wait_job_outcome(&job));
    let mut second = std::pin::pin!(wait_job_outcome(&job));
    let mut context = std::task::Context::from_waker(std::task::Waker::noop());
    assert!(first.as_mut().poll(&mut context).is_pending());
    assert!(second.as_mut().poll(&mut context).is_pending());

    lock(&job.state).outcome = Some(JobOutcome::Missing);
    job.done.notify_waiters();
    let (first, second) = tokio::time::timeout(Duration::from_secs(1), async {
        tokio::join!(first, second)
    })
    .await
    .unwrap();
    assert!(matches!(first, JobOutcome::Missing));
    assert!(matches!(second, JobOutcome::Missing));
    assert!(matches!(wait_job_outcome(&job).await, JobOutcome::Missing));
}

#[tokio::test]
async fn https_provider_gets_physical_target_and_density_before_network_fetch() {
    struct Provider;
    impl embedder::plugin::image::ImageProvider for Provider {
        fn load(
            &self,
            request: ProviderRequest,
        ) -> std::pin::Pin<Box<dyn Future<Output = Result<ImageOutput, String>> + Send>> {
            Box::pin(async move {
                assert_eq!(&*request.uri, "https://fixture.invalid/avatar");
                assert_eq!(request.target_pixels, Some([128, 64]));
                assert_eq!(request.dpr, 1.75);
                Ok(ImageOutput::External {
                    key: Arc::from("external:avatar"),
                    keep_alive: None,
                })
            })
        }
    }

    let registry = embedder::plugin::image::ImageRegistry::default();
    let _registration = registry.register_scheme("https", Arc::new(Provider));
    let loader = Arc::new(Loader {
        registry,
        decoder: Arc::new(SlowDecoder::default()),
        upload: Default::default(),
        telemetry: None,
        cache: None,
        slots: Arc::new(tokio::sync::Semaphore::new(0)),
        prefetch_slots: Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_PREFETCHES)),
        jobs: Mutex::new(HashMap::new()),
        sink: Arc::new(NoopImageSink),
        handle: None,
        animations: Mutex::new(HashMap::new()),
        animated_sources: Mutex::new(HashMap::new()),
        paused_animations: Mutex::new(Vec::new()),
    });
    let source = "https://fixture.invalid/avatar";
    let mut cache = images::ImageCache::new();
    cache.set_layout_targets([(Arc::from(source), [50., 20.])].into(), 1.75);
    let request = cache.request_at_scale(source, 2, 1.75).unwrap();
    let resolved = loader.load(request).await;
    assert!(
        matches!(resolved, Some(ImageReady::Aliased { target, .. }) if &*target == "external:avatar")
    );
}

#[test]
fn queued_decodes_leave_blocking_capacity_and_cancel_promptly() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .max_blocking_threads(3)
        .enable_time()
        .build()
        .unwrap();
    rt.block_on(async {
        let decoder = Arc::new(SlowDecoder::default());
        let loader = Arc::new(Loader {
            registry: Default::default(),
            decoder: Arc::clone(&decoder) as _,
            upload: Default::default(),
            telemetry: None,
            cache: None,
            slots: Arc::new(tokio::sync::Semaphore::new(2)),
            prefetch_slots: Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_PREFETCHES)),
            jobs: Mutex::new(HashMap::new()),
            sink: Arc::new(NoopImageSink),
            handle: None,
            animations: Mutex::new(HashMap::new()),
            animated_sources: Mutex::new(HashMap::new()),
            paused_animations: Mutex::new(Vec::new()),
        });
        let mut cache = images::ImageCache::new();
        let mut tasks = Vec::new();
        for i in 0..32 {
            let request = cache.request(&format!("asset:{i}"), 1).unwrap();
            tasks.push(tokio::spawn(Arc::clone(&loader).load(request)));
        }
        tokio::time::timeout(Duration::from_secs(5), async {
            while decoder.started.load(Ordering::SeqCst) < 2 {
                tokio::task::yield_now().await;
            }
            // Same blocking lane used by SQLite and other blocking plugins.
            tokio::task::spawn_blocking(|| ()).await.unwrap();
            cache.trim();
            for task in tasks {
                assert!(task.await.unwrap().is_none());
            }
        })
        .await
        .unwrap();
        assert_eq!(decoder.started.load(Ordering::SeqCst), 2);
        *lock(&decoder.release.0) = true;
        decoder.release.1.notify_all();
    });
}

struct BlockingAssetDecoder {
    decodes: AtomicUsize,
    started: AtomicUsize,
    release: (Mutex<bool>, Condvar),
}

impl Default for BlockingAssetDecoder {
    fn default() -> Self {
        Self {
            decodes: AtomicUsize::new(0),
            started: AtomicUsize::new(0),
            release: (Mutex::new(false), Condvar::new()),
        }
    }
}

impl ImageDecoder for BlockingAssetDecoder {
    fn decode(&self, source: &str) -> Result<ImageHandle, ImageError> {
        self.decodes.fetch_add(1, Ordering::SeqCst);
        self.started.fetch_add(1, Ordering::SeqCst);
        let (open, signal) = &self.release;
        let (_guard, timeout) = signal
            .wait_timeout_while(lock(open), Duration::from_secs(10), |open| !*open)
            .unwrap();
        assert!(!timeout.timed_out(), "blocking worker starved");
        Ok(ImageHandle {
            source: Arc::from(source),
            generation: 0,
            size: [2, 2],
            original_size: [2, 2],
            animated: false,
            pixels: vec![255; 16].into(),
            geometry: Default::default(),
            gpu: None,
            hardware: None,
        })
    }
}

#[tokio::test]
async fn prefetch_shares_job_with_visible_load_and_cancel_prefetch_keeps_visible_alive() {
    let decoder = Arc::new(BlockingAssetDecoder::default());
    let loader = Arc::new(Loader {
        registry: Default::default(),
        decoder: Arc::clone(&decoder) as _,
        upload: Default::default(),
        telemetry: None,
        cache: None,
        slots: Arc::new(tokio::sync::Semaphore::new(2)),
        prefetch_slots: Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_PREFETCHES)),
        jobs: Mutex::new(HashMap::new()),
        sink: Arc::new(NoopImageSink),
        handle: None,
        animations: Mutex::new(HashMap::new()),
        animated_sources: Mutex::new(HashMap::new()),
        paused_animations: Mutex::new(Vec::new()),
    });
    let source = "asset:hero";
    let prefetch_task = tokio::spawn(Arc::clone(&loader).prefetch(Arc::from(source), 2, 2.0));
    while decoder.started.load(Ordering::SeqCst) == 0 {
        tokio::task::yield_now().await;
    }
    let mut cache = images::ImageCache::new();
    let visible_req = cache.request_at_scale(source, 2, 2.0).unwrap();
    let visible_task = tokio::spawn(Arc::clone(&loader).load(visible_req));
    tokio::task::yield_now().await;

    loader.cancel_prefetch(source);
    *lock(&decoder.release.0) = true;
    decoder.release.1.notify_all();

    let visible_res = visible_task.await.unwrap();
    let prefetch_res = prefetch_task.await.unwrap();
    assert_eq!(decoder.decodes.load(Ordering::SeqCst), 1);
    assert!(matches!(visible_res, Some(ImageReady::Decoded(_))));
    assert!(prefetch_res.is_none());
}

#[tokio::test]
async fn standalone_prefetch_populates_image_cache_and_clear_memory_resets() {
    let decoder = Arc::new(BlockingAssetDecoder::default());
    *lock(&decoder.release.0) = true;
    let loader = Arc::new(Loader {
        registry: Default::default(),
        decoder: Arc::clone(&decoder) as _,
        upload: Default::default(),
        telemetry: None,
        cache: None,
        slots: Arc::new(tokio::sync::Semaphore::new(2)),
        prefetch_slots: Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_PREFETCHES)),
        jobs: Mutex::new(HashMap::new()),
        sink: Arc::new(NoopImageSink),
        handle: None,
        animations: Mutex::new(HashMap::new()),
        animated_sources: Mutex::new(HashMap::new()),
        paused_animations: Mutex::new(Vec::new()),
    });
    let source = "asset:prefetched";
    let Some(ImageReady::Decoded(handle)) = loader.prefetch(Arc::from(source), 2, 2.0).await else {
        panic!("expected decoded prefetch");
    };
    let mut cache = images::ImageCache::new();
    cache.apply_prefetched(2, handle);
    assert!(cache.request_at_scale(source, 2, 2.0).is_none());
    cache.clear_inactive_memory_sources();
    assert!(cache.request_at_scale(source, 2, 2.0).is_some());
}

#[tokio::test]
async fn animated_gif_emits_frames_and_stops_on_zero_subscribers() {
    struct GifBytesDecoder(Arc<[u8]>);
    impl ImageDecoder for GifBytesDecoder {
        fn decode(&self, _: &str) -> Result<ImageHandle, ImageError> {
            Err(ImageError::Missing)
        }
        fn load_asset_bytes(&self, source: &str, _: u8) -> Option<Result<Arc<[u8]>, ImageError>> {
            (source == "asset:spin.gif").then(|| Ok(Arc::clone(&self.0)))
        }
    }

    let mut gif_bytes = Vec::new();
    let palette = [255, 0, 0, 0, 255, 0];
    let mut enc = gif::Encoder::new(&mut gif_bytes, 2, 2, &palette).unwrap();
    enc.set_repeat(gif::Repeat::Infinite).unwrap();
    for color in [0u8, 1u8] {
        let mut frame = gif::Frame::from_palette_pixels(2, 2, vec![color; 4], Vec::new(), None);
        frame.delay = 2;
        enc.write_frame(&frame).unwrap();
    }
    drop(enc);

    #[derive(Default)]
    struct RecordingSink {
        ready: Mutex<Vec<ImageReady>>,
        frames: Mutex<Vec<Arc<str>>>,
    }

    impl ImageSink for RecordingSink {
        fn on_image_ready(&self, ready: ImageReady) {
            lock(&self.ready).push(ready);
        }
        fn on_prefetch_ready(&self, _: Arc<str>, _: u8, _: ImageReady) {}
        fn on_disk_cache_cleared(&self, _: u64, _: crate::session::ImageCacheScope) {}
        fn on_animation_frame(
            &self,
            _: u8,
            handle: ImageHandle,
            _: Arc<embedder::plugin::CancelToken>,
        ) -> bool {
            lock(&self.frames).push(handle.source);
            true
        }
    }

    let sink = Arc::new(RecordingSink::default());
    let decoder = Arc::new(GifBytesDecoder(Arc::from(gif_bytes)));
    let pool = crate::host::WorkerPool::new().unwrap();
    let (load_image, service) = start(
        &pool,
        Default::default(),
        decoder,
        Arc::clone(&sink) as Arc<dyn ImageSink>,
        Default::default(),
        None,
        None,
    )
    .unwrap();

    let mut cache = images::ImageCache::new();
    let source = "asset:spin.gif";
    let req = cache.request_at_scale(source, 1, 1.0).unwrap();
    assert!(load_image(req));

    let mut saw_ready = false;
    let mut saw_anim_frame = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline && !(saw_ready && saw_anim_frame) {
        if lock(&sink.ready)
            .drain(..)
            .any(|item| matches!(item, ImageReady::Decoded(_)))
        {
            saw_ready = true;
        }
        if lock(&sink.frames).drain(..).any(|src| &*src == source) {
            saw_anim_frame = true;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(saw_ready && saw_anim_frame);

    service.sync_active_animations(&[], 1.0);
    assert!(lock(&service.loader.animations).is_empty());
}

#[tokio::test]
async fn packaged_static_decode_bypasses_bytes_read_and_preserves_hardware_buffer() {
    use embedder::{HardwareAlphaType, HardwareImageBuffer, PackagedDecodeAttempt};
    use std::sync::atomic::AtomicUsize;

    #[derive(Debug)]
    struct MockHardwareBuffer {
        size: [u32; 2],
        rgba: Vec<u8>,
    }

    impl HardwareImageBuffer for MockHardwareBuffer {
        #[cfg(any(target_os = "android", target_env = "ohos"))]
        fn handle(&self) -> embedder::types::HardwareBufferHandle {
            unreachable!("unit test uses CPU fallback on host")
        }
        fn size(&self) -> embedder::types::PixelSize {
            embedder::types::PixelSize::new(self.size[0], self.size[1])
        }
        fn alpha_type(&self) -> HardwareAlphaType {
            HardwareAlphaType::Opaque
        }
        fn read_rgba_fallback(&self) -> Option<Vec<u8>> {
            Some(self.rgba.clone())
        }
    }

    struct PackagedFastPathDecoder {
        bytes_reads: AtomicUsize,
        packaged_calls: AtomicUsize,
    }

    impl ImageDecoder for PackagedFastPathDecoder {
        fn decode(&self, _: &str) -> Result<ImageHandle, ImageError> {
            Err(ImageError::Missing)
        }
        fn load_asset_bytes(&self, source: &str, _: u8) -> Option<Result<Arc<[u8]>, ImageError>> {
            self.bytes_reads.fetch_add(1, Ordering::SeqCst);
            if source == "asset:anim.gif" {
                let mut gif_bytes = Vec::new();
                let palette = [255, 0, 0, 0, 255, 0];
                let mut enc = gif::Encoder::new(&mut gif_bytes, 2, 2, &palette).unwrap();
                for color in [0u8, 1u8] {
                    let mut frame =
                        gif::Frame::from_palette_pixels(2, 2, vec![color; 4], Vec::new(), None);
                    frame.delay = 2;
                    enc.write_frame(&frame).unwrap();
                }
                drop(enc);
                return Some(Ok(Arc::from(gif_bytes)));
            }
            if source == "asset:override.png" {
                return Some(Ok(Arc::from(vec![1u8; 8])));
            }
            None
        }
        fn decode_bytes_sized(
            &self,
            source: &str,
            _: &[u8],
            _: Option<embedder::DecodeTarget>,
        ) -> Result<ImageHandle, ImageError> {
            Ok(ImageHandle {
                geometry: Default::default(),
                source: Arc::from(source),
                generation: 0,
                size: [1, 1],
                original_size: [1, 1],
                animated: false,
                pixels: Arc::from([10u8, 20, 30, 255]),
                gpu: None,
                hardware: None,
            })
        }
        fn try_decode_packaged_sized(
            &self,
            source: &str,
            _: u8,
            _: Option<embedder::DecodeTarget>,
            max_encoded_bytes: usize,
        ) -> Option<Result<PackagedDecodeAttempt, ImageError>> {
            self.packaged_calls.fetch_add(1, Ordering::SeqCst);
            match source {
                "asset:static_dma.png" => Some(Ok(PackagedDecodeAttempt::Decoded(ImageHandle {
                    geometry: Default::default(),
                    source: Arc::from(source),
                    generation: 0,
                    size: [2, 2],
                    original_size: [2, 2],
                    animated: false,
                    pixels: Arc::from([]),
                    gpu: None,
                    hardware: Some(Arc::new(MockHardwareBuffer {
                        size: [2, 2],
                        rgba: vec![255u8; 16],
                    })),
                }))),
                "asset:anim.gif" | "asset:override.png" => {
                    Some(Ok(PackagedDecodeAttempt::FallbackToBytes))
                }
                "asset:oversized.png" => Some(Err(ImageError::coded(
                    crate::session::ImageErrorCode::TooLarge,
                    format!("exceeds {max_encoded_bytes}"),
                ))),
                _ => None,
            }
        }
    }

    let decoder = Arc::new(PackagedFastPathDecoder {
        bytes_reads: AtomicUsize::new(0),
        packaged_calls: AtomicUsize::new(0),
    });
    let loader = Arc::new(Loader {
        registry: Default::default(),
        decoder: Arc::clone(&decoder) as _,
        upload: Default::default(),
        telemetry: None,
        cache: None,
        slots: Arc::new(tokio::sync::Semaphore::new(2)),
        prefetch_slots: Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_PREFETCHES)),
        jobs: Mutex::new(HashMap::new()),
        sink: Arc::new(NoopImageSink),
        handle: None,
        animations: Mutex::new(HashMap::new()),
        animated_sources: Mutex::new(HashMap::new()),
        paused_animations: Mutex::new(Vec::new()),
    });

    let mut cache = images::ImageCache::new();

    // 1. Static packaged image takes direct descriptor path: 0 load_asset_bytes reads, hardware preserved.
    let req_static = cache
        .request_at_scale("asset:static_dma.png", 1, 1.0)
        .unwrap();
    let ready_static = Arc::clone(&loader).load(req_static).await;
    assert_eq!(decoder.bytes_reads.load(Ordering::SeqCst), 0);
    match ready_static {
        Some(ImageReady::Decoded(handle)) => {
            assert!(handle.pixels.is_empty());
            assert!(handle.hardware.is_some());
            assert_eq!(handle.size, [2, 2]);
        }
        other => panic!("expected static hardware decode, got {other:?}"),
    }

    // 2. Oversized packaged image rejects immediately with TooLarge without reading bytes.
    let req_big = cache
        .request_at_scale("asset:oversized.png", 1, 1.0)
        .unwrap();
    let ready_big = Arc::clone(&loader).load(req_big).await;
    assert_eq!(decoder.bytes_reads.load(Ordering::SeqCst), 0);
    assert!(matches!(
        ready_big,
        Some(ImageReady::Failed {
            code: crate::session::ImageErrorCode::TooLarge,
            ..
        })
    ));

    // 3. Multi-frame animated asset falls back to bytes + AnimatedDecoder.
    let req_anim = cache.request_at_scale("asset:anim.gif", 1, 1.0).unwrap();
    let ready_anim = Arc::clone(&loader).load(req_anim).await;
    assert_eq!(decoder.bytes_reads.load(Ordering::SeqCst), 1);
    match ready_anim {
        Some(ImageReady::Decoded(handle)) => {
            assert!(handle.animated);
            assert_eq!(handle.size, [2, 2]);
        }
        other => panic!("expected animated fallback decode, got {other:?}"),
    }

    // 4. Dev override falls back to bytes cleanly.
    let req_dev = cache
        .request_at_scale("asset:override.png", 1, 1.0)
        .unwrap();
    let ready_dev = Arc::clone(&loader).load(req_dev).await;
    assert_eq!(decoder.bytes_reads.load(Ordering::SeqCst), 2);
    assert!(matches!(ready_dev, Some(ImageReady::Decoded(_))));
}
