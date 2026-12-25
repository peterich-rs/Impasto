//! Persistent GPU shader and Vulkan pipeline cache bridged into Skia Ganesh
//! `GrContextOptions::PersistentCache`.
//!
//! Coordinates disk locking, active partition leases, and bounded background
//! writes process-wide by canonical cache directory path so multiple windows
//! share one warm store without file contention.

/// Aggregate counters for telemetry and regression tests.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PipelineCacheStats {
    pub loads: u64,
    pub hits: u64,
    pub disk_hits: u64,
    pub stores: u64,
    pub corrupt_entries: u64,
    pub dropped_writes: u64,
    pub preload_finished: bool,
}

#[cfg(target_os = "android")]
pub(crate) use store::MAX_VK_PIPELINE_CACHE_BYTES;
#[cfg(any(target_os = "ios", target_os = "macos", target_os = "android"))]
pub(crate) use store::PersistentCacheHandle;

#[cfg(any(target_os = "ios", target_os = "macos", target_os = "android", test))]
mod store {
    use std::collections::{HashMap, VecDeque};
    #[cfg(any(target_os = "ios", target_os = "macos", target_os = "android"))]
    use std::ffi::c_void;
    use std::fs;
    use std::io::Write;
    use std::path::{Component, Path, PathBuf};
    #[cfg(any(target_os = "ios", target_os = "macos", target_os = "android"))]
    use std::ptr::NonNull;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{Arc, Condvar, LazyLock, Mutex, PoisonError, Weak};
    use std::time::SystemTime;

    use rustc_hash::FxHashMap;
    #[cfg(any(target_os = "ios", target_os = "macos", target_os = "android"))]
    use skia_safe::gpu::ContextOptions;
    #[cfg(any(target_os = "ios", target_os = "macos", target_os = "android"))]
    use skia_safe::wrapper::NativeTransmutableWrapper;

    use super::PipelineCacheStats;

    const CACHE_FORMAT_TAG: &str = "impasto-skia-cache-v1";
    const SKIA_MILESTONE: &str = "skia-m158.4";
    const ENTRY_MAGIC: &[u8; 4] = b"IMPC";
    const ENTRY_VERSION: u16 = 1;
    const ENTRY_HEADER_BYTES: usize = 4 + 2 + 2 + 4 + 4 + 32;

    const MAX_ENTRY_BYTES: usize = 16 * 1024 * 1024;
    #[cfg(any(target_os = "ios", target_os = "macos", target_os = "android"))]
    const DEFAULT_MEMORY_BUDGET_BYTES: usize = 16 * 1024 * 1024;
    const DEFAULT_PENDING_WRITE_BUDGET_BYTES: usize = 16 * 1024 * 1024;
    const DEFAULT_DISK_BUDGET_BYTES: u64 = 32 * 1024 * 1024;
    #[cfg(target_os = "android")]
    pub(crate) const MAX_VK_PIPELINE_CACHE_BYTES: usize = 16 * 1024 * 1024;

    type KeyHash = [u8; 32];

    /// Stable 16-hex partition identifier derived from backend, GPU/driver, OS, and Skia versions.
    #[derive(Clone, Debug, PartialEq, Eq, Hash)]
    pub(crate) struct PartitionId(String);

    impl PartitionId {
        pub(crate) fn compute(backend: &str, fingerprint: &str) -> Self {
            let mut hasher = blake3::Hasher::new();
            hasher.update(CACHE_FORMAT_TAG.as_bytes());
            hasher.update(&[0]);
            hasher.update(env!("CARGO_PKG_VERSION").as_bytes());
            hasher.update(&[0]);
            hasher.update(SKIA_MILESTONE.as_bytes());
            hasher.update(&[0]);
            hasher.update(backend.as_bytes());
            hasher.update(&[0]);
            hasher.update(fingerprint.as_bytes());
            let hash = hasher.finalize();
            let hex = hash.to_hex();
            Self(format!("v1-{}", &hex.as_str()[..16]))
        }

        fn dir_name(&self) -> &str {
            &self.0
        }
    }

    fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
        mutex.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Canonicalizes a cache directory path even when leaf directories do not exist yet.
    pub(crate) fn canonical_directory_key(directory: &Path) -> PathBuf {
        if let Ok(canonical) = fs::canonicalize(directory) {
            return canonical;
        }
        let mut existing = directory.to_path_buf();
        let mut tail = Vec::new();
        while !existing.exists() {
            let Some(name) = existing.file_name() else {
                break;
            };
            tail.push(name.to_os_string());
            if !existing.pop() {
                break;
            }
        }
        let mut base = if existing.as_os_str().is_empty() {
            std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
        } else {
            fs::canonicalize(&existing).unwrap_or(existing)
        };
        for part in tail.into_iter().rev() {
            base.push(part);
        }
        normalize_path(&base)
    }

    fn normalize_path(path: &Path) -> PathBuf {
        let mut out = PathBuf::new();
        for component in path.components() {
            match component {
                Component::CurDir => {}
                Component::ParentDir => {
                    out.pop();
                }
                other => out.push(other.as_os_str()),
            }
        }
        out
    }

    fn hash_key(key: &[u8]) -> KeyHash {
        *blake3::hash(key).as_bytes()
    }

    fn key_filename(key_hash: &KeyHash) -> String {
        let hex = blake3::Hash::from(*key_hash).to_hex();
        format!("{}.impc", &hex.as_str()[..32])
    }

    fn encode_entry(key: &[u8], value: &[u8]) -> Option<Vec<u8>> {
        if key.is_empty() || value.is_empty() || value.len() > MAX_ENTRY_BYTES {
            return None;
        }
        let key_len = u32::try_from(key.len()).ok()?;
        let val_len = u32::try_from(value.len()).ok()?;
        let total = ENTRY_HEADER_BYTES
            .checked_add(key.len())?
            .checked_add(value.len())?;
        let mut hasher = blake3::Hasher::new();
        hasher.update(ENTRY_MAGIC);
        hasher.update(&ENTRY_VERSION.to_le_bytes());
        hasher.update(&0u16.to_le_bytes());
        hasher.update(&key_len.to_le_bytes());
        hasher.update(&val_len.to_le_bytes());
        hasher.update(key);
        hasher.update(value);
        let checksum = hasher.finalize();

        let mut out = Vec::with_capacity(total);
        out.extend_from_slice(ENTRY_MAGIC);
        out.extend_from_slice(&ENTRY_VERSION.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&key_len.to_le_bytes());
        out.extend_from_slice(&val_len.to_le_bytes());
        out.extend_from_slice(checksum.as_bytes());
        out.extend_from_slice(key);
        out.extend_from_slice(value);
        Some(out)
    }

    enum DecodeResult {
        Ok { key: Vec<u8>, value: Arc<[u8]> },
        Corrupt,
    }

    fn decode_entry(bytes: &[u8]) -> DecodeResult {
        if bytes.len() < ENTRY_HEADER_BYTES || &bytes[0..4] != ENTRY_MAGIC {
            return DecodeResult::Corrupt;
        }
        let version = u16::from_le_bytes([bytes[4], bytes[5]]);
        let flags = u16::from_le_bytes([bytes[6], bytes[7]]);
        if version != ENTRY_VERSION || flags != 0 {
            return DecodeResult::Corrupt;
        }
        let key_len = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
        let val_len = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]) as usize;
        if key_len == 0 || val_len == 0 || val_len > MAX_ENTRY_BYTES {
            return DecodeResult::Corrupt;
        }
        let Some(expected_len) = ENTRY_HEADER_BYTES
            .checked_add(key_len)
            .and_then(|n| n.checked_add(val_len))
        else {
            return DecodeResult::Corrupt;
        };
        if bytes.len() != expected_len {
            return DecodeResult::Corrupt;
        }
        let stored_hash = &bytes[16..48];
        let key = &bytes[48..48 + key_len];
        let value = &bytes[48 + key_len..];
        let mut hasher = blake3::Hasher::new();
        hasher.update(&bytes[0..16]);
        hasher.update(key);
        hasher.update(value);
        if hasher.finalize().as_bytes() != stored_hash {
            return DecodeResult::Corrupt;
        }
        DecodeResult::Ok {
            key: key.to_vec(),
            value: Arc::from(value),
        }
    }

    struct MemoryEntry {
        key: Arc<[u8]>,
        value: Arc<[u8]>,
        last_used: u64,
        from_disk: bool,
    }

    struct MemoryCache {
        entries: FxHashMap<KeyHash, MemoryEntry>,
        bytes: usize,
        budget_bytes: usize,
        tick: u64,
    }

    impl MemoryCache {
        fn new(budget_bytes: usize) -> Self {
            Self {
                entries: FxHashMap::default(),
                bytes: 0,
                budget_bytes,
                tick: 0,
            }
        }

        fn next_tick(&mut self) -> u64 {
            self.tick = self.tick.wrapping_add(1);
            self.tick
        }

        fn get(&mut self, key_hash: &KeyHash, raw_key: &[u8]) -> Option<(Arc<[u8]>, bool)> {
            let tick = self.next_tick();
            let entry = self.entries.get_mut(key_hash)?;
            if entry.key.as_ref() != raw_key {
                return None;
            }
            entry.last_used = tick;
            Some((Arc::clone(&entry.value), entry.from_disk))
        }

        fn insert(
            &mut self,
            key_hash: KeyHash,
            key: Arc<[u8]>,
            value: Arc<[u8]>,
            overwrite: bool,
            from_disk: bool,
        ) {
            let entry_bytes = key.len().saturating_add(value.len());
            if entry_bytes > self.budget_bytes {
                return;
            }
            if !overwrite && self.entries.contains_key(&key_hash) {
                return;
            }
            let tick = self.next_tick();
            if let Some(old) = self.entries.remove(&key_hash) {
                self.bytes = self
                    .bytes
                    .saturating_sub(old.key.len().saturating_add(old.value.len()));
            }
            self.evict_to_fit(entry_bytes);
            self.entries.insert(
                key_hash,
                MemoryEntry {
                    key,
                    value,
                    last_used: tick,
                    from_disk,
                },
            );
            self.bytes = self.bytes.saturating_add(entry_bytes);
        }

        fn evict_to_fit(&mut self, incoming: usize) {
            while self.bytes.saturating_add(incoming) > self.budget_bytes
                && !self.entries.is_empty()
            {
                let Some((&oldest_key, _)) =
                    self.entries.iter().min_by_key(|(_, entry)| entry.last_used)
                else {
                    break;
                };
                if let Some(removed) = self.entries.remove(&oldest_key) {
                    self.bytes = self
                        .bytes
                        .saturating_sub(removed.key.len().saturating_add(removed.value.len()));
                }
            }
        }
    }

    #[derive(Clone, Debug, PartialEq, Eq, Hash)]
    struct WriteKey {
        partition: PartitionId,
        key_hash: KeyHash,
    }

    struct WriteJob {
        key: Arc<[u8]>,
        value: Arc<[u8]>,
    }

    struct PendingWrites {
        order: VecDeque<WriteKey>,
        jobs: HashMap<WriteKey, WriteJob>,
        pending_bytes: usize,
        budget_bytes: usize,
        closed: bool,
        in_flight: bool,
    }

    impl PendingWrites {
        fn new(budget_bytes: usize) -> Self {
            Self {
                order: VecDeque::new(),
                jobs: HashMap::new(),
                pending_bytes: 0,
                budget_bytes,
                closed: false,
                in_flight: false,
            }
        }

        fn enqueue(
            &mut self,
            partition: PartitionId,
            key_hash: KeyHash,
            key: Arc<[u8]>,
            value: Arc<[u8]>,
        ) -> bool {
            if self.closed {
                return false;
            }
            let incoming = key.len().saturating_add(value.len());
            if incoming > self.budget_bytes {
                return false;
            }
            let write_key = WriteKey {
                partition,
                key_hash,
            };
            if let Some(existing) = self.jobs.get_mut(&write_key) {
                let old_bytes = existing.key.len().saturating_add(existing.value.len());
                if self
                    .pending_bytes
                    .saturating_sub(old_bytes)
                    .saturating_add(incoming)
                    > self.budget_bytes
                {
                    return false;
                }
                self.pending_bytes = self
                    .pending_bytes
                    .saturating_sub(old_bytes)
                    .saturating_add(incoming);
                existing.key = key;
                existing.value = value;
                return true;
            }
            if self.pending_bytes.saturating_add(incoming) > self.budget_bytes {
                return false;
            }
            self.pending_bytes = self.pending_bytes.saturating_add(incoming);
            self.order.push_back(write_key.clone());
            self.jobs.insert(write_key, WriteJob { key, value });
            true
        }

        fn pop(&mut self) -> Option<(WriteKey, WriteJob)> {
            while let Some(write_key) = self.order.pop_front() {
                if let Some(job) = self.jobs.remove(&write_key) {
                    let bytes = job.key.len().saturating_add(job.value.len());
                    self.pending_bytes = self.pending_bytes.saturating_sub(bytes);
                    self.in_flight = true;
                    return Some((write_key, job));
                }
            }
            None
        }
    }

    struct WriterQueue {
        state: Mutex<PendingWrites>,
        wake: Condvar,
        drained: Condvar,
    }

    static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

    fn write_atomic_file(dir: &Path, filename: &str, encoded: &[u8]) -> std::io::Result<()> {
        fs::create_dir_all(dir)?;
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_name = format!(".tmp.{}.{seq}", std::process::id());
        let tmp_path = dir.join(tmp_name);
        let final_path = dir.join(filename);
        let write_res = (|| -> std::io::Result<()> {
            let mut file = fs::File::create(&tmp_path)?;
            file.write_all(encoded)?;
            file.flush()?;
            Ok(())
        })();
        if let Err(err) = write_res {
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }
        if let Err(err) = fs::rename(&tmp_path, &final_path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }
        Ok(())
    }

    /// Process-wide shared cache keyed by canonical cache directory path.
    pub(crate) struct PipelineCacheCoordinator {
        root: PathBuf,
        #[cfg(test)]
        disk_budget_bytes: u64,
        active_partitions: Mutex<HashMap<PartitionId, usize>>,
        partitions: Mutex<HashMap<PartitionId, Weak<PartitionCache>>>,
        queue: Arc<WriterQueue>,
        writer: Mutex<Option<std::thread::JoinHandle<()>>>,
    }

    static SHARED_CACHES: LazyLock<Mutex<HashMap<PathBuf, Weak<PipelineCacheCoordinator>>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));

    impl PipelineCacheCoordinator {
        pub(crate) fn open(directory: &Path) -> Arc<Self> {
            Self::open_with_budgets(
                directory,
                DEFAULT_PENDING_WRITE_BUDGET_BYTES,
                DEFAULT_DISK_BUDGET_BYTES,
            )
        }

        fn open_with_budgets(
            directory: &Path,
            pending_write_budget: usize,
            disk_budget_bytes: u64,
        ) -> Arc<Self> {
            let key = canonical_directory_key(directory);
            let mut table = lock(&SHARED_CACHES);
            table.retain(|_, weak| weak.strong_count() > 0);
            if let Some(existing) = table.get(&key).and_then(Weak::upgrade) {
                return existing;
            }
            let queue = Arc::new(WriterQueue {
                state: Mutex::new(PendingWrites::new(pending_write_budget)),
                wake: Condvar::new(),
                drained: Condvar::new(),
            });
            let shared = Arc::new(Self {
                root: key.clone(),
                #[cfg(test)]
                disk_budget_bytes,
                active_partitions: Mutex::new(HashMap::new()),
                partitions: Mutex::new(HashMap::new()),
                queue: Arc::clone(&queue),
                writer: Mutex::new(None),
            });
            let weak_coord = Arc::downgrade(&shared);
            let root = key.clone();
            let handle = std::thread::Builder::new()
                .name("impasto-pipeline-cache".to_owned())
                .spawn(move || writer_loop(root, queue, weak_coord, disk_budget_bytes))
                .ok();
            *lock(&shared.writer) = handle;
            table.insert(key, Arc::downgrade(&shared));
            shared
        }

        pub(crate) fn open_partition(
            self: &Arc<Self>,
            id: PartitionId,
            memory_budget_bytes: usize,
        ) -> Arc<PartitionCache> {
            {
                let mut active = lock(&self.active_partitions);
                *active.entry(id.clone()).or_insert(0) += 1;
            }
            let mut partitions = lock(&self.partitions);
            partitions.retain(|_, weak| weak.strong_count() > 0);
            if let Some(existing) = partitions.get(&id).and_then(Weak::upgrade) {
                return existing;
            }
            let dir = self.root.join(id.dir_name());
            let preload_dir = dir.clone();
            let partition = Arc::new(PartitionCache {
                shared: Arc::clone(self),
                id: id.clone(),
                dir,
                memory: Mutex::new(MemoryCache::new(memory_budget_bytes)),
                preload_done: AtomicBool::new(false),
                preload_cancel: AtomicBool::new(false),
                preload_thread: Mutex::new(None),
                stats: Mutex::new(PipelineCacheStats::default()),
            });
            partitions.insert(id, Arc::downgrade(&partition));
            drop(partitions);

            // Preload existing partition entries into RAM off the render thread using a Weak
            // reference so dropping the partition cancels and joins the preload thread cleanly.
            let weak_partition = Arc::downgrade(&partition);
            let handle = std::thread::Builder::new()
                .name("impasto-pcache-preload".to_owned())
                .spawn(move || PartitionCache::run_preload(weak_partition, preload_dir))
                .ok();
            *lock(&partition.preload_thread) = handle;
            partition
        }

        fn release_lease(&self, id: &PartitionId) {
            let mut active = lock(&self.active_partitions);
            if let Some(count) = active.get_mut(id) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    active.remove(id);
                }
            }
        }

        fn is_partition_active(&self, dir_name: &str) -> bool {
            lock(&self.active_partitions)
                .keys()
                .any(|id| id.dir_name() == dir_name)
        }

        fn enqueue_write(
            &self,
            partition: PartitionId,
            key_hash: KeyHash,
            key: Arc<[u8]>,
            value: Arc<[u8]>,
        ) -> bool {
            let mut state = lock(&self.queue.state);
            let ok = state.enqueue(partition, key_hash, key, value);
            if ok {
                self.queue.wake.notify_one();
            }
            ok
        }

        /// Blocks until all queued disk writes have completed (used by clean shutdown and tests).
        pub(crate) fn flush_writes(&self) {
            let mut state = lock(&self.queue.state);
            while !state.jobs.is_empty() || state.in_flight {
                if state.closed {
                    break;
                }
                state = self
                    .queue
                    .drained
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner);
            }
        }

        #[cfg(test)]
        fn prune_disk_now(&self) {
            prune_disk(&self.root, Some(self), self.disk_budget_bytes);
        }
    }

    impl Drop for PipelineCacheCoordinator {
        fn drop(&mut self) {
            {
                let mut state = lock(&self.queue.state);
                state.closed = true;
                self.queue.wake.notify_all();
                self.queue.drained.notify_all();
            }
            if let Some(handle) = lock(&self.writer).take() {
                let _ = handle.join();
            }
        }
    }

    fn writer_loop(
        root: PathBuf,
        queue: Arc<WriterQueue>,
        shared: Weak<PipelineCacheCoordinator>,
        disk_budget_bytes: u64,
    ) {
        cleanup_stale_temp_files(&root);
        let mut writes_since_prune: u32 = 0;
        loop {
            let next = {
                let mut state = lock(&queue.state);
                loop {
                    if let Some(job) = state.pop() {
                        break Some(job);
                    }
                    if state.closed {
                        break None;
                    }
                    state = queue
                        .wake
                        .wait(state)
                        .unwrap_or_else(PoisonError::into_inner);
                }
            };
            let Some((write_key, job)) = next else {
                break;
            };
            if let Some(encoded) = encode_entry(&job.key, &job.value) {
                let dir = root.join(write_key.partition.dir_name());
                let filename = key_filename(&write_key.key_hash);
                if let Err(err) = write_atomic_file(&dir, &filename, &encoded) {
                    tracing::debug!(target: "impasto::gpu", %err, "pipeline cache write skipped");
                } else {
                    writes_since_prune = writes_since_prune.saturating_add(1);
                    if writes_since_prune >= 16 {
                        writes_since_prune = 0;
                        let shared = shared.upgrade();
                        prune_disk(&root, shared.as_deref(), disk_budget_bytes);
                    }
                }
            }
            let mut state = lock(&queue.state);
            state.in_flight = false;
            if state.jobs.is_empty() {
                queue.drained.notify_all();
            }
        }
        let shared = shared.upgrade();
        prune_disk(&root, shared.as_deref(), disk_budget_bytes);
    }

    fn cleanup_stale_temp_files(root: &Path) {
        let Ok(entries) = fs::read_dir(root) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if let Ok(sub) = fs::read_dir(&path) {
                    for item in sub.flatten() {
                        if item
                            .file_name()
                            .to_str()
                            .is_some_and(|name| name.starts_with(".tmp."))
                        {
                            let _ = fs::remove_file(item.path());
                        }
                    }
                }
            } else if entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with(".tmp."))
            {
                let _ = fs::remove_file(path);
            }
        }
    }

    fn prune_disk(root: &Path, shared: Option<&PipelineCacheCoordinator>, budget_bytes: u64) {
        let Ok(entries) = fs::read_dir(root) else {
            return;
        };
        let mut files: Vec<(PathBuf, u64, SystemTime, bool)> = Vec::new();
        let mut total_bytes: u64 = 0;

        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let dir_name = entry.file_name().to_string_lossy().into_owned();
            let active = shared.is_some_and(|c| c.is_partition_active(&dir_name));
            let Ok(sub) = fs::read_dir(&path) else {
                continue;
            };
            for item in sub.flatten() {
                let file_path = item.path();
                if !file_path.is_file() {
                    continue;
                }
                if file_path.extension().and_then(|e| e.to_str()) != Some("impc") {
                    continue;
                }
                let Ok(meta) = item.metadata() else {
                    continue;
                };
                let len = meta.len();
                let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                total_bytes = total_bytes.saturating_add(len);
                files.push((file_path, len, modified, active));
            }
        }

        if total_bytes <= budget_bytes {
            return;
        }
        // Evict inactive-partition files first (oldest first), then oldest active-partition files.
        files.sort_by_key(|(_, _, modified, active)| (*active, *modified));
        for (file_path, len, _, _) in files {
            if total_bytes <= budget_bytes {
                break;
            }
            if fs::remove_file(&file_path).is_ok() {
                total_bytes = total_bytes.saturating_sub(len);
                if let Some(parent) = file_path.parent()
                    && fs::read_dir(parent)
                        .ok()
                        .is_some_and(|mut it| it.next().is_none())
                {
                    let _ = fs::remove_dir(parent);
                }
            }
        }
    }

    /// Partition-scoped in-memory + disk cache bound to one GPU/driver/OS fingerprint.
    pub(crate) struct PartitionCache {
        shared: Arc<PipelineCacheCoordinator>,
        id: PartitionId,
        dir: PathBuf,
        memory: Mutex<MemoryCache>,
        preload_done: AtomicBool,
        preload_cancel: AtomicBool,
        preload_thread: Mutex<Option<std::thread::JoinHandle<()>>>,
        stats: Mutex<PipelineCacheStats>,
    }

    impl PartitionCache {
        fn run_preload(weak: Weak<Self>, dir: PathBuf) {
            let Ok(entries) = fs::read_dir(&dir) else {
                if let Some(this) = weak.upgrade() {
                    this.preload_done.store(true, Ordering::Release);
                    lock(&this.stats).preload_finished = true;
                }
                return;
            };
            for entry in entries.flatten() {
                let Some(this) = weak.upgrade() else {
                    return;
                };
                if this.preload_cancel.load(Ordering::Acquire) {
                    this.preload_done.store(true, Ordering::Release);
                    lock(&this.stats).preload_finished = true;
                    return;
                }
                drop(this);
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) != Some("impc") {
                    continue;
                }
                let Ok(meta) = entry.metadata() else {
                    continue;
                };
                if meta.len() > (MAX_ENTRY_BYTES + ENTRY_HEADER_BYTES) as u64 {
                    let _ = fs::remove_file(&path);
                    if let Some(this) = weak.upgrade() {
                        lock(&this.stats).corrupt_entries += 1;
                    }
                    continue;
                }
                let Ok(bytes) = fs::read(&path) else {
                    continue;
                };
                match decode_entry(&bytes) {
                    DecodeResult::Ok { key, value } => {
                        let Some(this) = weak.upgrade() else {
                            return;
                        };
                        let key_hash = hash_key(&key);
                        // Never overwrite newer entries written in this session.
                        lock(&this.memory).insert(key_hash, Arc::from(key), value, false, true);
                    }
                    DecodeResult::Corrupt => {
                        let _ = fs::remove_file(&path);
                        if let Some(this) = weak.upgrade() {
                            lock(&this.stats).corrupt_entries += 1;
                        }
                    }
                }
            }
            if let Some(this) = weak.upgrade() {
                this.preload_done.store(true, Ordering::Release);
                lock(&this.stats).preload_finished = true;
            }
        }

        pub(crate) fn load(&self, key: &[u8]) -> Option<Arc<[u8]>> {
            if key.is_empty() {
                return None;
            }
            let key_hash = hash_key(key);
            {
                let mut stats = lock(&self.stats);
                stats.loads = stats.loads.saturating_add(1);
            }
            if let Some((hit, from_disk)) = lock(&self.memory).get(&key_hash, key) {
                let mut stats = lock(&self.stats);
                stats.hits = stats.hits.saturating_add(1);
                if from_disk {
                    stats.disk_hits = stats.disk_hits.saturating_add(1);
                }
                return Some(hit);
            }
            // Once background preload has finished, every persisted entry is already in RAM;
            // never block the render thread on synchronous `fs::read` for cold shader misses.
            if self.preload_done.load(Ordering::Acquire) {
                return None;
            }
            // Preload is still running: read the single file directly so first-demand
            // Vulkan pipeline cache load never misses due to preload timing.
            let path = self.dir.join(key_filename(&key_hash));
            let bytes = fs::read(&path).ok()?;
            match decode_entry(&bytes) {
                DecodeResult::Ok {
                    key: stored_key,
                    value,
                } if stored_key.as_slice() == key => {
                    lock(&self.memory).insert(
                        key_hash,
                        Arc::from(stored_key),
                        Arc::clone(&value),
                        false,
                        true,
                    );
                    let mut stats = lock(&self.stats);
                    stats.hits = stats.hits.saturating_add(1);
                    stats.disk_hits = stats.disk_hits.saturating_add(1);
                    Some(value)
                }
                DecodeResult::Ok { .. } => None,
                DecodeResult::Corrupt => {
                    let _ = fs::remove_file(&path);
                    lock(&self.stats).corrupt_entries += 1;
                    None
                }
            }
        }

        pub(crate) fn store(&self, key: &[u8], data: &[u8]) {
            if key.is_empty() || data.is_empty() || data.len() > MAX_ENTRY_BYTES {
                return;
            }
            let key_hash = hash_key(key);
            let key_arc: Arc<[u8]> = Arc::from(key);
            let val_arc: Arc<[u8]> = Arc::from(data);
            lock(&self.memory).insert(
                key_hash,
                Arc::clone(&key_arc),
                Arc::clone(&val_arc),
                true,
                false,
            );
            let queued = self
                .shared
                .enqueue_write(self.id.clone(), key_hash, key_arc, val_arc);
            let mut stats = lock(&self.stats);
            stats.stores = stats.stores.saturating_add(1);
            if !queued {
                stats.dropped_writes = stats.dropped_writes.saturating_add(1);
            }
        }

        pub(crate) fn stats(&self) -> PipelineCacheStats {
            *lock(&self.stats)
        }

        pub(crate) fn flush_writes(&self) {
            self.shared.flush_writes();
        }
    }

    impl Drop for PartitionCache {
        fn drop(&mut self) {
            self.preload_cancel.store(true, Ordering::Release);
            if let Some(handle) = lock(&self.preload_thread).take()
                && handle.thread().id() != std::thread::current().id()
            {
                let _ = handle.join();
            }
            self.shared.release_lease(&self.id);
        }
    }

    #[cfg(any(target_os = "ios", target_os = "macos", target_os = "android"))]
    #[expect(
        unsafe_code,
        reason = "FFI declarations for the C++ GrContextOptions::PersistentCache bridge"
    )]
    unsafe extern "C" {
        fn impasto_persistent_cache_new(
            ctx: *mut c_void,
            load_fn: unsafe extern "C" fn(
                *mut c_void,
                *const u8,
                usize,
                *mut *const u8,
                *mut usize,
                *mut *mut c_void,
            ) -> bool,
            release_fn: unsafe extern "C" fn(*mut c_void),
            store_fn: unsafe extern "C" fn(*mut c_void, *const u8, usize, *const u8, usize),
            drop_fn: unsafe extern "C" fn(*mut c_void),
        ) -> *mut c_void;

        fn impasto_persistent_cache_delete(cache: *mut c_void);
    }

    #[cfg(any(target_os = "ios", target_os = "macos", target_os = "android"))]
    #[expect(
        unsafe_code,
        reason = "C++ callback bridge invoking Rust PartitionCache::load and returning borrowed Arc<[u8]> with release callback"
    )]
    unsafe extern "C" fn cache_load_cb(
        ctx: *mut c_void,
        key_ptr: *const u8,
        key_len: usize,
        out_bytes_ptr: *mut *const u8,
        out_bytes_len: *mut usize,
        out_owner: *mut *mut c_void,
    ) -> bool {
        if ctx.is_null()
            || key_ptr.is_null()
            || key_len == 0
            || out_bytes_ptr.is_null()
            || out_bytes_len.is_null()
            || out_owner.is_null()
        {
            return false;
        }
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // SAFETY: `ctx` is an `Arc<PartitionCache>` raw pointer owned by `ImpastoPersistentCache`
            // until `cache_drop_cb` runs.
            let partition = unsafe { &*(ctx.cast::<PartitionCache>()) };
            // SAFETY: `key_ptr..key_len` is a valid non-null byte range borrowed from Skia's `SkData`.
            let key = unsafe { std::slice::from_raw_parts(key_ptr, key_len) };
            let value = partition.load(key)?;
            let ptr = value.as_ptr();
            let len = value.len();
            let boxed = Box::into_raw(Box::new(value));
            // SAFETY: out pointers were verified non-null by the caller guard above; `ptr..len`
            // points into the heap allocation owned by `Arc<[u8]>` inside `boxed` until
            // `cache_release_owner_cb` drops it.
            unsafe {
                *out_bytes_ptr = ptr;
                *out_bytes_len = len;
                *out_owner = boxed.cast::<c_void>();
            }
            Some(())
        }));
        matches!(result, Ok(Some(())))
    }

    #[cfg(any(target_os = "ios", target_os = "macos", target_os = "android"))]
    #[expect(
        unsafe_code,
        reason = "releasing boxed Arc<[u8]> owned by SkData::MakeWithProc"
    )]
    unsafe extern "C" fn cache_release_owner_cb(owner: *mut c_void) {
        if !owner.is_null() {
            // SAFETY: `owner` was created via `Box::into_raw(Box::new(Arc<[u8]>))` in `cache_load_cb`.
            let _ = unsafe { Box::from_raw(owner.cast::<Arc<[u8]>>()) };
        }
    }

    #[cfg(any(target_os = "ios", target_os = "macos", target_os = "android"))]
    #[expect(
        unsafe_code,
        reason = "C++ callback bridge invoking Rust PartitionCache::store"
    )]
    unsafe extern "C" fn cache_store_cb(
        ctx: *mut c_void,
        key_ptr: *const u8,
        key_len: usize,
        data_ptr: *const u8,
        data_len: usize,
    ) {
        if ctx.is_null() || key_ptr.is_null() || data_ptr.is_null() || key_len == 0 || data_len == 0
        {
            return;
        }
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // SAFETY: `ctx` stays alive until `cache_drop_cb` runs on C++ cache destruction.
            let partition = unsafe { &*(ctx.cast::<PartitionCache>()) };
            // SAFETY: `key_ptr..key_len` is a valid non-null byte range borrowed from Skia `SkData`.
            let key = unsafe { std::slice::from_raw_parts(key_ptr, key_len) };
            // SAFETY: `data_ptr..data_len` is a valid non-null byte range borrowed from Skia `SkData`.
            let data = unsafe { std::slice::from_raw_parts(data_ptr, data_len) };
            partition.store(key, data);
        }));
    }

    #[cfg(any(target_os = "ios", target_os = "macos", target_os = "android"))]
    #[expect(
        unsafe_code,
        reason = "releasing Arc<PartitionCache> owned by C++ ImpastoPersistentCache on delete"
    )]
    unsafe extern "C" fn cache_drop_cb(ctx: *mut c_void) {
        if !ctx.is_null() {
            // SAFETY: `ctx` was created via `Arc::into_raw` in `PersistentCacheHandle::open`.
            let _ = unsafe { Arc::from_raw(ctx.cast::<PartitionCache>()) };
        }
    }

    /// Owned handle to a C++ `GrContextOptions::PersistentCache` instance.
    ///
    /// MUST be dropped AFTER the `skia_safe::gpu::DirectContext` that references it.
    #[cfg(any(target_os = "ios", target_os = "macos", target_os = "android"))]
    pub(crate) struct PersistentCacheHandle {
        raw: NonNull<c_void>,
        partition: Arc<PartitionCache>,
    }

    #[cfg(any(target_os = "ios", target_os = "macos", target_os = "android"))]
    impl PersistentCacheHandle {
        pub(crate) fn open(directory: &Path, backend: &str, fingerprint: &str) -> Option<Self> {
            let shared = PipelineCacheCoordinator::open(directory);
            let partition_id = PartitionId::compute(backend, fingerprint);
            let partition = shared.open_partition(partition_id, DEFAULT_MEMORY_BUDGET_BYTES);
            let ctx_ptr = Arc::into_raw(Arc::clone(&partition))
                .cast_mut()
                .cast::<c_void>();
            #[expect(
                unsafe_code,
                reason = "allocates C++ ImpastoPersistentCache holding Arc<PartitionCache> raw pointer"
            )]
            // SAFETY: `ctx_ptr` owns one Arc reference released in `cache_drop_cb` upon delete.
            let raw = unsafe {
                impasto_persistent_cache_new(
                    ctx_ptr,
                    cache_load_cb,
                    cache_release_owner_cb,
                    cache_store_cb,
                    cache_drop_cb,
                )
            };
            let Some(raw) = NonNull::new(raw) else {
                #[expect(unsafe_code, reason = "reclaim Arc reference if C++ allocation failed")]
                // SAFETY: `ctx_ptr` was not adopted because allocation returned null.
                let _ = unsafe { Arc::from_raw(ctx_ptr.cast::<PartitionCache>()) };
                return None;
            };
            Some(Self { raw, partition })
        }

        pub(crate) fn attach_to(&self, options: &mut ContextOptions) {
            // Uses skia-safe's public `NativeTransmutableWrapper` to set the named bindgen field
            // without hardcoding struct offsets.
            options.inner_mut().fPersistentCache = self.raw.as_ptr().cast();
        }

        pub(crate) fn stats(&self) -> PipelineCacheStats {
            self.partition.stats()
        }

        pub(crate) fn flush_writes(&self) {
            self.partition.flush_writes();
        }
    }

    #[cfg(any(target_os = "ios", target_os = "macos", target_os = "android"))]
    impl Drop for PersistentCacheHandle {
        fn drop(&mut self) {
            #[expect(
                unsafe_code,
                reason = "deletes owned C++ ImpastoPersistentCache after DirectContext has been dropped"
            )]
            // SAFETY: `self.raw` was allocated by `impasto_persistent_cache_new` and the referencing
            // `DirectContext` is guaranteed already dropped by struct field declaration order.
            unsafe {
                impasto_persistent_cache_delete(self.raw.as_ptr());
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn temp_cache_dir(label: &str) -> PathBuf {
            let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "impasto-pcache-test-{label}-{}-{seq}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&dir);
            dir
        }

        #[test]
        fn corrupt_and_truncated_entries_degrade_to_miss_and_unlink() {
            let dir = temp_cache_dir("corrupt");
            let shared = PipelineCacheCoordinator::open(&dir);
            let pid = PartitionId::compute("test", "fp-corrupt");
            let part = shared.open_partition(pid, 1024 * 1024);

            // Wait for initial background preload to exit before simulating a pre-preload direct load.
            if let Some(handle) = lock(&part.preload_thread).take() {
                let _ = handle.join();
            }
            part.preload_done.store(false, Ordering::Release);
            let key = b"shader-key-1";
            let key_hash = hash_key(key);
            let path = part.dir.join(key_filename(&key_hash));
            let _ = fs::create_dir_all(&part.dir);
            let _ = fs::write(&path, b"IMPCtruncated");
            assert!(part.load(key).is_none());
            assert!(!path.exists(), "corrupt cache entry must be unlinked");
            assert!(part.stats().corrupt_entries >= 1);

            // Tampered payload fails blake3 verification.
            let Some(mut encoded) = encode_entry(key, b"valid-payload") else {
                panic!("encode_entry failed");
            };
            let last = encoded.len() - 1;
            encoded[last] ^= 0xFF;
            let _ = fs::write(&path, &encoded);
            assert!(part.load(key).is_none());
            assert!(!path.exists());

            drop(part);
            drop(shared);
            let _ = fs::remove_dir_all(&dir);
        }

        #[test]
        fn post_preload_cold_miss_skips_synchronous_disk_read_and_drop_joins_preload_thread() {
            let dir = temp_cache_dir("post-preload");
            let shared = PipelineCacheCoordinator::open(&dir);
            let pid = PartitionId::compute("mtl", "gpu-preload");
            let part = shared.open_partition(pid, 1024 * 1024);

            // Wait for background preload to finish.
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
            while !part.preload_done.load(Ordering::Acquire) && std::time::Instant::now() < deadline
            {
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            assert!(part.preload_done.load(Ordering::Acquire));

            // Write a valid entry to disk AFTER preload completed: load() must NOT perform
            // synchronous fs::read once preload_done == true.
            let late_key = b"late-disk-only-key";
            let late_hash = hash_key(late_key);
            let late_path = part.dir.join(key_filename(&late_hash));
            let _ = fs::create_dir_all(&part.dir);
            let Some(encoded) = encode_entry(late_key, b"late-payload") else {
                panic!("encode_entry failed");
            };
            fs::write(&late_path, &encoded).expect("write late disk entry");
            assert!(
                part.load(late_key).is_none(),
                "post-preload load must skip synchronous fs::read on RAM miss"
            );
            assert_eq!(part.stats().disk_hits, 0);

            // Dropping PartitionCache cancels and joins the preload thread cleanly.
            assert!(lock(&part.preload_thread).is_some());
            drop(part);
            drop(shared);
            let _ = fs::remove_dir_all(&dir);
        }

        #[test]
        fn memory_lru_enforces_byte_budget_and_partition_isolation() {
            let dir = temp_cache_dir("lru");
            let shared = PipelineCacheCoordinator::open(&dir);
            let p1 = shared.open_partition(PartitionId::compute("mtl", "gpu-a"), 64);
            let p2 = shared.open_partition(PartitionId::compute("mtl", "gpu-b"), 64);

            p1.store(b"k1", &[1u8; 32]);
            p1.store(b"k2", &[2u8; 32]);
            // Same key in different partition must not collide in memory or on disk.
            assert!(p2.load(b"k1").is_none());
            // k3 evicts oldest entry in RAM (budget 64 bytes).
            p1.store(b"k3", &[3u8; 32]);
            assert!(lock(&p1.memory).bytes <= 64);
            p1.flush_writes();

            drop(p1);
            drop(p2);
            drop(shared);
            let _ = fs::remove_dir_all(&dir);
        }

        #[test]
        fn active_partition_lease_protects_live_window_from_pruning() {
            let dir = temp_cache_dir("lease");
            // Tiny 120-byte disk budget to force pruning.
            let shared = PipelineCacheCoordinator::open_with_budgets(&dir, 4096, 120);
            let active_id = PartitionId::compute("mtl", "active-gpu");
            let stale_id = PartitionId::compute("mtl", "stale-gpu");

            let stale = shared.open_partition(stale_id, 4096);
            stale.store(b"stale-k", &[9u8; 64]);
            stale.flush_writes();
            drop(stale); // Lease released.

            let active = shared.open_partition(active_id, 4096);
            active.store(b"active-k", &[7u8; 64]);
            active.flush_writes();

            shared.prune_disk_now();
            // Active partition entry must survive; inactive stale entry should be pruned first.
            let active_file = active.dir.join(key_filename(&hash_key(b"active-k")));
            assert!(active_file.exists());

            drop(active);
            drop(shared);
            let _ = fs::remove_dir_all(&dir);
        }

        #[test]
        fn write_queue_coalesces_duplicates_and_enforces_byte_budget() {
            let mut q = PendingWrites::new(100);
            let pid = PartitionId::compute("vk", "gpu");
            let k1 = hash_key(b"k1");
            let k2 = hash_key(b"k2");
            assert!(q.enqueue(
                pid.clone(),
                k1,
                Arc::from(&b"k1"[..]),
                Arc::from(&[1u8; 40][..])
            ));
            // Coalescing overwrite for k1 must succeed without doubling pending_bytes.
            assert!(q.enqueue(
                pid.clone(),
                k1,
                Arc::from(&b"k1"[..]),
                Arc::from(&[2u8; 50][..])
            ));
            assert_eq!(q.pending_bytes, 52);
            // Oversized new write exceeding 100-byte pending budget is rejected cleanly.
            assert!(!q.enqueue(pid, k2, Arc::from(&b"k2"[..]), Arc::from(&[3u8; 60][..])));
            let Some((_, job)) = q.pop() else {
                panic!("expected coalesced job");
            };
            assert_eq!(job.value.as_ref(), &[2u8; 50]);
            assert!(q.pop().is_none());
        }
    }
}
