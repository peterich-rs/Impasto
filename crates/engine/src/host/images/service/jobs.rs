use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::{AnimatedSpec, ImageSink, lock};
use crate::host::DiagnosticsStore;
use crate::host::images::animated::AnimatedStream;
use crate::host::images::disk_cache::DiskImageCache;
use crate::host::images::{ImageDecoder, ImageError, ImageHandle, ImageReady, ImageRequest};

pub(super) const MAX_CONCURRENT_PREFETCHES: usize = 2;

#[derive(Clone, Hash, PartialEq, Eq)]
pub(super) struct JobKey {
    pub(super) source: Arc<str>,
    pub(super) bucket: u8,
}

pub(super) type PendingAnimation = (
    Box<dyn AnimatedStream + Send>,
    Duration,
    embedder::plugin::FrameGeometry,
);

#[derive(Clone)]
pub(super) enum JobOutcome {
    Decoded {
        size: [u32; 2],
        original_size: [u32; 2],
        animated: bool,
        pixels: Arc<[u8]>,
        geometry: embedder::plugin::FrameGeometry,
        gpu: Option<crate::raster::GpuImage>,
        hardware: Option<Arc<dyn embedder::HardwareImageBuffer>>,
        animation: Arc<Mutex<Option<PendingAnimation>>>,
    },
    Aliased {
        target: Arc<str>,
        keep_alive: Option<Arc<dyn std::any::Any + Send + Sync>>,
    },
    Missing,
    CodedError(crate::session::ImageErrorCode, String),
    Cancelled,
}

pub(super) struct JobState {
    pub(super) visible: usize,
    pub(super) prefetch: usize,
    pub(super) prefetch_gen: u64,
    pub(super) promoted: bool,
    pub(super) outcome: Option<JobOutcome>,
}

pub(super) struct SharedJob {
    pub(super) cancel: embedder::plugin::CancelToken,
    pub(super) state: Mutex<JobState>,
    pub(super) done: tokio::sync::Notify,
    pub(super) promote: tokio::sync::Notify,
}

pub(super) struct Loader {
    pub(super) registry: embedder::plugin::image::ImageRegistry,
    pub(super) decoder: Arc<dyn ImageDecoder>,
    pub(super) upload: Arc<Mutex<Option<crate::raster::TextureFactory>>>,
    pub(super) telemetry: Option<Arc<DiagnosticsStore>>,
    pub(super) cache: Option<Arc<DiskImageCache>>,
    pub(super) slots: Arc<tokio::sync::Semaphore>,
    pub(super) prefetch_slots: Arc<tokio::sync::Semaphore>,
    pub(super) jobs: Mutex<HashMap<JobKey, Arc<SharedJob>>>,
    pub(super) sink: Arc<dyn ImageSink>,
    pub(super) handle: Option<tokio::runtime::Handle>,
    pub(super) animations: Mutex<HashMap<JobKey, Arc<embedder::plugin::CancelToken>>>,
    pub(super) animated_sources: Mutex<HashMap<JobKey, AnimatedSpec>>,
    pub(super) paused_animations: Mutex<Vec<Arc<str>>>,
}

impl Loader {
    pub(super) async fn load(self: Arc<Self>, request: ImageRequest) -> Option<ImageReady> {
        if request.cancel.is_cancelled() {
            return None;
        }
        let key = JobKey {
            source: Arc::clone(&request.source),
            bucket: request.scale_bucket,
        };
        let job = {
            let mut jobs = lock(&self.jobs);
            let existing = jobs.get(&key).and_then(|job| {
                let mut state = lock(&job.state);
                if state.outcome.is_none() {
                    state.visible += 1;
                    if !state.promoted {
                        state.promoted = true;
                        job.promote.notify_waiters();
                    }
                    Some(Arc::clone(job))
                } else {
                    None
                }
            });
            if let Some(job) = existing {
                job
            } else {
                let job = Arc::new(SharedJob {
                    cancel: embedder::plugin::CancelToken::new(),
                    state: Mutex::new(JobState {
                        visible: 1,
                        prefetch: 0,
                        prefetch_gen: 0,
                        promoted: true,
                        outcome: None,
                    }),
                    done: tokio::sync::Notify::new(),
                    promote: tokio::sync::Notify::new(),
                });
                jobs.insert(key.clone(), Arc::clone(&job));
                let shared_request = ImageRequest {
                    dpr: request.dpr,
                    cancel: job.cancel.clone(),
                    source: Arc::clone(&request.source),
                    generation: request.generation,
                    scale_bucket: request.scale_bucket,
                    target: request.target,
                };
                tokio::spawn(Arc::clone(&self).drive_shared_job(
                    key.clone(),
                    Arc::clone(&job),
                    shared_request,
                    false,
                ));
                job
            }
        };
        let outcome = tokio::select! {
            biased;
            () = request.cancel.cancelled() => {
                self.release_visible(&key, &job);
                return None;
            }
            outcome = wait_job_outcome(&job) => outcome,
        };
        self.outcome_to_ready(
            &request.source,
            request.scale_bucket,
            request.generation,
            &outcome,
            true,
        )
    }

    pub(super) async fn prefetch(
        self: Arc<Self>,
        source: Arc<str>,
        bucket: u8,
        dpr: f32,
    ) -> Option<ImageReady> {
        let key = JobKey {
            source: Arc::clone(&source),
            bucket,
        };
        let (job, my_gen) = {
            let mut jobs = lock(&self.jobs);
            let existing = jobs.get(&key).and_then(|job| {
                let mut state = lock(&job.state);
                if state.outcome.is_none() {
                    state.prefetch += 1;
                    state.prefetch_gen = state.prefetch_gen.wrapping_add(1);
                    Some((Arc::clone(job), state.prefetch_gen))
                } else {
                    None
                }
            });
            if let Some(found) = existing {
                found
            } else {
                let job = Arc::new(SharedJob {
                    cancel: embedder::plugin::CancelToken::new(),
                    state: Mutex::new(JobState {
                        visible: 0,
                        prefetch: 1,
                        prefetch_gen: 1,
                        promoted: false,
                        outcome: None,
                    }),
                    done: tokio::sync::Notify::new(),
                    promote: tokio::sync::Notify::new(),
                });
                jobs.insert(key.clone(), Arc::clone(&job));
                let shared_request = ImageRequest {
                    dpr,
                    cancel: job.cancel.clone(),
                    source: Arc::clone(&source),
                    generation: 0,
                    scale_bucket: bucket,
                    target: None,
                };
                tokio::spawn(Arc::clone(&self).drive_shared_job(
                    key.clone(),
                    Arc::clone(&job),
                    shared_request,
                    true,
                ));
                (job, 1)
            }
        };
        let outcome = wait_job_outcome(&job).await;
        if lock(&job.state).prefetch_gen != my_gen {
            return None;
        }
        self.outcome_to_ready(&source, bucket, 0, &outcome, false)
    }

    pub(super) fn cancel_prefetch(&self, source: &str) {
        let matches: Vec<(JobKey, Arc<SharedJob>)> = {
            let jobs = lock(&self.jobs);
            jobs.iter()
                .filter(|(key, _)| key.source.as_ref() == source)
                .map(|(key, job)| (key.clone(), Arc::clone(job)))
                .collect()
        };
        for (key, job) in matches {
            let cancel = {
                let mut state = lock(&job.state);
                state.prefetch = 0;
                state.prefetch_gen = state.prefetch_gen.wrapping_add(1);
                state.visible == 0
            };
            if cancel {
                job.cancel.cancel();
                let mut jobs = lock(&self.jobs);
                if jobs.get(&key).is_some_and(|entry| Arc::ptr_eq(entry, &job)) {
                    jobs.remove(&key);
                }
            }
        }
    }

    fn release_visible(&self, key: &JobKey, job: &Arc<SharedJob>) {
        let cancel = {
            let mut state = lock(&job.state);
            state.visible = state.visible.saturating_sub(1);
            state.visible == 0 && state.prefetch == 0
        };
        if cancel {
            job.cancel.cancel();
            let mut jobs = lock(&self.jobs);
            if jobs.get(key).is_some_and(|entry| Arc::ptr_eq(entry, job)) {
                jobs.remove(key);
            }
        }
    }

    async fn drive_shared_job(
        self: Arc<Self>,
        key: JobKey,
        job: Arc<SharedJob>,
        request: ImageRequest,
        wait_prefetch_slot: bool,
    ) {
        let _prefetch_permit = if wait_prefetch_slot {
            let promoted = job.promote.notified();
            tokio::pin!(promoted);
            promoted.as_mut().enable();
            if lock(&job.state).promoted {
                None
            } else {
                tokio::select! {
                    biased;
                    () = job.cancel.cancelled() => {
                        self.finish_job(&key, &job, JobOutcome::Cancelled);
                        return;
                    }
                    () = &mut promoted => None,
                    permit = Arc::clone(&self.prefetch_slots).acquire_owned() => {
                        match permit {
                            Ok(permit) => Some(permit),
                            Err(_) => {
                                self.finish_job(&key, &job, JobOutcome::Cancelled);
                                return;
                            }
                        }
                    }
                }
            }
        } else {
            None
        };

        let cancel = job.cancel.clone();
        let outcome = tokio::select! {
            biased;
            () = cancel.cancelled() => JobOutcome::Cancelled,
            outcome = Arc::clone(&self).decode_to_outcome(request) => outcome,
        };
        self.finish_job(&key, &job, outcome);
    }

    fn finish_job(&self, key: &JobKey, job: &Arc<SharedJob>, outcome: JobOutcome) {
        {
            let mut jobs = lock(&self.jobs);
            if jobs.get(key).is_some_and(|entry| Arc::ptr_eq(entry, job)) {
                jobs.remove(key);
            }
        }
        lock(&job.state).outcome = Some(outcome);
        job.done.notify_waiters();
    }

    async fn decode_to_outcome(self: Arc<Self>, request: ImageRequest) -> JobOutcome {
        let cancel = request.cancel.clone();
        match self.decode(request).await {
            Ok(Some(outcome)) => outcome,
            Ok(None) => JobOutcome::Cancelled,
            Err(ImageError::Missing) => {
                if cancel.is_cancelled() {
                    JobOutcome::Cancelled
                } else {
                    JobOutcome::Missing
                }
            }
            Err(error) => {
                let (code, message) = error.into_parts();
                JobOutcome::CodedError(code, message)
            }
        }
    }

    fn outcome_to_ready(
        self: &Arc<Self>,
        source: &Arc<str>,
        bucket: u8,
        generation: u64,
        outcome: &JobOutcome,
        start_animation: bool,
    ) -> Option<ImageReady> {
        match outcome {
            JobOutcome::Cancelled => None,
            JobOutcome::Missing => Some(ImageReady::Missing {
                source: Arc::clone(source),
                generation,
            }),
            JobOutcome::CodedError(code, message) => Some(ImageReady::Failed {
                source: Arc::clone(source),
                generation,
                code: *code,
                message: message.clone(),
            }),
            JobOutcome::Aliased { target, keep_alive } => Some(ImageReady::Aliased {
                source: Arc::clone(source),
                generation,
                target: Arc::clone(target),
                keep_alive: keep_alive.clone(),
            }),
            JobOutcome::Decoded {
                size,
                original_size,
                animated,
                pixels,
                geometry,
                gpu,
                hardware,
                animation,
            } => {
                if start_animation
                    && let Some((stream, delay, anim_geometry)) = lock(animation).take()
                {
                    self.start_animation(Arc::clone(source), bucket, stream, delay, anim_geometry);
                }
                Some(ImageReady::Decoded(ImageHandle {
                    source: Arc::clone(source),
                    generation,
                    size: *size,
                    original_size: *original_size,
                    animated: *animated,
                    pixels: Arc::clone(pixels),
                    geometry: *geometry,
                    gpu: gpu.clone().map(embedder::GpuImageBox::new),
                    hardware: hardware.clone(),
                }))
            }
        }
    }
}

pub(super) async fn wait_job_outcome(job: &SharedJob) -> JobOutcome {
    loop {
        let notified = job.done.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if let Some(outcome) = lock(&job.state).outcome.clone() {
            return outcome;
        }
        notified.await;
    }
}
