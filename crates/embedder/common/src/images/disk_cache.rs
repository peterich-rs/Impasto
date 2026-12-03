//! App-private cache of explicitly cacheable, complete HTTP image bodies.

use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};

use super::IMAGE_BODY_LIMIT;

const BUDGET: u64 = 128 * 1024 * 1024;
const MAX_METADATA: usize = 4096;
const LOCKS: usize = 32;
static IO: Mutex<()> = Mutex::new(());
static FETCH: [tokio::sync::Mutex<()>; LOCKS] =
    [const { tokio::sync::Mutex::const_new(()) }; LOCKS];

#[derive(Clone)]
pub(crate) struct DiskImageCache {
    directory: PathBuf,
    clear_gen: Arc<AtomicU64>,
}

#[derive(Clone)]
pub(super) struct CacheKey {
    name: String,
    stripe: usize,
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
            stripe: usize::from(hash.as_bytes()[0]) % LOCKS,
        })
    }

    pub(super) async fn fetch_guard(&self) -> tokio::sync::MutexGuard<'static, ()> {
        FETCH[self.stripe].lock().await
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
        Self {
            directory: root.join("impasto-images-v1"),
            clear_gen: Arc::new(AtomicU64::new(0)),
        }
    }

    pub(crate) fn generation(&self) -> u64 {
        self.clear_gen.load(Ordering::Acquire)
    }

    pub(crate) async fn clear(&self) -> Result<(), String> {
        let cache = self.clone();
        tokio::task::spawn_blocking(move || -> io::Result<()> {
            let _guard = IO
                .lock()
                .map_err(|_| io::Error::other("image cache lock"))?;
            cache.clear_gen.fetch_add(1, Ordering::AcqRel);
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
            let _guard = IO.lock().ok()?;
            let path = cache.directory.join(key.name);
            match read(&path) {
                Ok(entry) => Some(entry),
                Err(error) => {
                    if error.kind() == io::ErrorKind::InvalidData {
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
            let _guard = IO
                .lock()
                .map_err(|_| io::Error::other("image cache lock"))?;
            if entry.is_some() && cache.clear_gen.load(Ordering::Acquire) != expected_gen {
                return Ok(());
            }
            let path = cache.directory.join(key.name);
            let Some((metadata, bytes)) = entry else {
                let _ = fs::remove_file(path);
                return Ok(());
            };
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
            file.persist(path)?;
            trim(&cache.directory, BUDGET)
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

fn read(path: &Path) -> io::Result<CachedImage> {
    let mut file = File::open(path)?;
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
}
