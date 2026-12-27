//! App data shared explicitly by independent windows in one application session.

use std::sync::{Arc, Mutex, Weak};

use crate::bridge::{PlatformCommand, Poster};
use crate::restoration::Restoration;

#[derive(Clone)]
pub struct WindowSession {
    values: Restoration,
    windows: Arc<Mutex<Vec<Weak<Poster>>>>,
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
            window.post(PlatformCommand::WindowStateChanged(key.to_owned()));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::PlatformCommandSink;
    use std::sync::atomic::{AtomicBool, Ordering};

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
}
