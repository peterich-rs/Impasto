//! An app-private cache of opaque pipeline data returned by wgpu.

use std::{
    fs::{self, OpenOptions},
    hash::{DefaultHasher, Hash, Hasher},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

const MAX_BYTES: usize = 16 * 1024 * 1024;
const DEBOUNCE: Duration = Duration::from_millis(750);
const MAX_COALESCE: Duration = Duration::from_secs(3);
static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

#[derive(Clone)]
pub struct PipelineDiskCache {
    pub cache: wgpu::PipelineCache,
    writer: DebouncedWriter,
}

#[derive(Clone)]
struct DebouncedWriter {
    inner: Arc<Inner>,
    _owner: Arc<WriterOwner>,
}

struct Inner {
    state: Mutex<WriterState>,
    changed: Condvar,
    debounce: Duration,
    max_coalesce: Duration,
}

#[derive(Default)]
struct WriterState {
    dirty_since: Option<Instant>,
    last_update: Option<Instant>,
    flush_requested: bool,
    shutdown: bool,
}

enum Step {
    Sleep,
    Wait(Duration),
    Persist,
    Exit,
}

impl WriterState {
    fn mark_dirty(&mut self, now: Instant) {
        self.dirty_since.get_or_insert(now);
        self.last_update = Some(now);
    }

    fn next_step(&mut self, now: Instant, debounce: Duration, max_coalesce: Duration) -> Step {
        let Some(dirty_since) = self.dirty_since else {
            return if self.shutdown {
                Step::Exit
            } else {
                Step::Sleep
            };
        };
        if self.shutdown || self.flush_requested {
            self.dirty_since = None;
            self.last_update = None;
            self.flush_requested = false;
            return Step::Persist;
        }
        let last = self.last_update.unwrap_or(dirty_since);
        let deadline = (last + debounce).min(dirty_since + max_coalesce);
        if now >= deadline {
            self.dirty_since = None;
            self.last_update = None;
            return Step::Persist;
        }
        Step::Wait(deadline.saturating_duration_since(now))
    }
}

struct WriterOwner {
    inner: Arc<Inner>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl Drop for WriterOwner {
    fn drop(&mut self) {
        {
            let mut state = self
                .inner
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            state.shutdown = true;
            self.inner.changed.notify_all();
        }
        if let Some(handle) = self
            .thread
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            let _ = handle.join();
        }
    }
}

impl DebouncedWriter {
    fn spawn(
        name: &str,
        debounce: Duration,
        max_coalesce: Duration,
        mut persist_fn: impl FnMut() + Send + 'static,
    ) -> Option<Self> {
        let inner = Arc::new(Inner {
            state: Mutex::new(WriterState::default()),
            changed: Condvar::new(),
            debounce,
            max_coalesce,
        });
        let loop_inner = Arc::clone(&inner);
        let handle = std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                run_writer_loop(&loop_inner, Instant::now, &mut persist_fn);
            })
            .ok()?;
        let owner = Arc::new(WriterOwner {
            inner: Arc::clone(&inner),
            thread: Mutex::new(Some(handle)),
        });
        Some(Self {
            inner,
            _owner: owner,
        })
    }

    fn updated_at(&self, now: Instant) {
        let mut state = self
            .inner
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        state.mark_dirty(now);
        self.inner.changed.notify_all();
    }

    fn flush_async(&self) {
        let mut state = self
            .inner
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if state.dirty_since.is_some() {
            state.flush_requested = true;
            self.inner.changed.notify_all();
        }
    }
}

fn run_writer_loop(inner: &Inner, mut now: impl FnMut() -> Instant, persist_fn: &mut impl FnMut()) {
    loop {
        let step = {
            let mut guard = inner.state.lock().unwrap_or_else(PoisonError::into_inner);
            loop {
                match guard.next_step(now(), inner.debounce, inner.max_coalesce) {
                    Step::Sleep => {
                        guard = inner
                            .changed
                            .wait(guard)
                            .unwrap_or_else(PoisonError::into_inner);
                    }
                    Step::Wait(wait_for) => {
                        let (next, _) = inner
                            .changed
                            .wait_timeout(guard, wait_for)
                            .unwrap_or_else(PoisonError::into_inner);
                        guard = next;
                    }
                    other @ (Step::Persist | Step::Exit) => break other,
                }
            }
        };
        match step {
            Step::Persist => persist_fn(),
            Step::Exit => return,
            Step::Sleep | Step::Wait(_) => unreachable!(),
        }
    }
}

impl PipelineDiskCache {
    #[expect(
        unsafe_code,
        reason = "only prior wgpu cache data from the host app-private directory is read"
    )]
    pub fn open(device: &wgpu::Device, adapter: &wgpu::Adapter, root: &Path) -> Option<Self> {
        if !device.features().contains(wgpu::Features::PIPELINE_CACHE) {
            return None;
        }
        let info = adapter.get_info();
        let adapter_key = wgpu::util::pipeline_cache_key(&info)?;
        let mut fingerprint = DefaultHasher::new();
        info.driver.hash(&mut fingerprint);
        info.driver_info.hash(&mut fingerprint);
        env!("CARGO_PKG_VERSION").hash(&mut fingerprint);
        crate::pipelines::PIPELINE_ABI_HASH.hash(&mut fingerprint);
        crate::pipelines::SHADER_ABI_HASH.hash(&mut fingerprint);
        let directory = root.join("impasto-wgpu");
        fs::create_dir_all(&directory).ok()?;
        let path = directory.join(format!("{adapter_key}-{:016x}", fingerprint.finish()));
        let data = load(&path);
        // SAFETY: the embedder supplies a private directory. The only file
        // writer here serializes PipelineCache::get_data for this adapter.
        // The checksum detects corrupted writes and wgpu verifies the driver header.
        let cache = unsafe {
            device.create_pipeline_cache(&wgpu::PipelineCacheDescriptor {
                label: Some("impasto Vulkan pipeline cache"),
                data: data.as_deref(),
                fallback: true,
            })
        };
        let writer_cache = cache.clone();
        let writer = DebouncedWriter::spawn(
            "impasto pipeline cache",
            DEBOUNCE,
            MAX_COALESCE,
            move || {
                if let Some(data) = writer_cache.get_data()
                    && data.len() <= MAX_BYTES
                {
                    let _ = persist(&path, &data);
                }
            },
        )?;
        Some(Self { cache, writer })
    }

    pub fn updated(&self) {
        self.writer.updated_at(Instant::now());
    }

    pub fn flush_async(&self) {
        self.writer.flush_async();
    }
}

fn checksum(data: &[u8]) -> [u8; 8] {
    let mut hash = DefaultHasher::new();
    data.hash(&mut hash);
    hash.finish().to_le_bytes()
}

fn load(path: &Path) -> Option<Vec<u8>> {
    if !fs::symlink_metadata(path).ok()?.is_file() {
        return None;
    }
    let mut file = fs::File::open(path).ok()?;
    let mut expected = [0; 8];
    file.read_exact(&mut expected).ok()?;
    let mut data = Vec::new();
    file.take((MAX_BYTES + 1) as u64)
        .read_to_end(&mut data)
        .ok()?;
    (data.len() <= MAX_BYTES && checksum(&data) == expected).then_some(data)
}

fn persist(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let serial = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
    let temporary: PathBuf = path.with_extension(format!("{}-{serial}.tmp", std::process::id()));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temporary)?;
    let result = (|| {
        file.write_all(&checksum(data))?;
        file.write_all(data)?;
        file.sync_all()?;
        fs::rename(&temporary, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::sync::mpsc;

    #[test]
    fn debounce_schedule_coalesces_50_updates_and_caps_at_max_coalesce() {
        let t0 = Instant::now();
        let debounce = Duration::from_millis(750);
        let max_coalesce = Duration::from_secs(3);

        let mut state = WriterState::default();
        assert!(matches!(
            state.next_step(t0, debounce, max_coalesce),
            Step::Sleep
        ));

        for i in 0..50u64 {
            state.mark_dirty(t0 + Duration::from_millis(i * 10));
        }
        let last = t0 + Duration::from_millis(490);
        match state.next_step(last + Duration::from_millis(200), debounce, max_coalesce) {
            Step::Wait(d) => assert_eq!(d, Duration::from_millis(550)),
            _ => panic!("expected wait before debounce"),
        }
        assert!(matches!(
            state.next_step(last + debounce, debounce, max_coalesce),
            Step::Persist
        ));
        assert!(matches!(
            state.next_step(last + debounce, debounce, max_coalesce),
            Step::Sleep
        ));

        // Continuous updates past MAX_COALESCE force a flush at t0 + 3s.
        for step in 0..10u64 {
            state.mark_dirty(t0 + Duration::from_millis(step * 400));
        }
        assert!(matches!(
            state.next_step(t0 + max_coalesce, debounce, max_coalesce),
            Step::Persist
        ));
    }

    #[test]
    fn mid_persist_update_and_last_producer_drop_flush_are_never_lost() {
        let writes = Arc::new(AtomicUsize::new(0));
        let writes_ref = Arc::clone(&writes);
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let release_rx = Mutex::new(release_rx);

        let writer = DebouncedWriter::spawn(
            "test pipeline cache",
            Duration::from_millis(5),
            Duration::from_millis(50),
            move || {
                let n = writes_ref.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    let _ = entered_tx.send(());
                    let _ = release_rx.lock().expect("lock").recv();
                }
            },
        )
        .expect("spawn");

        let clone = writer.clone();
        writer.updated_at(Instant::now());
        writer.flush_async();
        entered_rx.recv().expect("first persist started");

        // While write #1 is blocked in I/O, another update arrives.
        clone.updated_at(Instant::now());
        clone.flush_async();
        // Dropping first handle must NOT trigger shutdown because `writer` is still alive.
        drop(clone);
        let _ = release_tx.send(());

        // Trigger one more dirty update right before dropping the last handle.
        // WriterOwner::drop guarantees final flush completes before returning.
        writer.updated_at(Instant::now());
        drop(writer);
        assert!(writes.load(Ordering::SeqCst) >= 2);
    }
}
