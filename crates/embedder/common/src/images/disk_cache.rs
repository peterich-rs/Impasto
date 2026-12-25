//! App-private cache of explicitly cacheable, complete HTTP image bodies.

use std::{
    collections::HashMap,
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, LazyLock, Mutex, RwLock, Weak,
        atomic::{AtomicU64, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};

use super::IMAGE_BODY_LIMIT;

const BUDGET: u64 = 128 * 1024 * 1024;
const MAX_METADATA: usize = 4096;
const TRIM_EVERY_WRITES: u64 = 16;

#[derive(Default)]
struct TrimState {
    writes_since_trim: u64,
}

struct DirectoryLocks {
    /// Shared `read()` taken only around `File::open` and `clear_gen` + `persist`;
    /// exclusive `write()` taken only during `clear()`.
    barrier: RwLock<()>,
    /// Exact per-key weak async mutex map: distinct URLs never block each other across
    /// HTTP downloads, while identical URLs across windows coalesce.
    in_flight: Mutex<HashMap<String, Weak<tokio::sync::Mutex<()>>>>,
    /// Non-blocking `try_lock()` background trim serializer.
    trim_state: Mutex<TrimState>,
    clear_gen: AtomicU64,
}

impl DirectoryLocks {
    fn new() -> Self {
        Self {
            barrier: RwLock::new(()),
            in_flight: Mutex::new(HashMap::new()),
            trim_state: Mutex::new(TrimState::default()),
            clear_gen: AtomicU64::new(0),
        }
    }
}

static DIRECTORY_LOCKS: LazyLock<Mutex<HashMap<PathBuf, Weak<DirectoryLocks>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Canonicalizes a target directory even if the leaf directory does not exist yet,
/// resolving symlinks on the longest existing ancestor so distinct instances
/// targeting the same physical cache share one locks.
fn canonical_directory_key(directory: &Path) -> PathBuf {
    if let Ok(canonical) = directory.canonicalize() {
        return canonical;
    }
    let mut existing = directory;
    let mut tail = Vec::new();
    while !existing.exists() {
        let Some(name) = existing.file_name() else {
            break;
        };
        tail.push(name.to_os_string());
        let Some(parent) = existing.parent() else {
            break;
        };
        existing = parent;
    }
    let mut base = existing
        .canonicalize()
        .unwrap_or_else(|_| existing.to_path_buf());
    for part in tail.into_iter().rev() {
        base.push(part);
    }
    base
}

fn locks_for(directory: &Path) -> Arc<DirectoryLocks> {
    let key = canonical_directory_key(directory);
    let mut table = DIRECTORY_LOCKS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    table.retain(|_, weak| weak.strong_count() > 0);
    if let Some(existing) = table.get(&key).and_then(Weak::upgrade) {
        return existing;
    }
    let locks = Arc::new(DirectoryLocks::new());
    table.insert(key, Arc::downgrade(&locks));
    locks
}

#[derive(Clone)]
pub(crate) struct DiskImageCache {
    directory: PathBuf,
    locks: Arc<DirectoryLocks>,
}

#[derive(Clone)]
pub(super) struct CacheKey {
    name: String,
}

impl CacheKey {
    pub(super) fn new(url: &url::Url) -> Option<Self> {
        Self::with_scheme(url, false)
    }

    #[cfg(test)]
    pub(super) fn new_for_test(url: &url::Url) -> Option<Self> {
        Self::with_scheme(url, true)
    }

    fn with_scheme(url: &url::Url, allow_http: bool) -> Option<Self> {
        let scheme_ok = url.scheme() == "https" || (allow_http && url.scheme() == "http");
        if !scheme_ok
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
        {
            return None;
        }
        let hash = blake3::hash(url.as_str().as_bytes());
        Some(Self {
            name: format!("{}.image", hash.to_hex()),
        })
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Metadata {
    pub etag: Option<String>,
    pub lifetime_secs: u64,
    pub fresh_until_secs: u64,
    digest: String,
}

impl Metadata {
    pub(super) fn new(
        etag: Option<String>,
        lifetime_secs: u64,
        age_secs: u64,
        bytes: &[u8],
    ) -> Self {
        Self {
            etag,
            lifetime_secs,
            fresh_until_secs: now().saturating_add(lifetime_secs.saturating_sub(age_secs)),
            digest: blake3::hash(bytes).to_hex().to_string(),
        }
    }
}

pub(super) struct CachedImage {
    pub metadata: Metadata,
    pub bytes: Arc<[u8]>,
}

impl CachedImage {
    pub(super) fn fresh(&self) -> bool {
        now() < self.metadata.fresh_until_secs
    }
}

impl DiskImageCache {
    pub(crate) fn new(root: &Path) -> Self {
        let directory = root.join("impasto-images-v1");
        let locks = locks_for(&directory);
        Self { directory, locks }
    }

    pub(crate) fn generation(&self) -> u64 {
        self.locks.clear_gen.load(Ordering::Acquire)
    }

    pub(super) async fn fetch_guard(&self, key: &CacheKey) -> tokio::sync::OwnedMutexGuard<()> {
        let mutex = {
            let mut in_flight = self
                .locks
                .in_flight
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            in_flight.retain(|_, weak| weak.strong_count() > 0);
            if let Some(existing) = in_flight.get(&key.name).and_then(Weak::upgrade) {
                existing
            } else {
                let fresh = Arc::new(tokio::sync::Mutex::new(()));
                in_flight.insert(key.name.clone(), Arc::downgrade(&fresh));
                fresh
            }
        };
        mutex.lock_owned().await
    }

    pub(crate) async fn clear(&self) -> Result<(), String> {
        let cache = self.clone();
        tokio::task::spawn_blocking(move || -> io::Result<()> {
            let _guard = cache
                .locks
                .barrier
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            cache.locks.clear_gen.fetch_add(1, Ordering::AcqRel);
            if !cache.directory.exists() {
                return Ok(());
            }
            for entry in fs::read_dir(&cache.directory)? {
                let entry = entry?;
                let path = entry.path();
                if path.extension().and_then(|ext| ext.to_str()) == Some("image") {
                    let _ = fs::remove_file(path);
                }
            }
            Ok(())
        })
        .await
        .map_err(|err| err.to_string())?
        .map_err(|err| err.to_string())
    }

    pub(super) async fn lookup(&self, key: CacheKey) -> Option<CachedImage> {
        let cache = self.clone();
        tokio::task::spawn_blocking(move || {
            let path = cache.directory.join(key.name);
            let file = {
                let _guard = cache
                    .locks
                    .barrier
                    .read()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                File::open(&path)
            };
            let file = file.ok()?;
            match read_open_file(file) {
                Ok(entry) => Some(entry),
                Err(error) => {
                    if error.kind() == io::ErrorKind::InvalidData {
                        let _guard = cache
                            .locks
                            .barrier
                            .read()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        let _ = fs::remove_file(path);
                    }
                    None
                }
            }
        })
        .await
        .ok()
        .flatten()
    }

    #[cfg(test)]
    pub(super) async fn store(&self, key: CacheKey, entry: Option<(Metadata, Arc<[u8]>)>) {
        self.store_if_gen(key, self.generation(), entry).await;
    }

    pub(super) async fn store_if_gen(
        &self,
        key: CacheKey,
        expected_gen: u64,
        entry: Option<(Metadata, Arc<[u8]>)>,
    ) {
        let cache = self.clone();
        let _ = tokio::task::spawn_blocking(move || -> io::Result<()> {
            let path = cache.directory.join(key.name);
            let Some((metadata, bytes)) = entry else {
                let _guard = cache
                    .locks
                    .barrier
                    .read()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let _ = fs::remove_file(path);
                return Ok(());
            };
            if cache.locks.clear_gen.load(Ordering::Acquire) != expected_gen {
                return Ok(());
            }
            fs::create_dir_all(&cache.directory)?;
            let header = serde_json::to_vec(&metadata)?;
            if header.len() > MAX_METADATA {
                return Err(invalid());
            }
            let header_len = u32::try_from(header.len()).map_err(|_| invalid())?;
            let mut file = tempfile::NamedTempFile::new_in(&cache.directory)?;
            file.write_all(&header_len.to_le_bytes())?;
            file.write_all(&header)?;
            file.write_all(&bytes)?;
            file.as_file().sync_all()?;
            {
                let _guard = cache
                    .locks
                    .barrier
                    .read()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if cache.locks.clear_gen.load(Ordering::Acquire) != expected_gen {
                    return Ok(());
                }
                file.persist(path).map_err(|err| err.error)?;
            }
            if let Ok(mut trim_state) = cache.locks.trim_state.try_lock() {
                trim_state.writes_since_trim += 1;
                if trim_state.writes_since_trim >= TRIM_EVERY_WRITES
                    || bytes.len() as u64 > BUDGET / 8
                {
                    trim_state.writes_since_trim = 0;
                    let _ = trim(&cache.directory, BUDGET);
                }
            }
            Ok(())
        })
        .await;
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |value| value.as_secs())
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid cached image")
}

fn read_open_file(mut file: File) -> io::Result<CachedImage> {
    let mut length = [0u8; 4];
    file.read_exact(&mut length).map_err(|_| invalid())?;
    let length = u32::from_le_bytes(length) as usize;
    if length > MAX_METADATA {
        return Err(invalid());
    }
    let mut header = vec![0; length];
    file.read_exact(&mut header).map_err(|_| invalid())?;
    let metadata: Metadata = serde_json::from_slice(&header).map_err(|_| invalid())?;
    let mut bytes = Vec::new();
    (&mut file)
        .take(IMAGE_BODY_LIMIT as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.is_empty()
        || bytes.len() > IMAGE_BODY_LIMIT
        || !blake3::hash(&bytes).to_hex().as_str().eq(&metadata.digest)
    {
        return Err(invalid());
    }
    let _ = file.set_modified(SystemTime::now());
    Ok(CachedImage {
        metadata,
        bytes: bytes.into(),
    })
}

fn trim(directory: &Path, budget: u64) -> io::Result<()> {
    let mut entries: Vec<_> = fs::read_dir(directory)?
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let path = entry.path();
            if path.extension()?.to_str()? != "image" || !entry.file_type().ok()?.is_file() {
                return None;
            }
            let stat = entry.metadata().ok()?;
            Some((stat.modified().unwrap_or(UNIX_EPOCH), stat.len(), path))
        })
        .collect();
    let mut total = entries
        .iter()
        .map(|(_, length, _)| *length)
        .fold(0u64, u64::saturating_add);
    if total <= budget {
        return Ok(());
    }
    entries.sort_unstable();
    for (_, length, path) in entries {
        if total <= budget {
            break;
        }
        if fs::remove_file(path).is_ok() {
            total = total.saturating_sub(length);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn cache_entries_are_bounded_and_corruption_is_a_miss() {
        let dir = tempfile::tempdir().unwrap();
        let cache = DiskImageCache::new(dir.path());
        let url = url::Url::parse("https://example.test/image.png").unwrap();
        let key = CacheKey::new(&url).unwrap();
        let bytes: Arc<[u8]> = Arc::from([4, 8, 15, 16]);
        let metadata = Metadata::new(Some("\"image\"".to_owned()), 60, 0, &bytes);
        cache
            .store(key.clone(), Some((metadata, Arc::clone(&bytes))))
            .await;
        let loaded = cache.lookup(key.clone()).await.unwrap();
        assert!(loaded.fresh());
        assert_eq!(loaded.bytes, bytes);
        assert_eq!(loaded.metadata.etag.as_deref(), Some("\"image\""));
        fs::write(cache.directory.join(&key.name), [0xff]).unwrap();
        assert!(cache.lookup(key.clone()).await.is_none());
        assert!(!cache.directory.join(key.name).exists());
        assert!(CacheKey::new(&url.join("?signature=value").unwrap()).is_none());
    }

    #[tokio::test]
    async fn two_instances_sharing_a_directory_coordinate_clear_and_late_writeback() {
        let dir = tempfile::tempdir().unwrap();
        let first = DiskImageCache::new(dir.path());
        // Construct a second instance via an unnormalized path pointing to the same physical directory.
        let unnormalized = dir.path().join(".");
        let second = DiskImageCache::new(&unnormalized);
        assert!(Arc::ptr_eq(&first.locks, &second.locks));

        let url = url::Url::parse("https://example.test/shared.png").unwrap();
        let key = CacheKey::new(&url).unwrap();
        let bytes: Arc<[u8]> = Arc::from([1, 2, 3, 4]);
        let metadata = Metadata::new(Some("\"v1\"".to_owned()), 60, 0, &bytes);

        // Snapshot generation on `first`, then clear through `second` before `first` writes back.
        let expected_gen = first.generation();
        second.clear().await.unwrap();
        assert_eq!(first.generation(), expected_gen + 1);
        assert_eq!(second.generation(), expected_gen + 1);

        first
            .store_if_gen(
                key.clone(),
                expected_gen,
                Some((metadata.clone(), Arc::clone(&bytes))),
            )
            .await;
        assert!(
            second.lookup(key.clone()).await.is_none(),
            "stale write-back from sibling instance must be dropped after clear"
        );

        // A fresh write using the post-clear generation succeeds and is visible to both instances.
        let post_clear_gen = first.generation();
        first
            .store_if_gen(
                key.clone(),
                post_clear_gen,
                Some((metadata, Arc::clone(&bytes))),
            )
            .await;
        let loaded = second.lookup(key).await.expect("post-clear entry visible");
        assert_eq!(loaded.bytes, bytes);
    }

    #[tokio::test]
    async fn distinct_directories_have_independent_fetch_concurrency() {
        let dir_a = tempfile::tempdir().unwrap();
        let dir_b = tempfile::tempdir().unwrap();
        let cache_a = DiskImageCache::new(dir_a.path());
        let cache_b = DiskImageCache::new(dir_b.path());
        assert!(!Arc::ptr_eq(&cache_a.locks, &cache_b.locks));

        let url = url::Url::parse("https://example.test/same-stripe.png").unwrap();
        let key = CacheKey::new(&url).unwrap();

        // Holding the stripe fetch guard on `cache_a` must not block `cache_b` on the same URL stripe.
        let _guard_a = cache_a.fetch_guard(&key).await;
        let acquired_b = tokio::time::timeout(
            std::time::Duration::from_millis(200),
            cache_b.fetch_guard(&key),
        )
        .await;
        assert!(
            acquired_b.is_ok(),
            "distinct cache directories must not serialize on each other's fetch stripes"
        );
    }

    #[tokio::test]
    async fn distinct_urls_fetch_concurrently_while_identical_urls_coalesce_across_instances() {
        let dir = tempfile::tempdir().unwrap();
        let first = DiskImageCache::new(dir.path());
        let second = DiskImageCache::new(&dir.path().join("."));
        assert!(Arc::ptr_eq(&first.locks, &second.locks));

        // Acquire 64 distinct URLs simultaneously — previously 32 stripes would guarantee collisions.
        let mut guards = Vec::new();
        for i in 0..64 {
            let url = url::Url::parse(&format!("https://example.test/img-{i}.png")).unwrap();
            let key = CacheKey::new(&url).unwrap();
            let guard = tokio::time::timeout(
                std::time::Duration::from_millis(200),
                first.fetch_guard(&key),
            )
            .await
            .expect("distinct URLs must not block each other");
            guards.push(guard);
        }
        drop(guards);

        // Identical URL across two cache instances targeting the same physical directory coalesces.
        let same_url = url::Url::parse("https://example.test/coalesced.png").unwrap();
        let key = CacheKey::new(&same_url).unwrap();
        let guard1 = first.fetch_guard(&key).await;
        let blocked = tokio::time::timeout(
            std::time::Duration::from_millis(40),
            second.fetch_guard(&key),
        )
        .await;
        assert!(
            blocked.is_err(),
            "identical URL across sibling cache instances must coalesce on the same mutex"
        );
        drop(guard1);
        let unblocked = tokio::time::timeout(
            std::time::Duration::from_millis(200),
            second.fetch_guard(&key),
        )
        .await;
        assert!(unblocked.is_ok());
    }
}
