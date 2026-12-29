use std::fs::{self, File};
use std::io::{BufReader, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, Weak};
use std::time::Duration;

use base64::Engine as _;
use cookie_store::CookieStore;
use impasto::{CanonicalPathRegistry, ImpastoType, Lifecycle, PluginContext, Subscription};
use impasto_file_system::{Scope, resolve_path};
use sha2::{Digest as _, Sha256};
use url::Url;

use crate::HttpError;

#[derive(ImpastoType)]
pub(crate) struct ClientOptions {
    pub(crate) cookie_jar: Option<CookieOptions>,
    pub(crate) proxy: Option<ProxyOptions>,
    pub(crate) pins: Option<Vec<(String, Vec<String>)>>,
}

#[derive(ImpastoType)]
pub(crate) struct ProxyOptions {
    pub(crate) url: String,
    pub(crate) bypass: Option<Vec<String>>,
}

#[derive(ImpastoType)]
pub(crate) struct CookieOptions {
    mode: String,
    name: Option<String>,
}

#[derive(ImpastoType)]
pub(crate) struct CookieEntry {
    name: String,
    value: String,
    domain: String,
    path: String,
    expires_at_ms: Option<f64>,
    http_only: bool,
    secure: bool,
}

enum JarSlot {
    Opening,
    Open(Weak<CookieJar>),
    Closing,
}

struct CookieJarRegistry {
    entries: CanonicalPathRegistry<JarSlot>,
    changed: Condvar,
}

impl CookieJarRegistry {
    const fn new() -> Self {
        Self {
            entries: CanonicalPathRegistry::new(),
            changed: Condvar::new(),
        }
    }
}

static JARS: OnceLock<CookieJarRegistry> = OnceLock::new();
static FLUSHER: OnceLock<CookieFlusher> = OnceLock::new();

struct CookieFlusher {
    queue: Arc<(Mutex<Vec<Weak<CookieJar>>>, Condvar)>,
}

impl CookieFlusher {
    fn global() -> &'static Self {
        FLUSHER.get_or_init(|| {
            let queue = Arc::new((Mutex::new(Vec::<Weak<CookieJar>>::new()), Condvar::new()));
            let worker_queue = Arc::clone(&queue);
            let _ = std::thread::Builder::new()
                .name("impasto-http-cookies".into())
                .spawn(move || {
                    impasto::thread::apply_thread_role(impasto::thread::ThreadRole::Background);
                    loop {
                        let batch = {
                            let mut pending = worker_queue
                                .0
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            while pending.is_empty() {
                                pending = worker_queue
                                    .1
                                    .wait(pending)
                                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                            }
                            drop(pending);
                            std::thread::sleep(Duration::from_millis(250));
                            let mut pending = worker_queue
                                .0
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            std::mem::take(&mut *pending)
                        };
                        for weak in batch {
                            if let Some(jar) = weak.upgrade() {
                                jar.flush_sync();
                            }
                        }
                    }
                });
            Self { queue }
        })
    }

    fn schedule(&self, jar: Weak<CookieJar>) {
        let mut pending = self
            .queue
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !pending.iter().any(|existing| existing.ptr_eq(&jar)) {
            pending.push(jar);
            self.queue.1.notify_one();
        }
    }
}

pub(crate) struct CookieJar {
    store: Mutex<CookieStore>,
    persistence: Option<Persistence>,
}

struct Persistence {
    key: PathBuf,
    path: PathBuf,
    dirty: AtomicBool,
    flush_lock: Mutex<()>,
    owner: Weak<CookieJar>,
    #[cfg(test)]
    pre_write_hook: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

struct JarOpenGuard<'a> {
    registry: &'a CookieJarRegistry,
    key: PathBuf,
    armed: bool,
}

impl Drop for JarOpenGuard<'_> {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let mut map = self
            .registry
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if matches!(map.get(&self.key), Some(JarSlot::Opening)) {
            map.remove(&self.key);
        }
        self.registry.changed.notify_all();
    }
}

struct JarCloseGuard<'a> {
    registry: &'a CookieJarRegistry,
    key: PathBuf,
}

impl Drop for JarCloseGuard<'_> {
    fn drop(&mut self) {
        let mut map = self
            .registry
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if matches!(
            map.get(&self.key),
            Some(JarSlot::Closing) | Some(JarSlot::Open(_))
        ) {
            if let Some(JarSlot::Open(weak)) = map.get(&self.key)
                && weak.strong_count() > 0
            {
                // A fresh open handle owns this slot; leave it intact.
            } else {
                map.remove(&self.key);
            }
        }
        self.registry.changed.notify_all();
    }
}

fn canonical_cookie_key(path: &Path) -> Result<PathBuf, HttpError> {
    impasto::canonicalize_target(path)
        .map_err(|_| error("io", "Cookie Jar directory is unavailable"))
}

impl CookieJar {
    pub(crate) fn new(
        ctx: &PluginContext,
        options: CookieOptions,
    ) -> Result<(Arc<Self>, Option<Subscription>), HttpError> {
        if options.mode == "memory" {
            return Ok((
                Arc::new(Self {
                    store: Mutex::default(),
                    persistence: None,
                }),
                None,
            ));
        }
        if options.mode != "persistent" {
            return Err(invalid("Invalid Cookie Jar mode"));
        }
        let name = options.name.as_deref().unwrap_or("default");
        if name.is_empty()
            || name.len() > 64
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return Err(invalid("Invalid Cookie Jar name"));
        }
        let path = resolve_path(
            ctx,
            Scope::ApplicationSupport,
            &format!("impasto-http/cookies/{name}.json"),
        )
        .map_err(|_| error("outside-scope", "Cookie Jar path is outside its scope"))?;
        let jar = Self::persistent(path)?;
        let weak_jar = Arc::downgrade(&jar);
        let subscription = ctx.on_lifecycle(move |lifecycle| {
            if matches!(
                lifecycle,
                Lifecycle::Hidden | Lifecycle::Paused | Lifecycle::Detached
            ) && let Some(jar) = weak_jar.upgrade()
            {
                jar.flush_sync();
            }
        });
        Ok((jar, Some(subscription)))
    }

    fn persistent(path: PathBuf) -> Result<Arc<Self>, HttpError> {
        let root = path
            .parent()
            .ok_or_else(|| error("io", "Cookie Jar directory is unavailable"))?;
        fs::create_dir_all(root).map_err(|_| error("io", "Cookie Jar directory is unavailable"))?;
        let key = canonical_cookie_key(&path)?;
        let registry = JARS.get_or_init(CookieJarRegistry::new);
        {
            let mut jars = registry
                .entries
                .lock()
                .map_err(|_| error("io", "Cookie Jar registry is unavailable"))?;
            loop {
                match jars.get(&key) {
                    Some(JarSlot::Open(weak)) => {
                        if let Some(existing) = weak.upgrade() {
                            return Ok(existing);
                        }
                        // Last `Arc<CookieJar>` just dropped (`strong_count == 0`), so its
                        // `Drop::drop` is about to flush or is mid-flush. Wait for completion
                        // before loading from disk so we never read stale pre-flush contents.
                        jars = registry
                            .changed
                            .wait(jars)
                            .map_err(|_| error("io", "Cookie Jar registry is unavailable"))?;
                    }
                    Some(JarSlot::Opening | JarSlot::Closing) => {
                        jars = registry
                            .changed
                            .wait(jars)
                            .map_err(|_| error("io", "Cookie Jar registry is unavailable"))?;
                    }
                    None => {
                        jars.insert(key.clone(), JarSlot::Opening);
                        break;
                    }
                }
            }
        }
        let mut open_guard = JarOpenGuard {
            registry,
            key: key.clone(),
            armed: true,
        };
        let store = File::open(&path)
            .ok()
            .and_then(|file| cookie_store::serde::json::load(BufReader::new(file)).ok())
            .unwrap_or_default();
        let jar = Arc::new_cyclic(|owner| Self {
            store: Mutex::new(store),
            persistence: Some(Persistence {
                key: key.clone(),
                path,
                dirty: AtomicBool::new(false),
                flush_lock: Mutex::new(()),
                owner: Weak::clone(owner),
                #[cfg(test)]
                pre_write_hook: Mutex::new(None),
            }),
        });
        let mut jars = registry
            .entries
            .lock()
            .map_err(|_| error("io", "Cookie Jar registry is unavailable"))?;
        jars.insert(key, JarSlot::Open(Arc::downgrade(&jar)));
        open_guard.armed = false;
        drop(jars);
        registry.changed.notify_all();
        Ok(jar)
    }

    pub(crate) fn flush_sync(&self) {
        let Some(persistence) = &self.persistence else {
            return;
        };
        let _flush_guard = persistence
            .flush_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !persistence.dirty.swap(false, Ordering::AcqRel) {
            return;
        }
        let Some(snapshot) = self.snapshot() else {
            persistence.dirty.store(true, Ordering::Release);
            return;
        };
        #[cfg(test)]
        {
            let hook = persistence
                .pre_write_hook
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            if let Some(hook) = hook {
                hook();
            }
        }
        let wrote = persistence.path.parent().is_some_and(|directory| {
            tempfile::NamedTempFile::new_in(directory)
                .ok()
                .is_some_and(|mut file| {
                    file.write_all(&snapshot).is_ok()
                        && file.as_file().sync_all().is_ok()
                        && file.persist(&persistence.path).is_ok()
                })
        });
        if !wrote {
            persistence.dirty.store(true, Ordering::Release);
        }
    }

    fn snapshot(&self) -> Option<Vec<u8>> {
        let store = self.store.lock().ok()?;
        let mut bytes = Vec::new();
        cookie_store::serde::json::save(&store, &mut bytes).ok()?;
        Some(bytes)
    }

    pub(crate) fn value(&self, url: &str) -> Option<String> {
        let url = Url::parse(url).ok()?;
        let store = self.store.lock().ok()?;
        let result = store
            .get_request_values(&url)
            .map(|(name, value)| format!("{name}={value}"))
            .collect::<Vec<_>>()
            .join("; ");
        (!result.is_empty()).then_some(result)
    }

    pub(crate) fn update(&self, url: &str, fields: &[(String, String)]) {
        for (_, value) in fields
            .iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case("set-cookie"))
        {
            let _ = self.set(url, value);
        }
    }
    pub(crate) fn set(&self, url: &str, value: &str) -> Result<(), HttpError> {
        let url = Url::parse(url).map_err(|_| invalid("Invalid Cookie Jar URL"))?;
        let raw = cookie::Cookie::parse(value.to_owned()).map_err(|_| invalid("Invalid cookie"))?;
        self.store
            .lock()
            .map_err(|_| error("io", "Cookie Jar is unavailable"))?
            .store_response_cookies(std::iter::once(raw), &url);
        self.dirty();
        Ok(())
    }
    pub(crate) fn clear(&self) -> Result<(), HttpError> {
        self.store
            .lock()
            .map_err(|_| error("io", "Cookie Jar is unavailable"))?
            .clear();
        self.dirty();
        Ok(())
    }
    pub(crate) fn get(&self, url: &str) -> Result<Vec<CookieEntry>, HttpError> {
        let url = Url::parse(url).map_err(|_| invalid("Invalid Cookie Jar URL"))?;
        let store = self
            .store
            .lock()
            .map_err(|_| error("io", "Cookie Jar is unavailable"))?;
        Ok(store
            .matches(&url)
            .into_iter()
            .map(|cookie| CookieEntry {
                name: cookie.name().to_owned(),
                value: cookie.value().to_owned(),
                domain: cookie
                    .domain()
                    .unwrap_or(url.host_str().unwrap_or_default())
                    .to_owned(),
                path: cookie.path().unwrap_or("/").to_owned(),
                expires_at_ms: cookie
                    .expires_datetime()
                    .map(|time| time.unix_timestamp_nanos() as f64 / 1_000_000.0),
                http_only: cookie.http_only().unwrap_or(false),
                secure: cookie.secure().unwrap_or(false),
            })
            .collect())
    }
    fn dirty(&self) {
        if let Some(persistence) = &self.persistence {
            persistence.dirty.store(true, Ordering::Release);
            CookieFlusher::global().schedule(Weak::clone(&persistence.owner));
        }
    }
}

impl Drop for CookieJar {
    fn drop(&mut self) {
        let close_guard = self.persistence.as_ref().and_then(|persistence| {
            let registry = JARS.get()?;
            {
                let mut jars = registry
                    .entries
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if matches!(jars.get(&persistence.key), Some(JarSlot::Open(w)) if w.strong_count() == 0)
                {
                    jars.insert(persistence.key.clone(), JarSlot::Closing);
                }
            }
            Some(JarCloseGuard {
                registry,
                key: persistence.key.clone(),
            })
        });
        self.flush_sync();
        drop(close_guard);
    }
}

#[derive(Debug, Default)]
pub(crate) struct Pins(Vec<(String, Vec<[u8; 32]>)>);

impl Pins {
    pub(crate) fn new(pins: Vec<(String, Vec<String>)>) -> Result<Self, HttpError> {
        pins.into_iter()
            .map(|(host, values)| {
                let normalized = impasto::network::strip_ipv6_brackets(&host);
                let is_ip = normalized.parse::<std::net::IpAddr>().is_ok();
                let name = normalized.strip_prefix("*.").unwrap_or(normalized);
                if values.is_empty()
                    || (!is_ip
                        && (name.is_empty()
                            || name.contains('*')
                            || !name
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))))
                {
                    return Err(invalid("Invalid certificate pin host"));
                }
                let hashes = values
                    .into_iter()
                    .map(|value| {
                        use base64::engine::general_purpose::STANDARD;
                        value
                            .strip_prefix("sha256/")
                            .and_then(|value| STANDARD.decode(value).ok())
                            .and_then(|bytes| bytes.try_into().ok())
                            .ok_or_else(|| invalid("Invalid certificate pin"))
                    })
                    .collect::<Result<_, _>>()?;
                Ok((normalized.to_ascii_lowercase(), hashes))
            })
            .collect::<Result<Vec<_>, _>>()
            .map(Self)
    }
    pub(crate) fn required(&self, host: &str) -> bool {
        self.0.iter().any(|(rule, _)| host_match(rule, host))
    }
    pub(crate) fn verify_spki_ders<'a>(
        &self,
        host: &str,
        spki_ders: impl Iterator<Item = &'a [u8]>,
    ) -> bool {
        if !self.required(host) {
            return true;
        }
        spki_ders
            .map(|spki| <[u8; 32]>::from(Sha256::digest(spki)))
            .any(|digest| {
                self.0
                    .iter()
                    .any(|(rule, pins)| host_match(rule, host) && pins.contains(&digest))
            })
    }
}
fn host_match(rule: &str, host: &str) -> bool {
    let host = impasto::network::strip_ipv6_brackets(host).to_ascii_lowercase();
    if let Some(suffix) = rule.strip_prefix('*') {
        return host
            .strip_suffix(suffix)
            .is_some_and(|label| !label.is_empty() && !label.contains('.'));
    }
    rule == host
}

fn invalid(message: &'static str) -> HttpError {
    error("bad-url", message)
}
pub(crate) fn error(code: &'static str, message: &'static str) -> HttpError {
    HttpError {
        code,
        message: message.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persistent_cookie_namespace_is_shared_across_clients() -> Result<(), HttpError> {
        let directory =
            tempfile::tempdir().map_err(|_| error("io", "Could not create test directory"))?;
        let path = directory.path().join("profile.json");
        let first = CookieJar::persistent(path.clone())?;
        let second = CookieJar::persistent(path.clone())?;
        assert!(Arc::ptr_eq(&first, &second));
        let url = "https://example.test/notes";
        first.set(url, "first=1; Path=/; Max-Age=300; Secure")?;
        second.set(url, "second=2; Path=/; Max-Age=300")?;
        drop(first);
        drop(second);
        let reopened = CookieJar::persistent(path.clone())?;
        assert_eq!(reopened.get(url)?.len(), 2);
        assert_eq!(reopened.get("http://example.test/notes")?.len(), 1);
        assert!(
            path.exists(),
            "Drop must flush dirty cookies to disk synchronously"
        );
        Ok(())
    }

    #[test]
    fn rapid_write_and_flush_sync_persists_immediately() -> Result<(), HttpError> {
        let directory =
            tempfile::tempdir().map_err(|_| error("io", "Could not create test directory"))?;
        let path = directory.path().join("pause.json");
        let jar = CookieJar::persistent(path.clone())?;
        let url = "https://example.test/session";
        jar.set(url, "sid=abc123; Path=/; Max-Age=600; Secure")?;
        // Simulate Hidden/Paused lifecycle flush without waiting for debounce timer.
        jar.flush_sync();
        assert!(path.exists());
        let contents = fs::read_to_string(&path).map_err(|_| error("io", "read failed"))?;
        assert!(contents.contains("sid") && contents.contains("abc123"));
        drop(jar);

        let reopened = CookieJar::persistent(path)?;
        assert_eq!(reopened.get(url)?.len(), 1);
        Ok(())
    }

    #[test]
    fn reopening_persistent_cookie_jar_waits_for_concurrent_drop_flush() -> Result<(), HttpError> {
        use std::sync::Barrier;

        let directory =
            tempfile::tempdir().map_err(|_| error("io", "Could not create test directory"))?;
        let path = directory.path().join("closing-race.json");
        let url = "https://example.test/account";

        let first = CookieJar::persistent(path.clone())?;
        first.set(url, "first=1; Path=/; Max-Age=600; Secure")?;

        let entered_flush = Arc::new(Barrier::new(2));
        let release_flush = Arc::new(Barrier::new(2));
        if let Some(persistence) = &first.persistence {
            let entered = Arc::clone(&entered_flush);
            let release = Arc::clone(&release_flush);
            *persistence.pre_write_hook.lock().unwrap() = Some(Arc::new(move || {
                entered.wait();
                release.wait();
            }));
        }

        // Drop the last reference on Thread A so `strong_count` hits 0 and `Drop` pauses mid-flush
        // before writing `first=1` to disk.
        let dropper = std::thread::spawn(move || {
            drop(first);
        });
        entered_flush.wait();
        assert!(
            !path.exists(),
            "cookie file must not exist yet while Drop flush is paused before write"
        );

        // Concurrently reopen from Thread B (another window): it must block until Thread A's
        // final flush completes rather than loading stale/empty disk state.
        let reopened_started = Arc::new(Barrier::new(2));
        let reopened_started_b = Arc::clone(&reopened_started);
        let reopened_done = Arc::new(AtomicBool::new(false));
        let reopened_done_b = Arc::clone(&reopened_done);
        let path_b = path.clone();
        let opener = std::thread::spawn(move || -> Result<(), HttpError> {
            reopened_started_b.wait();
            let second = CookieJar::persistent(path_b)?;
            reopened_done_b.store(true, Ordering::Release);
            second.set(url, "second=2; Path=/; Max-Age=600; Secure")?;
            drop(second);
            Ok(())
        });

        reopened_started.wait();
        std::thread::sleep(Duration::from_millis(30));
        assert!(
            !reopened_done.load(Ordering::Acquire),
            "reopening must wait while the closing jar is still flushing to disk"
        );

        release_flush.wait();
        dropper.join().expect("dropper thread");
        opener.join().expect("opener thread")?;

        let verified = CookieJar::persistent(path)?;
        let entries = verified.get(url)?;
        let mut pairs: Vec<(String, String)> =
            entries.into_iter().map(|c| (c.name, c.value)).collect();
        pairs.sort();
        assert_eq!(
            pairs,
            vec![
                ("first".to_owned(), "1".to_owned()),
                ("second".to_owned(), "2".to_owned()),
            ]
        );
        Ok(())
    }
}
