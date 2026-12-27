//! Explicitly owned Tokio runtime, decode semaphore, and background runner
//! shared across the windows of a host application.

use std::sync::{Arc, Weak};

use crate::plugin::thread::{CpuTopology, ThreadRole};

use crate::error::BootError;
use crate::task_runner::{TaskRunner, ThreadTaskRunner};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RuntimeLimits {
    pub async_workers: usize,
    pub max_blocking_threads: usize,
    pub cpu_decode_permits: usize,
}

impl RuntimeLimits {
    pub fn for_host() -> Self {
        Self::for_topology(
            CpuTopology::current(),
            cfg!(any(target_os = "ios", target_os = "android")),
        )
    }

    /// Sizes the shared worker pool from detected P/E core counts so background
    /// concurrency stays within efficiency-core headroom on heterogeneous SoCs.
    pub fn for_topology(topology: CpuTopology, mobile: bool) -> Self {
        let cores = topology.logical_cores.max(1);
        let max_blocking_threads = cores.saturating_mul(4).clamp(16, 64);
        match topology.efficiency_core_count() {
            Some(efficiency_cores) => {
                let async_workers = if mobile {
                    efficiency_cores.clamp(2, 4)
                } else {
                    efficiency_cores.clamp(2, 6)
                };
                let cpu_decode_permits = efficiency_cores.min(cores.saturating_sub(2)).clamp(2, 4);
                Self {
                    async_workers,
                    max_blocking_threads,
                    cpu_decode_permits,
                }
            }
            None => Self {
                async_workers: if mobile {
                    (cores / 2).clamp(2, 4)
                } else {
                    (cores / 2).clamp(4, 6)
                },
                max_blocking_threads,
                cpu_decode_permits: cores.saturating_sub(2).clamp(2, 4),
            },
        }
    }
}

struct WorkerPoolInner {
    decode_slots: Arc<tokio::sync::Semaphore>,
    handle: tokio::runtime::Handle,
    runtime: Option<tokio::runtime::Runtime>,
    background: Arc<ThreadTaskRunner>,
}

impl Drop for WorkerPoolInner {
    fn drop(&mut self) {
        self.background.close();
        if let Some(runtime) = self.runtime.take() {
            if tokio::runtime::Handle::try_current().is_ok() {
                runtime.shutdown_background();
            } else {
                runtime.shutdown_timeout(std::time::Duration::from_millis(250));
            }
        }
    }
}

/// Shared worker pool, image decode semaphore, and low-priority background
/// runner owned by the platform host and shared across its windows.
///
/// Cloning is cheap and keeps the pool alive until the last window and host
/// handle drop.
#[derive(Clone)]
pub struct WorkerPool {
    inner: Arc<WorkerPoolInner>,
}

/// Non-owning reference to a [`WorkerPool`], allowing platform registries to
/// share one runtime across active windows and shut it down when the last
/// window exits.
#[derive(Clone, Default)]
pub struct WeakWorkerPool {
    inner: Weak<WorkerPoolInner>,
}

impl WeakWorkerPool {
    pub const fn new() -> Self {
        Self { inner: Weak::new() }
    }

    pub fn upgrade(&self) -> Option<WorkerPool> {
        self.inner.upgrade().map(|inner| WorkerPool { inner })
    }
}

impl WorkerPool {
    pub fn new() -> Result<Self, BootError> {
        Self::with_limits(RuntimeLimits::for_host())
    }

    pub fn with_limits(limits: RuntimeLimits) -> Result<Self, BootError> {
        let topology = CpuTopology::current();
        tracing::debug!(
            target: "impasto::rt",
            logical_cores = topology.logical_cores,
            performance_cores = ?topology.performance_cores,
            efficiency_cores = ?topology.efficiency_cores,
            async_workers = limits.async_workers,
            max_blocking_threads = limits.max_blocking_threads,
            cpu_decode_permits = limits.cpu_decode_permits,
            "initialized worker pool"
        );
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(limits.async_workers)
            .max_blocking_threads(limits.max_blocking_threads)
            .thread_keep_alive(std::time::Duration::from_secs(15))
            .enable_all()
            .thread_name("rt")
            .on_thread_start(|| ThreadRole::Utility.apply())
            .build()
            .map_err(|error| BootError::Platform(error.to_string()))?;
        let background = ThreadTaskRunner::start_with_role("rt-bg", ThreadRole::Background)
            .map_err(|error| BootError::Platform(error.to_string()))?;
        let handle = runtime.handle().clone();
        Ok(Self {
            inner: Arc::new(WorkerPoolInner {
                handle,
                runtime: Some(runtime),
                decode_slots: Arc::new(tokio::sync::Semaphore::new(limits.cpu_decode_permits)),
                background,
            }),
        })
    }

    pub fn handle(&self) -> tokio::runtime::Handle {
        self.inner.handle.clone()
    }

    pub fn downgrade(&self) -> WeakWorkerPool {
        WeakWorkerPool {
            inner: Arc::downgrade(&self.inner),
        }
    }

    #[doc(hidden)]
    pub fn decode_slots(&self) -> Arc<tokio::sync::Semaphore> {
        Arc::clone(&self.inner.decode_slots)
    }

    #[doc(hidden)]
    pub fn background_runner(&self) -> Arc<dyn TaskRunner> {
        Arc::clone(&self.inner.background) as Arc<dyn TaskRunner>
    }
}

#[cfg(test)]
mod tests {
    use crate::plugin::thread::CpuTopology;

    use super::RuntimeLimits;

    #[test]
    fn heterogeneous_limits_anchor_to_efficiency_cores() {
        // Apple M-series desktop: 8P + 4E -> keeps async workers inside the 4 E-cores.
        let mac = RuntimeLimits::for_topology(
            CpuTopology {
                logical_cores: 12,
                performance_cores: Some(8),
                efficiency_cores: Some(4),
            },
            false,
        );
        assert_eq!(mac.async_workers, 4);
        assert_eq!(mac.cpu_decode_permits, 4);

        // Android 6P + 2E mobile SoC -> clamps async workers to 2 E-cores.
        let android_2e = RuntimeLimits::for_topology(
            CpuTopology {
                logical_cores: 8,
                performance_cores: Some(6),
                efficiency_cores: Some(2),
            },
            true,
        );
        assert_eq!(android_2e.async_workers, 2);
        assert_eq!(android_2e.cpu_decode_permits, 2);

        // Homogeneous / all-big-core 8-core mobile SoC -> falls back to cores / 2.
        let homogeneous = RuntimeLimits::for_topology(
            CpuTopology {
                logical_cores: 8,
                performance_cores: None,
                efficiency_cores: None,
            },
            true,
        );
        assert_eq!(homogeneous.async_workers, 4);
        assert_eq!(homogeneous.cpu_decode_permits, 4);
    }
}
