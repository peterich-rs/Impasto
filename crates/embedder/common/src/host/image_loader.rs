use impasto::image::{ImageOutput, ImageRequest as ProviderRequest};
use std::sync::Weak;
use tracing::Instrument as _;

use super::{
    Arc, BootError, Command, ImageDecoder, ImageError, ImageLoader, ImageReady, ImageRequest,
    Inbox, Mutex, TelemetryHub, images, lock,
};

struct Loader {
    registry: impasto::image::ImageRegistry,
    decoder: Arc<dyn ImageDecoder>,
    upload: Arc<Mutex<Option<raster::TextureFactory>>>,
    telemetry: Option<Arc<TelemetryHub>>,
    slots: Arc<tokio::sync::Semaphore>,
}

pub(super) fn new(
    registry: impasto::image::ImageRegistry,
    decoder: Arc<dyn ImageDecoder>,
    inbox: Weak<Inbox>,
    upload: Arc<Mutex<Option<raster::TextureFactory>>>,
    telemetry: Option<Arc<TelemetryHub>>,
) -> Result<ImageLoader, BootError> {
    let rt = crate::rt::rt().map_err(BootError::Platform)?;
    let loader = Arc::new(Loader {
        registry,
        decoder,
        upload,
        telemetry,
        slots: Arc::clone(&rt.decode_slots),
    });
    Ok(Arc::new(move |request| {
        let inbox = Weak::clone(&inbox);
        let loader = Arc::clone(&loader);
        rt.handle().spawn(async move {
            let request_id = request.generation;
            tracing::event!(name: "image_requested", target: "impasto::io", tracing::Level::DEBUG, trace_event = true, request_id);
            let ready = loader.load(request).instrument(tracing::debug_span!(target: "impasto::io", "image_job", request_id)).await;
            if let Some(ready) = ready && let Some(inbox) = inbox.upgrade() {
                tracing::event!(name: "image_ready", target: "impasto::io", tracing::Level::DEBUG, trace_event = true, request_id);
                inbox.post(Command::ImageReady(ready));
            }
        });
        true
    }))
}

impl Loader {
    async fn load(self: Arc<Self>, request: ImageRequest) -> Option<ImageReady> {
        let cancel = request.cancel.clone();
        tokio::select! {
            biased;
            () = cancel.cancelled() => None,
            ready = self.load_active(request) => ready,
        }
    }

    async fn load_active(self: Arc<Self>, request: ImageRequest) -> Option<ImageReady> {
        let source = Arc::clone(&request.source);
        let generation = request.generation;
        let result = self.decode(request).await;
        Some(match result {
            Ok(ready) => ready?,
            Err(ImageError::Missing) => ImageReady::Missing { source, generation },
            Err(ImageError::Failed(message)) => ImageReady::Failed {
                source,
                generation,
                message,
            },
        })
    }

    async fn decode(
        self: Arc<Self>,
        request: ImageRequest,
    ) -> Result<Option<ImageReady>, ImageError> {
        let input = if let Some(provider) = self.registry.provider(&request.source) {
            let output = provider
                .load(ProviderRequest {
                    uri: Arc::clone(&request.source),
                    target_pixels: request.target.map(images::DecodeTarget::pixels),
                    dpr: request.dpr,
                    cancel: request.cancel.clone(),
                })
                .await
                .map_err(ImageError::Failed)?;
            match output {
                ImageOutput::External { key, keep_alive } => {
                    if key.strip_prefix("external:").is_none_or(str::is_empty) {
                        return Err(ImageError::Failed(
                            "provider returned an invalid external texture key".into(),
                        ));
                    }
                    return Ok(Some(ImageReady::Aliased {
                        source: request.source,
                        generation: request.generation,
                        target: key,
                        keep_alive,
                    }));
                }
                ImageOutput::Encoded { bytes, geometry } => DecodeInput::Encoded(bytes, geometry),
                ImageOutput::Rgba {
                    width,
                    height,
                    pixels,
                    geometry,
                } => DecodeInput::Rgba([width, height], pixels, geometry),
            }
        } else if request.source.starts_with("https://") {
            let bytes = images::remote::fetch(&request.source, self.telemetry.as_ref())
                .instrument(tracing::debug_span!(target:"impasto::io", "image_fetch", request_id = request.generation))
                .await
                .map_err(ImageError::Failed)?;
            DecodeInput::Encoded(bytes.into(), Default::default())
        } else if request.source.starts_with("http://") {
            return Err(ImageError::Failed("image URL must be https".into()));
        } else {
            DecodeInput::Asset
        };
        let permit = Arc::clone(&self.slots)
            .acquire_owned()
            .await
            .map_err(|err| ImageError::Failed(err.to_string()))?;
        let factory = lock(&self.upload).clone();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            self.finish_decode(request, input, factory)
        })
        .await
        .map_err(|err| ImageError::Failed(err.to_string()))?
    }
    fn finish_decode(
        &self,
        request: ImageRequest,
        input: DecodeInput,
        factory: Option<raster::TextureFactory>,
    ) -> Result<Option<ImageReady>, ImageError> {
        if request.cancel.is_cancelled() {
            return Ok(None);
        }
        let span = tracing::debug_span!(target: "impasto::io", "image_decode", request_id = request.generation).entered();
        let mut handle = match input {
            DecodeInput::Encoded(bytes, geometry) => {
                if bytes.len() > images::IMAGE_BODY_LIMIT {
                    return Err(ImageError::Failed("image body exceeds limit".into()));
                }
                let mut handle =
                    self.decoder
                        .decode_bytes_sized(&request.source, &bytes, request.target)?;
                handle.geometry = geometry;
                handle
            }
            DecodeInput::Rgba(size, pixels, geometry) => {
                let [width, height] = size;
                if size.contains(&0)
                    || !images::pixel_count_ok(size)
                    || pixels.len() as u64 != u64::from(width) * u64::from(height) * 4
                {
                    return Err(ImageError::Failed("invalid RGBA geometry".into()));
                }
                images::ImageHandle {
                    source: Arc::clone(&request.source),
                    generation: request.generation,
                    size,
                    pixels: pixels.into(),
                    geometry,
                    gpu: None,
                }
            }
            DecodeInput::Asset => {
                self.decoder
                    .decode_sized(&request.source, request.scale_bucket, request.target)?
            }
        };
        drop(span);
        if request.cancel.is_cancelled() {
            return Ok(None);
        }
        if !handle.geometry.is_valid()
            || handle.size.contains(&0)
            || !images::pixel_count_ok(handle.size)
        {
            return Err(ImageError::Failed("invalid image geometry".into()));
        }
        handle.source = request.source;
        handle.generation = request.generation;
        if let Some(factory) = factory {
            let current = lock(&self.upload)
                .as_ref()
                .map(raster::TextureFactory::device_generation);
            if current == Some(factory.device_generation()) && !request.cancel.is_cancelled() {
                let _span = tracing::debug_span!(target: "impasto::io", "image_upload", request_id = handle.generation).entered();
                images::attach_upload(&mut handle, Some(&factory));
            }
        }
        Ok(Some(ImageReady::Decoded(handle)))
    }
}

enum DecodeInput {
    Asset,
    Encoded(Arc<[u8]>, impasto::FrameGeometry),
    Rgba([u32; 2], Vec<u8>, impasto::FrameGeometry),
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Condvar;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    #[derive(Default)]
    struct SlowDecoder {
        started: AtomicUsize,
        release: (Mutex<bool>, Condvar),
    }

    impl ImageDecoder for SlowDecoder {
        fn decode(&self, _: &str) -> Result<images::ImageHandle, ImageError> {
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
    async fn https_provider_gets_physical_target_and_density_before_network_fetch() {
        struct Provider;
        impl impasto::image::ImageProvider for Provider {
            fn load(
                &self,
                request: ProviderRequest,
            ) -> std::pin::Pin<Box<dyn Future<Output = Result<ImageOutput, String>> + Send>>
            {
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

        let registry = impasto::image::ImageRegistry::default();
        let _registration = registry.register_scheme("https", Arc::new(Provider));
        let loader = Arc::new(Loader {
            registry,
            decoder: Arc::new(SlowDecoder::default()),
            upload: Default::default(),
            telemetry: None,
            slots: Arc::new(tokio::sync::Semaphore::new(0)),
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
                slots: Arc::new(tokio::sync::Semaphore::new(2)),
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
}
