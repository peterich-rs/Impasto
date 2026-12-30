//! Window-level physical vsync multiplexer dispensing independent per-surface
//! virtual [`Vsync`] handles.
//!
//! One OS display link (`Choreographer` / `CADisplayLink` / `OH_NativeVSync`)
//! belongs to an `ImpastoWindow`. Each `ImpastoSurface` in that window receives
//! its own [`SurfaceVsync`] implementing [`Vsync`], preserving the per-surface
//! `FrameScheduler <-> CompositorMode` TLA+ ownership invariants while voting the
//! highest active [`FrameRateHint`] to the OS clock.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use crate::types::metrics::FrameTime;
use crate::vsync::{FrameRateHint, FrameToken, Vsync};

type Sink = Arc<dyn Fn(FrameToken, FrameTime) + Send + Sync>;

struct Slot {
    id: u64,
    sink: Option<Sink>,
    pending: Option<(FrameToken, FrameRateHint)>,
}

struct ClockState {
    next_physical_token: u64,
    armed_physical: Option<(FrameToken, FrameRateHint)>,
    /// Retained across an in-flight rate-upgrade replacement so a tick already
    /// racing from the OS for the superseded token is never silently dropped.
    superseded_physical: Option<FrameToken>,
    slots: Vec<Slot>,
}

struct WindowDisplayClockInner {
    physical: Arc<dyn Vsync>,
    state: Mutex<ClockState>,
}

fn lock(mutex: &Mutex<ClockState>) -> MutexGuard<'_, ClockState> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

/// Multiplexes one physical OS [`Vsync`] across N [`SurfaceVsync`] children.
pub struct WindowDisplayClock {
    inner: Arc<WindowDisplayClockInner>,
    next_slot_id: AtomicU64,
}

impl WindowDisplayClock {
    pub fn new(physical: Arc<dyn Vsync>) -> Self {
        let inner = Arc::new(WindowDisplayClockInner {
            physical: Arc::clone(&physical),
            state: Mutex::new(ClockState {
                next_physical_token: 0,
                armed_physical: None,
                superseded_physical: None,
                slots: Vec::new(),
            }),
        });
        let weak = Arc::downgrade(&inner);
        physical.bind(Arc::new(move |token, time| {
            if let Some(clock) = weak.upgrade() {
                clock.on_physical_tick(token, time);
            }
        }));
        Self {
            inner,
            next_slot_id: AtomicU64::new(1),
        }
    }

    /// Dispenses an independent virtual [`SurfaceVsync`] for one surface in this window.
    pub fn create_surface_vsync(&self) -> Arc<SurfaceVsync> {
        let id = self.next_slot_id.fetch_add(1, Ordering::Relaxed);
        lock(&self.inner.state).slots.push(Slot {
            id,
            sink: None,
            pending: None,
        });
        Arc::new(SurfaceVsync {
            slot_id: id,
            clock: Arc::clone(&self.inner),
        })
    }

    /// Returns the currently aggregated frame rate hint across all armed surfaces, if any.
    pub fn active_rate_hint(&self) -> Option<FrameRateHint> {
        lock(&self.inner.state).armed_physical.map(|(_, hint)| hint)
    }
}

impl WindowDisplayClockInner {
    fn on_physical_tick(&self, physical_token: FrameToken, time: FrameTime) {
        let deliveries: Vec<(Sink, FrameToken)> = {
            let mut state = lock(&self.state);
            let matches_current = state
                .armed_physical
                .is_some_and(|(tok, _)| tok == physical_token);
            let matches_superseded = state.superseded_physical == Some(physical_token);
            if !matches_current && !matches_superseded {
                return;
            }
            state.armed_physical = None;
            state.superseded_physical = None;
            let mut batch = Vec::with_capacity(state.slots.len());
            for slot in &mut state.slots {
                if let Some((virtual_token, _)) = slot.pending.take()
                    && let Some(sink) = slot.sink.as_ref()
                {
                    batch.push((Arc::clone(sink), virtual_token));
                }
            }
            batch
        };
        for (sink, virtual_token) in deliveries {
            sink(virtual_token, time);
        }
    }

    fn bind_slot(&self, slot_id: u64, sink: Sink) {
        let mut state = lock(&self.state);
        if let Some(slot) = state.slots.iter_mut().find(|slot| slot.id == slot_id) {
            slot.sink = Some(sink);
        }
    }

    fn request_slot(&self, slot_id: u64, token: FrameToken, hint: FrameRateHint) {
        let physical_request = {
            let mut state = lock(&self.state);
            let Some(slot) = state.slots.iter_mut().find(|slot| slot.id == slot_id) else {
                return;
            };
            slot.pending = Some((token, hint));
            let desired = max_pending_hint(&state.slots).unwrap_or(hint);
            match state.armed_physical {
                None => {
                    let phys_tok = next_token(&mut state);
                    state.armed_physical = Some((phys_tok, desired));
                    state.superseded_physical = None;
                    Some((phys_tok, desired))
                }
                Some((existing_tok, existing_hint))
                    if desired.priority() > existing_hint.priority() =>
                {
                    let phys_tok = next_token(&mut state);
                    state.superseded_physical = Some(existing_tok);
                    state.armed_physical = Some((phys_tok, desired));
                    Some((phys_tok, desired))
                }
                Some(_) => None,
            }
        };
        if let Some((phys_tok, desired)) = physical_request {
            self.physical.request_frame_with_rate(phys_tok, desired);
        }
    }

    fn cancel_slot_if_token(&self, slot_id: u64, token: FrameToken) {
        let cancel_physical = {
            let mut state = lock(&self.state);
            let Some(slot) = state.slots.iter_mut().find(|slot| slot.id == slot_id) else {
                return;
            };
            if slot.pending.is_none_or(|(armed, _)| armed != token) {
                return;
            }
            slot.pending = None;
            if max_pending_hint(&state.slots).is_none() {
                state.superseded_physical = None;
                state.armed_physical.take().map(|(tok, _)| tok)
            } else {
                None
            }
        };
        if let Some(phys_tok) = cancel_physical {
            self.physical.cancel_if_token(phys_tok);
        }
    }

    fn remove_slot(&self, slot_id: u64) {
        let cancel_physical = {
            let mut state = lock(&self.state);
            state.slots.retain(|slot| slot.id != slot_id);
            if max_pending_hint(&state.slots).is_none() {
                state.superseded_physical = None;
                state.armed_physical.take().map(|(tok, _)| tok)
            } else {
                None
            }
        };
        if let Some(phys_tok) = cancel_physical {
            self.physical.cancel_if_token(phys_tok);
        }
    }
}

fn next_token(state: &mut ClockState) -> FrameToken {
    state.next_physical_token = state.next_physical_token.wrapping_add(1).max(1);
    FrameToken(state.next_physical_token)
}

fn max_pending_hint(slots: &[Slot]) -> Option<FrameRateHint> {
    slots
        .iter()
        .filter_map(|slot| slot.pending.map(|(_, hint)| hint))
        .max_by_key(|hint| hint.priority())
}

/// Per-surface virtual [`Vsync`] handle backed by a shared [`WindowDisplayClock`].
pub struct SurfaceVsync {
    slot_id: u64,
    clock: Arc<WindowDisplayClockInner>,
}

impl Vsync for SurfaceVsync {
    fn bind(&self, sink: Sink) {
        self.clock.bind_slot(self.slot_id, sink);
    }

    fn request_frame(&self, token: FrameToken) {
        self.clock
            .request_slot(self.slot_id, token, FrameRateHint::Display);
    }

    fn request_frame_with_rate(&self, token: FrameToken, hint: FrameRateHint) {
        self.clock.request_slot(self.slot_id, token, hint);
    }

    fn cancel_if_token(&self, token: FrameToken) {
        self.clock.cancel_slot_if_token(self.slot_id, token);
    }
}

impl Drop for SurfaceVsync {
    fn drop(&mut self) {
        self.clock.remove_slot(self.slot_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct MockVsyncState {
        sink: Option<Sink>,
        armed: Option<(FrameToken, FrameRateHint)>,
        requests: Vec<(FrameToken, FrameRateHint)>,
        cancels: Vec<FrameToken>,
    }

    #[derive(Default)]
    struct MockVsync {
        state: Mutex<MockVsyncState>,
    }

    impl MockVsync {
        fn tick(&self, token: FrameToken, time: FrameTime) {
            let sink = {
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if state.armed.is_some_and(|(t, _)| t == token) {
                    state.armed = None;
                }
                state.sink.clone()
            };
            if let Some(sink) = sink {
                sink(token, time);
            }
        }

        fn current_armed(&self) -> Option<(FrameToken, FrameRateHint)> {
            self.state.lock().unwrap_or_else(|e| e.into_inner()).armed
        }
    }

    impl Vsync for MockVsync {
        fn bind(&self, sink: Sink) {
            self.state.lock().unwrap_or_else(|e| e.into_inner()).sink = Some(sink);
        }

        fn request_frame(&self, token: FrameToken) {
            self.request_frame_with_rate(token, FrameRateHint::Display);
        }

        fn request_frame_with_rate(&self, token: FrameToken, hint: FrameRateHint) {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.armed = Some((token, hint));
            state.requests.push((token, hint));
        }

        fn cancel_if_token(&self, token: FrameToken) {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.cancels.push(token);
            if state.armed.is_some_and(|(t, _)| t == token) {
                state.armed = None;
            }
        }
    }

    #[test]
    fn multiplexes_two_surfaces_votes_max_rate_and_only_cancels_when_all_idle() {
        let physical = Arc::new(MockVsync::default());
        let clock = WindowDisplayClock::new(Arc::clone(&physical) as Arc<dyn Vsync>);
        let s1 = clock.create_surface_vsync();
        let s2 = clock.create_surface_vsync();

        let delivered = Arc::new(Mutex::new(Vec::<(u8, FrameToken)>::new()));
        let d1 = Arc::clone(&delivered);
        s1.bind(Arc::new(move |tok, _| {
            d1.lock().unwrap_or_else(|e| e.into_inner()).push((1, tok));
        }));
        let d2 = Arc::clone(&delivered);
        s2.bind(Arc::new(move |tok, _| {
            d2.lock().unwrap_or_else(|e| e.into_inner()).push((2, tok));
        }));

        // Surface 1 requests Hz60; physical clock arms once at Hz60.
        s1.request_frame_with_rate(FrameToken(10), FrameRateHint::Hz60);
        let (tok1, hint1) = physical.current_armed().expect("armed");
        assert_eq!(hint1, FrameRateHint::Hz60);

        // Surface 2 requests Interactive; physical clock upgrades vote to Interactive.
        s2.request_frame_with_rate(FrameToken(20), FrameRateHint::Interactive);
        let (tok2, hint2) = physical.current_armed().expect("upgraded");
        assert_eq!(hint2, FrameRateHint::Interactive);
        assert_ne!(tok1, tok2);

        // Cancelling Surface 1 leaves Surface 2 armed (no physical cancel!).
        s1.cancel_if_token(FrameToken(10));
        assert!(physical.current_armed().is_some());

        // Firing the superseded token tok1 (race before OS saw upgrade) still delivers to Surface 2!
        physical.tick(tok1, FrameTime::at(16.0));
        assert_eq!(
            *delivered.lock().unwrap_or_else(|e| e.into_inner()),
            vec![(2, FrameToken(20))]
        );

        // Arming Surface 1 again and cancelling it cancels the physical clock.
        s1.request_frame_with_rate(FrameToken(11), FrameRateHint::Display);
        assert!(physical.current_armed().is_some());
        s1.cancel_if_token(FrameToken(11));
        assert!(physical.current_armed().is_none());
    }

    #[test]
    fn reentrant_request_inside_tick_rearms_physical_clock() {
        let physical = Arc::new(MockVsync::default());
        let clock = WindowDisplayClock::new(Arc::clone(&physical) as Arc<dyn Vsync>);
        let s1 = clock.create_surface_vsync();
        let s1_rearm = Arc::clone(&s1);
        let ticks = Arc::new(AtomicU64::new(0));
        let ticks_cb = Arc::clone(&ticks);
        s1.bind(Arc::new(move |tok, _| {
            ticks_cb.fetch_add(1, Ordering::Relaxed);
            if tok.0 == 1 {
                s1_rearm.request_frame_with_rate(FrameToken(2), FrameRateHint::Display);
            }
        }));

        s1.request_frame_with_rate(FrameToken(1), FrameRateHint::Display);
        let (phys1, _) = physical.current_armed().expect("phys1");
        physical.tick(phys1, FrameTime::at(16.0));
        assert_eq!(ticks.load(Ordering::Relaxed), 1);
        let (phys2, _) = physical.current_armed().expect("rearmed phys2");
        physical.tick(phys2, FrameTime::at(32.0));
        assert_eq!(ticks.load(Ordering::Relaxed), 2);
        assert!(physical.current_armed().is_none());
    }
}
