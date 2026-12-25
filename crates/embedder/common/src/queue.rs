use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use crate::BootError;
use crate::command::Command;
use crate::host::UiEngine;
use crate::input::push_coalesced;

pub(crate) enum Work {
    Completions(Vec<Completion>),
    Command(Command),
}

pub(crate) type Completion = Box<dyn FnOnce(&mut UiEngine) -> Result<bool, BootError> + Send>;

type Notify = Arc<dyn Fn() + Send + Sync>;

pub struct Inbox {
    state: Mutex<State>,
    retired_surface: Arc<AtomicU64>,
}

struct State {
    commands: VecDeque<Command>,
    completions: VecDeque<Completion>,
    closed: bool,
    notify: Option<Notify>,
}

impl Inbox {
    pub fn new() -> Self {
        Self {
            retired_surface: Arc::new(AtomicU64::new(0)),
            state: Mutex::new(State {
                commands: VecDeque::new(),
                completions: VecDeque::new(),
                closed: false,
                notify: None,
            }),
        }
    }

    pub fn bind(&self, notify: Notify) {
        let pending = {
            let mut state = lock(&self.state);
            state.notify = Some(Arc::clone(&notify));
            !state.commands.is_empty() || !state.completions.is_empty()
        };
        if pending {
            notify();
        }
    }

    /// Returns `false` once the inbox is closed so producers (e.g. animated image decoders) stop immediately.
    pub fn post(&self, command: Command) -> bool {
        self.post_if(command, |_| true)
    }

    // The platform is already executing the only consumer. It drains the
    // commands queued before this tick together with the tick itself.
    pub(crate) fn post_inline_frame(&self, command: Command) {
        let dropped = {
            let mut state = lock(&self.state);
            if state.closed {
                Some(command)
            } else {
                push_coalesced(&mut state.commands, command)
            }
        };
        drop(dropped);
    }

    #[cfg(any(debug_assertions, feature = "devtools-server"))]
    pub(crate) fn post_devtools(&self, command: Command) -> bool {
        const QUERY_LIMIT: usize = 32;
        self.post_if(command, |state| {
            state
                .commands
                .iter()
                .filter(|command| matches!(command, Command::Devtools { .. }))
                .take(QUERY_LIMIT)
                .count()
                < QUERY_LIMIT
        })
    }

    #[cfg(debug_assertions)]
    pub(crate) fn post_development(&self, command: Command) -> bool {
        self.post_if(command, |state| {
            !state
                .commands
                .iter()
                .any(|command| matches!(command, Command::Development { .. }))
        })
    }

    pub(crate) fn post_plugin_event(&self, event: impasto::abi::HostEvent) -> bool {
        let bytes = event
            .module
            .len()
            .saturating_add(event.event.len())
            .saturating_add(event.payload.payload_bytes());
        bytes <= 256 * 1024
            && self.post_if(
                Command::Io(engine::session::IoEvent::Host(event)),
                |state| {
                    state
                        .commands
                        .iter()
                        .filter(|command| {
                            matches!(command, Command::Io(engine::session::IoEvent::Host(_)))
                        })
                        .take(64)
                        .count()
                        < 64
                },
            )
    }

    fn post_if(&self, command: Command, accept: impl FnOnce(&State) -> bool) -> bool {
        let (accepted, notify, dropped) = {
            let mut state = lock(&self.state);
            if state.closed || !accept(&state) {
                (false, None, Some(command))
            } else {
                let notify = (state.commands.is_empty() && state.completions.is_empty())
                    .then(|| state.notify.clone())
                    .flatten();
                let evicted = push_coalesced(&mut state.commands, command);
                (true, notify, evicted)
            }
        };
        drop(dropped);
        if let Some(notify) = notify {
            notify();
        }
        accepted
    }

    pub(crate) fn complete(&self, completion: Completion) {
        let (notify, dropped) = {
            let mut state = lock(&self.state);
            if state.closed {
                (None, Some(completion))
            } else {
                state.completions.push_back(completion);
                (state.notify.clone(), None)
            }
        };
        drop(dropped);
        if let Some(notify) = notify {
            notify();
        }
    }

    pub(crate) fn take_work(&self, limit: usize) -> Option<Work> {
        let mut state = lock(&self.state);
        let count = state.completions.len().min(limit).min(8);
        if count != 0 {
            return Some(Work::Completions(
                state.completions.drain(..count).collect(),
            ));
        }
        state.commands.pop_front().map(Work::Command)
    }

    pub fn close(&self) {
        let commands = {
            let mut state = lock(&self.state);
            state.closed = true;
            state.notify = None;
            (
                std::mem::take(&mut state.commands),
                std::mem::take(&mut state.completions),
            )
        };
        drop(commands);
    }

    pub(crate) fn surface_gate(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.retired_surface)
    }

    pub(crate) fn admits_surface(&self, id: crate::SurfaceId) -> bool {
        id.0 > self.retired_surface.load(Ordering::Acquire)
    }

    /// Marks `id` retired and drops any queued open/resize commands for it.
    ///
    /// Returns `true` only when `Inbox::bind` has not yet attached a UI consumer
    /// and either an undelivered `Command::SurfaceReady(id)` was removed from the
    /// queue or `id` was already retired before bind, proving that neither `UiEngine`
    /// nor `RasterEngine` has ever observed `id`.
    pub fn discard_surface(&self, id: crate::SurfaceId) -> bool {
        let already_retired = self.retired_surface.fetch_max(id.0, Ordering::AcqRel) >= id.0;
        let mut state = lock(&self.state);
        let mut removed_ready = false;
        state.commands.retain(|command| match command {
            Command::SurfaceReady(target) if target.id == id => {
                removed_ready = true;
                false
            }
            Command::SurfaceChanged { id: queued, .. } if *queued == id => false,
            _ => true,
        });
        state.notify.is_none() && (removed_ready || already_retired)
    }

    #[cfg(test)]
    pub fn pop(&self) -> Option<Command> {
        lock(&self.state).commands.pop_front()
    }

    pub fn has_pending(&self) -> bool {
        let state = lock(&self.state);
        !state.commands.is_empty() || !state.completions.is_empty()
    }
}

fn lock(mutex: &Mutex<State>) -> MutexGuard<'_, State> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;

    struct DropGuard(Option<Box<dyn FnOnce() + Send>>);

    impl Drop for DropGuard {
        fn drop(&mut self) {
            if let Some(cb) = self.0.take() {
                cb();
            }
        }
    }

    #[test]
    fn coalesced_external_gpu_texture_drops_outside_inbox_lock() {
        let inbox = Arc::new(Inbox::new());
        let unlocked_on_drop = Arc::new(AtomicBool::new(false));
        let inbox_in_drop = Arc::clone(&inbox);
        let flag = Arc::clone(&unlocked_on_drop);
        let guard = DropGuard(Some(Box::new(move || {
            let can_lock = inbox_in_drop.state.try_lock().is_ok();
            flag.store(can_lock, Ordering::Release);
            inbox_in_drop.post(Command::ExternalTextureRejected);
        })));

        inbox.post(Command::ExternalGpuTexture {
            source: "external:rive_0".into(),
            frame: Some(Box::new(move |_raster| {
                let _keep = &guard;
                None
            })),
        });
        inbox.post(Command::ExternalGpuTexture {
            source: "external:rive_0".into(),
            frame: None,
        });

        assert!(
            unlocked_on_drop.load(Ordering::Acquire),
            "evicted command dropped while Inbox mutex was still held"
        );
    }

    #[test]
    fn closed_inbox_drops_rejected_command_outside_lock() {
        let inbox = Arc::new(Inbox::new());
        inbox.close();
        let unlocked_on_drop = Arc::new(AtomicBool::new(false));
        let inbox_in_drop = Arc::clone(&inbox);
        let flag = Arc::clone(&unlocked_on_drop);
        let guard = DropGuard(Some(Box::new(move || {
            flag.store(inbox_in_drop.state.try_lock().is_ok(), Ordering::Release);
        })));

        inbox.post(Command::ExternalGpuTexture {
            source: "external:rive_closed".into(),
            frame: Some(Box::new(move |_raster| {
                let _keep = &guard;
                None
            })),
        });

        assert!(unlocked_on_drop.load(Ordering::Acquire));
    }
}
