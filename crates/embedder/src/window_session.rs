//! App data shared explicitly by independent windows or surfaces in one application session.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};

use crate::bridge::{PlatformCommand, Poster};
use crate::restoration::Restoration;

/// Identifies one connected participant in a [`WindowSession`] / [`SharedStateGroup`]
/// so writes can skip echoing notifications back to the originating endpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct StateEndpointId(pub u64);

impl StateEndpointId {
    pub fn fresh() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

struct ConnectedEndpoint {
    id: StateEndpointId,
    poster: Weak<Poster>,
}

/// Alias matching the multi-window target architecture (`SharedStateGroup`).
pub type SharedStateGroup = WindowSession;

#[derive(Clone)]
pub struct WindowSession {
    values: Restoration,
    revision: Arc<AtomicU64>,
    windows: Arc<Mutex<Vec<ConnectedEndpoint>>>,
}

impl crate::plugin::WindowState for WindowSession {
    fn get(&self, key: &str) -> Option<String> {
        self.get(key)
    }

    fn set(&self, key: &str, value: Option<&str>) -> Result<(), String> {
        self.set(key, value)
    }
}

impl Default for WindowSession {
    fn default() -> Self {
        Self {
            values: Restoration::new(None),
            revision: Arc::new(AtomicU64::new(0)),
            windows: Arc::default(),
        }
    }
}

impl WindowSession {
    /// Connects a poster and returns its [`StateEndpointId`] for echo-free updates via [`Self::set_from`].
    pub fn connect_endpoint(&self, window: &Arc<Poster>) -> StateEndpointId {
        let id = StateEndpointId::fresh();
        let mut windows = self
            .windows
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        windows.retain(|entry| entry.poster.strong_count() != 0);
        windows.push(ConnectedEndpoint {
            id,
            poster: Arc::downgrade(window),
        });
        id
    }

    pub fn connect(&self, window: &Arc<Poster>) {
        let _ = self.connect_endpoint(window);
    }

    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }

    pub fn get(&self, key: &str) -> Option<String> {
        self.values.get(key)
    }

    pub fn set(&self, key: &str, value: Option<&str>) -> Result<(), String> {
        self.set_from(None, key, value)
    }

    /// Updates `key` and notifies all connected endpoints except `origin` (preventing self-echo).
    pub fn set_from(
        &self,
        origin: Option<StateEndpointId>,
        key: &str,
        value: Option<&str>,
    ) -> Result<(), String> {
        let targets = {
            let mut windows = self
                .windows
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let previous = self.values.get(key);
            self.values.set(key, value)?;
            if previous.as_deref() == value {
                return Ok(());
            }
            self.revision.fetch_add(1, Ordering::AcqRel);
            let mut live = Vec::with_capacity(windows.len());
            windows.retain(|entry| match entry.poster.upgrade() {
                Some(window) => {
                    if origin != Some(entry.id) {
                        live.push(window);
                    }
                    true
                }
                None => false,
            });
            live
        };
        for window in targets {
            window.post(PlatformCommand::WindowStateChanged(key.to_owned()));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::PlatformCommandSink;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    struct CallbackSink(Box<dyn Fn() + Send + Sync>);

    impl PlatformCommandSink for CallbackSink {
        fn post(&self, _command: PlatformCommand) {
            (self.0)();
        }

        #[cfg(debug_assertions)]
        fn post_development(&self, _command: PlatformCommand) -> bool {
            false
        }
    }

    #[test]
    fn set_releases_window_lock_before_notifying_inboxes() {
        let session = WindowSession::default();
        let reentered = Arc::new(AtomicBool::new(false));
        let reentered_cb = Arc::clone(&reentered);
        let session_cb = session.clone();
        let other_poster = Arc::new(Poster::new(Arc::new(CallbackSink(Box::new(|| {})))));
        let poster = Arc::new(Poster::new(Arc::new(CallbackSink(Box::new(move || {
            assert_eq!(session_cb.get("theme").as_deref(), Some("dark"));
            session_cb.connect(&other_poster);
            reentered_cb.store(true, Ordering::Release);
        })))));
        session.connect(&poster);

        session.set("theme", Some("dark")).unwrap();
        assert!(reentered.load(Ordering::Acquire));
    }

    #[test]
    fn set_from_skips_origin_endpoint_and_advances_revision() {
        let group = SharedStateGroup::default();
        let origin_hits = Arc::new(AtomicUsize::new(0));
        let peer_hits = Arc::new(AtomicUsize::new(0));
        let origin_cb = Arc::clone(&origin_hits);
        let peer_cb = Arc::clone(&peer_hits);
        let origin_poster = Arc::new(Poster::new(Arc::new(CallbackSink(Box::new(move || {
            origin_cb.fetch_add(1, Ordering::Relaxed);
        })))));
        let peer_poster = Arc::new(Poster::new(Arc::new(CallbackSink(Box::new(move || {
            peer_cb.fetch_add(1, Ordering::Relaxed);
        })))));

        let origin_id = group.connect_endpoint(&origin_poster);
        let _peer_id = group.connect_endpoint(&peer_poster);

        assert_eq!(group.revision(), 0);
        group
            .set_from(Some(origin_id), "activeTab", Some("inbox"))
            .unwrap();
        assert_eq!(group.revision(), 1);
        assert_eq!(origin_hits.load(Ordering::Relaxed), 0);
        assert_eq!(peer_hits.load(Ordering::Relaxed), 1);

        // Idempotent write does not bump revision or notify peers.
        group
            .set_from(Some(origin_id), "activeTab", Some("inbox"))
            .unwrap();
        assert_eq!(group.revision(), 1);
        assert_eq!(peer_hits.load(Ordering::Relaxed), 1);
    }
}
