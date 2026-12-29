use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use crate::host::BootError;
use crate::host::command::Command;
use crate::host::input::push_coalesced;
use crate::host::runtime::UiEngine;

pub(crate) struct QueuedCommand {
    pub(crate) command: Command,
    pub(crate) input_entry_ns: Option<u64>,
}

impl QueuedCommand {
    pub(crate) fn stamp(command: Command) -> Self {
        let input_entry_ns = command
            .is_interactive_input()
            .then(|| crate::host::diagnostics::telemetry::mono_ns().max(1));
        Self {
            command,
            input_entry_ns,
        }
    }

    pub(crate) fn with_entry_ns(command: Command, input_entry_ns: Option<u64>) -> Self {
        Self {
            command,
            input_entry_ns,
        }
    }
}

pub(crate) enum Work {
    Completions(Vec<Completion>),
    Command(QueuedCommand),
}

pub(crate) type Completion = Box<dyn FnOnce(&mut UiEngine) -> Result<bool, BootError> + Send>;

type Notify = Arc<dyn Fn() + Send + Sync>;

pub struct Inbox {
    state: Mutex<State>,
    retired_surface: Arc<AtomicU64>,
}

struct State {
    commands: VecDeque<QueuedCommand>,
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
        let _ = self.post_without_notify(command);
    }

    pub(crate) fn post_without_notify(&self, command: Command) -> bool {
        let queued = QueuedCommand::stamp(command);
        let (accepted, dropped) = {
            let mut state = lock(&self.state);
            if state.closed {
                (false, Some(queued))
            } else {
                (true, push_coalesced(&mut state.commands, queued))
            }
        };
        drop(dropped);
        accepted
    }

    pub(crate) fn post_batch(&self, commands: impl IntoIterator<Item = Command>) -> bool {
        let queued = materialize_batch(commands);
        self.post_queued_batch(queued)
    }

    pub(crate) fn post_queued_batch(&self, commands: Vec<QueuedCommand>) -> bool {
        if commands.is_empty() {
            return false;
        }
        let mut evicted = Vec::new();
        let mut accepted = false;
        let notify = {
            let mut state = lock(&self.state);
            let was_empty = state.commands.is_empty() && state.completions.is_empty();
            for command in commands {
                if state.closed {
                    evicted.push(command);
                } else {
                    accepted = true;
                    if let Some(dropped) = push_coalesced(&mut state.commands, command) {
                        evicted.push(dropped);
                    }
                }
            }
            (accepted && was_empty)
                .then(|| state.notify.clone())
                .flatten()
        };
        drop(evicted);
        if let Some(notify) = notify {
            notify();
        }
        accepted
    }

    #[cfg(test)]
    pub(crate) fn post_batch_without_notify(
        &self,
        commands: impl IntoIterator<Item = Command>,
    ) -> bool {
        let queued = materialize_batch(commands);
        self.post_queued_batch_without_notify(queued)
    }

    pub(crate) fn post_queued_batch_without_notify(&self, commands: Vec<QueuedCommand>) -> bool {
        if commands.is_empty() {
            return false;
        }
        let mut evicted = Vec::new();
        let mut accepted = false;
        {
            let mut state = lock(&self.state);
            for command in commands {
                if state.closed {
                    evicted.push(command);
                } else {
                    accepted = true;
                    if let Some(dropped) = push_coalesced(&mut state.commands, command) {
                        evicted.push(dropped);
                    }
                }
            }
        }
        drop(evicted);
        accepted
    }

    #[cfg(any(debug_assertions, feature = "devtools-server"))]
    pub(crate) fn post_devtools(&self, command: Command) -> bool {
        const QUERY_LIMIT: usize = 32;
        self.post_if(command, |state| {
            state
                .commands
                .iter()
                .filter(|queued| matches!(queued.command, Command::Devtools { .. }))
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
                .any(|queued| matches!(queued.command, Command::Development { .. }))
        })
    }

    pub(crate) fn post_plugin_event(&self, event: embedder::plugin::abi::HostEvent) -> bool {
        let bytes = event
            .module
            .len()
            .saturating_add(event.event.len())
            .saturating_add(event.payload.payload_bytes());
        bytes <= 256 * 1024
            && self.post_if(Command::Io(crate::session::IoEvent::Host(event)), |state| {
                state
                    .commands
                    .iter()
                    .filter(|queued| {
                        matches!(
                            queued.command,
                            Command::Io(crate::session::IoEvent::Host(_))
                        )
                    })
                    .take(64)
                    .count()
                    < 64
            })
    }

    fn post_if(&self, command: Command, accept: impl FnOnce(&State) -> bool) -> bool {
        let queued = QueuedCommand::stamp(command);
        let (accepted, notify, dropped) = {
            let mut state = lock(&self.state);
            if state.closed || !accept(&state) {
                (false, None, Some(queued))
            } else {
                let notify = (state.commands.is_empty() && state.completions.is_empty())
                    .then(|| state.notify.clone())
                    .flatten();
                let evicted = push_coalesced(&mut state.commands, queued);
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

    pub(crate) fn admits_surface(&self, id: crate::host::SurfaceId) -> bool {
        id.0 > self.retired_surface.load(Ordering::Acquire)
    }

    /// Marks `id` retired and drops any queued open/resize commands for it.
    ///
    /// Returns `true` only when `Inbox::bind` has not yet attached a UI consumer
    /// and either an undelivered `Command::SurfaceReady(id)` was removed from the
    /// queue or `id` was already retired before bind, proving that neither `UiEngine`
    /// nor `RasterEngine` has ever observed `id`.
    pub fn discard_surface(&self, id: crate::host::SurfaceId) -> bool {
        let already_retired = self.retired_surface.fetch_max(id.0, Ordering::AcqRel) >= id.0;
        let mut state = lock(&self.state);
        let mut removed_ready = false;
        state.commands.retain(|queued| match &queued.command {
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
        lock(&self.state)
            .commands
            .pop_front()
            .map(|entry| entry.command)
    }

    #[cfg(test)]
    pub(crate) fn pop_queued(&self) -> Option<QueuedCommand> {
        lock(&self.state).commands.pop_front()
    }

    pub fn has_pending(&self) -> bool {
        let state = lock(&self.state);
        !state.commands.is_empty() || !state.completions.is_empty()
    }
}

pub(crate) fn materialize_batch(commands: impl IntoIterator<Item = Command>) -> Vec<QueuedCommand> {
    let mut batch_ns = None;
    commands
        .into_iter()
        .map(|command| {
            let entry_ns = command.is_interactive_input().then(|| {
                *batch_ns
                    .get_or_insert_with(|| crate::host::diagnostics::telemetry::mono_ns().max(1))
            });
            QueuedCommand::with_entry_ns(command, entry_ns)
        })
        .collect()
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

    #[test]
    fn silent_post_and_batch_do_not_fire_notify_and_stamp_interactive_commands_only() {
        use std::sync::atomic::AtomicUsize;

        let inbox = Arc::new(Inbox::new());
        let notifies = Arc::new(AtomicUsize::new(0));
        let notify_count = Arc::clone(&notifies);
        inbox.bind(Arc::new(move || {
            notify_count.fetch_add(1, Ordering::Relaxed);
        }));

        assert!(inbox.post_without_notify(Command::ImeDismissed));
        assert!(inbox.post_batch_without_notify([
            Command::Invalidate,
            Command::PollRetiredTextures,
            Command::PollRetiredTextures,
        ]));
        assert_eq!(
            notifies.load(Ordering::Relaxed),
            0,
            "inline silent enqueue must not trigger async wakeup notification"
        );

        let first = inbox.pop_queued().expect("interactive command");
        assert!(matches!(first.command, Command::ImeDismissed));
        assert!(first.input_entry_ns.is_some());

        let second = inbox.pop_queued().expect("invalidate command");
        assert!(matches!(second.command, Command::Invalidate));
        assert_eq!(second.input_entry_ns, None);

        let third = inbox.pop_queued().expect("coalesced poll command");
        assert!(matches!(third.command, Command::PollRetiredTextures));
        assert_eq!(third.input_entry_ns, None);
        assert!(inbox.pop_queued().is_none());
    }

    #[test]
    fn batch_iterator_advances_and_drops_outside_inbox_mutex() {
        struct ReentrantBatchIter {
            inbox: Arc<Inbox>,
            step: usize,
            unlocked_on_drop: Arc<AtomicBool>,
        }

        impl Iterator for ReentrantBatchIter {
            type Item = Command;

            fn next(&mut self) -> Option<Self::Item> {
                let step = self.step;
                self.step += 1;
                match step {
                    0 => Some(Command::Invalidate),
                    1 => {
                        // Re-entrantly post to the same inbox while the batch iterator advances.
                        assert!(self.inbox.post(Command::MemoryWarning));
                        Some(Command::ImeDismissed)
                    }
                    _ => None,
                }
            }
        }

        impl Drop for ReentrantBatchIter {
            fn drop(&mut self) {
                self.unlocked_on_drop
                    .store(self.inbox.state.try_lock().is_ok(), Ordering::Release);
            }
        }

        let inbox = Arc::new(Inbox::new());
        let unlocked_on_drop = Arc::new(AtomicBool::new(false));
        assert!(inbox.post_batch_without_notify(ReentrantBatchIter {
            inbox: Arc::clone(&inbox),
            step: 0,
            unlocked_on_drop: Arc::clone(&unlocked_on_drop),
        }));
        assert!(
            unlocked_on_drop.load(Ordering::Acquire),
            "batch iterator dropped while Inbox mutex was held"
        );
        assert!(matches!(inbox.pop(), Some(Command::MemoryWarning)));
        assert!(matches!(inbox.pop(), Some(Command::Invalidate)));
        assert!(matches!(inbox.pop(), Some(Command::ImeDismissed)));
        assert!(inbox.pop().is_none());
    }
}
