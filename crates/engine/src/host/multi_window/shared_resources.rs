//! Runtime-scoped shared CPU resources: [`SharedFontRegistry`] and [`ScriptLanePool`].

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use embedder::{
    BootError, ScriptExecutionPolicy, SwitchableTaskRunner, TaskRunner, ThreadRole,
    ThreadTaskRunner,
};

use crate::raster::{DEFAULT_SANS_FONT, FontLibrary, SkiaShaper};

/// Runtime-wide font library initialized once and shared across all windows,
/// scripts, and the shared [`Rasterizer`](crate::raster::Rasterizer).
pub struct SharedFontRegistry {
    library: FontLibrary,
    system_aliases: &'static [(&'static str, &'static [&'static str])],
}

impl SharedFontRegistry {
    pub fn new(
        primary_family: &str,
        primary_bytes: Option<Arc<[u8]>>,
        extra_fonts: &[(String, Arc<[u8]>)],
        system_aliases: &'static [(&'static str, &'static [&'static str])],
    ) -> Result<Self, BootError> {
        let library = FontLibrary::new();
        let primary = primary_bytes.unwrap_or_else(|| Arc::from(DEFAULT_SANS_FONT));
        if !library.register(primary_family, primary) {
            return Err(BootError::Font(primary_family.to_owned()));
        }
        for (family, bytes) in extra_fonts {
            let _ = library.register(family, Arc::clone(bytes));
        }
        Ok(Self {
            library,
            system_aliases,
        })
    }

    pub fn library(&self) -> FontLibrary {
        self.library.clone()
    }

    /// Creates a lightweight UI-thread [`SkiaShaper`] backed by the shared [`FontLibrary`].
    pub fn create_shaper(&self) -> SkiaShaper {
        let mut shaper = SkiaShaper::new(self.library.clone());
        for &(alias, candidates) in self.system_aliases {
            shaper.register_system_alias(alias, candidates);
        }
        shaper
    }
}

/// Handle returned by [`ScriptLanePool::acquire_lane`].
///
/// Under [`ScriptExecutionPolicy::MainInteractive`], wraps a background `ui-boot`
/// lane inside a [`SwitchableTaskRunner`] so `ScriptCore` can dynamically hand off
/// to the OS platform UI thread after its first rendered frame. Under
/// [`ScriptExecutionPolicy::BackgroundPool`], pins the script to a bounded background lane.
pub(super) struct AcquiredLane {
    pub(super) runner: Arc<dyn TaskRunner>,
    pub(super) switchable: Option<Arc<SwitchableTaskRunner>>,
    pub(super) boot_source: Arc<dyn TaskRunner>,
}

/// Bounded pool of background script lanes owned by one `RuntimeCore`.
pub struct ScriptLanePool {
    policy: ScriptExecutionPolicy,
    lanes: Mutex<Vec<Arc<ThreadTaskRunner>>>,
    next_index: AtomicUsize,
}

impl ScriptLanePool {
    pub fn new(policy: ScriptExecutionPolicy) -> Self {
        Self {
            policy,
            lanes: Mutex::new(Vec::new()),
            next_index: AtomicUsize::new(0),
        }
    }

    pub fn policy(&self) -> ScriptExecutionPolicy {
        self.policy
    }

    fn max_lanes(&self) -> usize {
        match self.policy {
            ScriptExecutionPolicy::MainInteractive => 2,
            ScriptExecutionPolicy::BackgroundPool { max_lanes } => max_lanes.get(),
        }
    }

    /// Acquires a script execution lane according to [`ScriptExecutionPolicy`].
    pub(super) fn acquire_lane(&self) -> Result<AcquiredLane, BootError> {
        let cap = self.max_lanes();
        let boot_source: Arc<dyn TaskRunner> = {
            let mut lanes = self.lanes.lock().unwrap_or_else(|error| error.into_inner());
            if lanes.len() < cap {
                let ordinal = lanes.len();
                let runner = ThreadTaskRunner::start_with_role(
                    &format!("script-lane-{ordinal}"),
                    ThreadRole::UiBoot,
                )
                .map_err(|error| BootError::Platform(error.to_string()))?;
                lanes.push(Arc::clone(&runner));
                runner as Arc<dyn TaskRunner>
            } else {
                let idx = self.next_index.fetch_add(1, Ordering::Relaxed) % lanes.len();
                Arc::clone(&lanes[idx]) as Arc<dyn TaskRunner>
            }
        };

        match self.policy {
            ScriptExecutionPolicy::MainInteractive => {
                let switchable = Arc::new(SwitchableTaskRunner::new(Arc::clone(&boot_source)));
                Ok(AcquiredLane {
                    runner: Arc::clone(&switchable) as Arc<dyn TaskRunner>,
                    switchable: Some(switchable),
                    boot_source,
                })
            }
            ScriptExecutionPolicy::BackgroundPool { .. } => Ok(AcquiredLane {
                runner: Arc::clone(&boot_source),
                switchable: None,
                boot_source,
            }),
        }
    }

    pub fn lane_count(&self) -> usize {
        self.lanes
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .len()
    }

    pub fn shutdown_and_join(&self) -> Result<(), BootError> {
        let lanes: Vec<Arc<ThreadTaskRunner>> = {
            let mut guard = self.lanes.lock().unwrap_or_else(|error| error.into_inner());
            std::mem::take(&mut *guard)
        };
        let mut failed = false;
        for lane in lanes {
            if lane.shutdown_and_join().is_err() {
                failed = true;
            }
        }
        if failed {
            Err(BootError::Panicked)
        } else {
            Ok(())
        }
    }
}
