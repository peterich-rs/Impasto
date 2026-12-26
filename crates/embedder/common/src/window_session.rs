//! App data shared explicitly by independent windows in one application session.

use std::sync::{Arc, Mutex, Weak};

use crate::{Command, Poster, Restoration};

#[derive(Clone)]
pub struct WindowSession {
    values: Restoration,
    windows: Arc<Mutex<Vec<Weak<Poster>>>>,
}

impl impasto::WindowState for WindowSession {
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
            windows: Arc::default(),
        }
    }
}

impl WindowSession {
    pub fn connect(&self, window: &Arc<Poster>) {
        let mut windows = self
            .windows
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        windows.retain(|window| window.strong_count() != 0);
        windows.push(Arc::downgrade(window));
    }

    pub fn get(&self, key: &str) -> Option<String> {
        self.values.get(key)
    }

    pub fn set(&self, key: &str, value: Option<&str>) -> Result<(), String> {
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
            let mut live = Vec::with_capacity(windows.len());
            windows.retain(|window| match window.upgrade() {
                Some(window) => {
                    live.push(window);
                    true
                }
                None => false,
            });
            live
        };
        for window in targets {
            window.post(Command::WindowStateChanged(key.to_owned()));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::queue::Inbox;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn set_releases_window_lock_before_notifying_inboxes() {
        let session = WindowSession::default();
        let inbox = Arc::new(Inbox::new());
        let poster = Arc::new(Poster::for_test(Arc::clone(&inbox)));
        session.connect(&poster);

        let reentered = Arc::new(AtomicBool::new(false));
        let reentered_cb = Arc::clone(&reentered);
        let session_cb = session.clone();
        let other_inbox = Arc::new(Inbox::new());
        let other_poster = Arc::new(Poster::for_test(other_inbox));
        inbox.bind(Arc::new(move || {
            assert_eq!(session_cb.get("theme").as_deref(), Some("dark"));
            session_cb.connect(&other_poster);
            reentered_cb.store(true, Ordering::Release);
        }));

        session.set("theme", Some("dark")).unwrap();
        assert!(reentered.load(Ordering::Acquire));
    }
}
