//! Pending jobs can move to the frame thread. Once claimed, only the owner compiles.
use super::{Layouts, PipelineKey, Shaders, WarmedPipeline};
use crate::{RasterBackend, gpu::Gpu};
use rustc_hash::FxHashSet;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Job {
    Render(PipelineKey),
    Blur(wgpu::TextureFormat),
}

impl Job {
    fn compile(self, gpu: &Gpu, shaders: &Shaders, layouts: &Layouts) -> Option<WarmedPipeline> {
        match self {
            Self::Render(key) => shaders
                .compile(gpu, layouts, key)
                .ok()
                .map(|p| WarmedPipeline::Render(key, p)),
            Self::Blur(format) => Some(WarmedPipeline::Blur(
                usize::from(format == wgpu::TextureFormat::Rgba16Float),
                crate::compute_blur::ComputeBlur::new(gpu, format),
            )),
        }
    }
}

#[derive(Default)]
struct State {
    pending: VecDeque<Job>,
    running: FxHashSet<Job>,
    ready: Vec<WarmedPipeline>,
    workers: usize,
    shutdown: bool,
}

#[derive(Default)]
pub(super) struct Queue {
    state: Mutex<State>,
    has_results: AtomicBool,
    changed: Condvar,
}

impl State {
    fn enqueue(&mut self, jobs: Vec<Job>) {
        for job in jobs {
            if !self.pending.contains(&job) && !self.running.contains(&job) {
                self.pending.push_back(job);
            }
        }
    }
}

impl Queue {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn take(&self, requested: Option<Job>) -> Vec<WarmedPipeline> {
        if requested.is_none() && !self.has_results.load(Ordering::Acquire) {
            return Vec::new();
        }
        let mut state = self.lock();
        if let Some(job) = requested {
            state.pending.retain(|&pending| pending != job);
            state = self
                .changed
                .wait_while(state, |s| s.running.contains(&job))
                .unwrap_or_else(PoisonError::into_inner);
        }
        self.has_results.store(false, Ordering::Release);
        std::mem::take(&mut state.ready)
    }

    pub(super) fn start(
        self: &Arc<Self>,
        jobs: Vec<Job>,
        gpu: &Gpu,
        shaders: &Shaders,
        layouts: &Layouts,
        format: wgpu::TextureFormat,
    ) {
        if gpu.caps.software {
            return;
        }
        let workers = match gpu.backend {
            RasterBackend::Vulkan => {
                std::thread::available_parallelism().map_or(2, |n| (n.get() / 2).clamp(2, 4))
            }
            RasterBackend::Metal | RasterBackend::Dx12 => 2,
            RasterBackend::Gles => 1,
        };
        let mut state = self.lock();
        state.enqueue(jobs);
        while state.workers < workers && state.workers < state.pending.len() {
            let queue = Arc::clone(self);
            let gpu = gpu.clone();
            let shaders = shaders.clone();
            let layouts = layouts.clone();
            let worker = std::thread::Builder::new()
                .name(format!("impasto-pso-{}", state.workers))
                .spawn(move || {
                    #[cfg(target_os = "android")]
                    gpu.warm_render_pass(format);
                    #[cfg(not(target_os = "android"))]
                    let _ = format;
                    let mut state = queue.lock();
                    while !state.shutdown && !gpu.is_lost() {
                        let Some(job) = state.pending.pop_front() else {
                            break;
                        };
                        state.running.insert(job);
                        drop(state);
                        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            job.compile(&gpu, &shaders, &layouts)
                        }));
                        state = queue.lock();
                        state.running.remove(&job);
                        match result {
                            Ok(Some(pipeline)) => {
                                state.ready.push(pipeline);
                                queue.has_results.store(true, Ordering::Release);
                            }
                            Ok(None) => {}
                            Err(_) => {
                                tracing::error!(target: "impasto::gpu", "pipeline warmer panicked")
                            }
                        }
                        queue.changed.notify_all();
                    }
                    state.workers -= 1;
                    let drained = state.workers == 0;
                    if drained {
                        state.pending.clear();
                    }
                    queue.changed.notify_all();
                    drop(state);
                    if drained {
                        gpu.flush_pipeline_cache();
                    }
                });
            if let Err(error) = worker {
                tracing::debug!(%error, "pipeline prewarm unavailable");
                if state.workers == 0 {
                    state.pending.clear();
                }
                break;
            }
            state.workers += 1;
        }
    }

    pub(super) fn shutdown(&self) {
        let mut state = self.lock();
        state.shutdown = true;
        state.pending.clear();
        self.changed.notify_all();
        drop(
            self.changed
                .wait_while(state, |s| s.workers > 0)
                .unwrap_or_else(PoisonError::into_inner),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queued_jobs_are_deduplicated_and_taken_by_the_frame() {
        let queue = Queue::default();
        let pending = Job::Blur(wgpu::TextureFormat::Rgba16Float);
        let running = Job::Blur(wgpu::TextureFormat::Rgba8Unorm);
        {
            let mut state = queue.lock();
            state.running.insert(running);
            state.enqueue(vec![pending, running, pending]);
            state.enqueue(vec![pending, running]);
            assert_eq!(state.pending.len(), 1);
        }
        queue.take(Some(pending));
        assert!(queue.lock().pending.is_empty());
    }
}
