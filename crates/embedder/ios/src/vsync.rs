//! `CADisplayLink` vsync adapter with monotonic request/cancel ordering.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use embedder::{FrameRateHint, FrameToken, Vsync, sanitize_vsync_frame_time};
use engine::session::FrameTime;

use crate::events::{Event, Events};

type VsyncCallback = Arc<dyn Fn(FrameToken, FrameTime) + Send + Sync>;

#[derive(Default)]
struct DisplayLinkState {
    pending: Option<FrameToken>,
    order: u64,
}

pub(crate) struct DisplayLink {
    events: Arc<Events>,
    callback: OnceLock<VsyncCallback>,
    maximum_rate: AtomicU32,
    state: Mutex<DisplayLinkState>,
}

impl DisplayLink {
    pub(crate) fn new(events: Arc<Events>) -> Self {
        Self {
            events,
            callback: OnceLock::new(),
            maximum_rate: AtomicU32::new(60),
            state: Mutex::new(DisplayLinkState::default()),
        }
    }

    pub(crate) fn events(&self) -> &Events {
        &self.events
    }

    pub(crate) fn set_maximum_rate(&self, hz: f32) {
        if hz.is_finite() && hz >= 1.0 {
            #[expect(
                clippy::cast_possible_truncation,
                reason = "clamped positive display rate in 1..=1000 fits in u32"
            )]
            let rate = hz.round().clamp(1.0, 1_000.0) as u32;
            self.maximum_rate.store(rate, Ordering::Relaxed);
        }
    }

    pub(crate) fn frame(&self, token: FrameToken, seconds: f64, target_seconds: f64) {
        {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if state.pending != Some(token) {
                return;
            }
            state.pending = None;
        }
        if let Some(callback) = self.callback.get() {
            let fallback_hz = f64::from(self.maximum_rate.load(Ordering::Relaxed));
            let time = sanitize_vsync_frame_time(seconds, target_seconds, 0.0, fallback_hz);
            callback(token, time);
        }
    }
}

impl Vsync for DisplayLink {
    fn bind(&self, callback: VsyncCallback) {
        let _ = self.callback.set(callback);
    }

    fn request_frame(&self, token: FrameToken) {
        self.request_frame_with_rate(token, FrameRateHint::Display);
    }

    fn request_frame_with_rate(&self, token: FrameToken, hint: FrameRateHint) {
        let order = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.pending = Some(token);
            state.order = state.order.wrapping_add(1);
            state.order
        };
        let max_hz = self.maximum_rate.load(Ordering::Relaxed) as f32;
        let [minimum, maximum, preferred] = hint.range(max_hz);
        let message = format!("{order}|{minimum:.1},{maximum:.1},{preferred:.1}");
        self.events
            .send(Event::FrameRequested, token.0, Some(&message));
    }

    fn cancel_if_token(&self, token: FrameToken) {
        let order = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if state.pending != Some(token) {
                return;
            }
            state.pending = None;
            state.order = state.order.wrapping_add(1);
            state.order
        };
        let message = order.to_string();
        self.events
            .send(Event::FrameCancelled, token.0, Some(&message));
    }
}

#[cfg(test)]
#[expect(
    unsafe_code,
    reason = "test C callback borrows and releases a boxed event log"
)]
mod tests {
    use std::ffi::c_void;
    use std::sync::{Arc, Mutex};

    use super::*;

    type EventLog = Arc<Mutex<Vec<(u32, u64, String)>>>;

    extern "C" fn capture_event(
        context: *mut c_void,
        kind: u32,
        value: u64,
        message: *const u8,
        length: usize,
    ) {
        if context.is_null() {
            return;
        }
        // SAFETY: test passes a leaked Box<EventLog> via raw pointer and frees it in release_event_log.
        let log = unsafe { &*(context.cast::<EventLog>()) };
        let text = if message.is_null() || length == 0 {
            String::new()
        } else {
            // SAFETY: Events::send passes a valid UTF-8 slice for the duration of this call.
            let slice = unsafe { std::slice::from_raw_parts(message, length) };
            String::from_utf8_lossy(slice).into_owned()
        };
        log.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((kind, value, text));
    }

    extern "C" fn release_event_log(context: *mut c_void) {
        if !context.is_null() {
            // SAFETY: matches Box::into_raw in test setup.
            unsafe { drop(Box::from_raw(context.cast::<EventLog>())) };
        }
    }

    #[test]
    fn display_link_orders_requests_and_ignores_stale_cancels_and_frames() {
        let log: EventLog = Arc::new(Mutex::new(Vec::new()));
        let context = Box::into_raw(Box::new(Arc::clone(&log))).cast::<c_void>();
        let events = Arc::new(Events::new(
            context,
            Some(capture_event),
            Some(release_event_log),
        ));
        let clock = DisplayLink::new(events);
        let delivered = Arc::new(Mutex::new(Vec::new()));
        let delivered_callback = Arc::clone(&delivered);
        clock.bind(Arc::new(move |token, _| {
            delivered_callback
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(token);
        }));

        clock.request_frame(FrameToken(1));
        clock.cancel_if_token(FrameToken(1));
        clock.request_frame(FrameToken(2));
        clock.cancel_if_token(FrameToken(1));
        clock.frame(FrameToken(1), 1.0, 1.016);
        clock.frame(FrameToken(2), 1.016, 1.032);
        clock.frame(FrameToken(2), 1.032, 1.048);

        let recorded = log
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        assert_eq!(recorded.len(), 3);
        assert_eq!(recorded[0].0, Event::FrameRequested as u32);
        assert_eq!(recorded[0].1, 1);
        assert!(recorded[0].2.starts_with("1|"));
        assert_eq!(recorded[1].0, Event::FrameCancelled as u32);
        assert_eq!(recorded[1].1, 1);
        assert_eq!(recorded[1].2, "2");
        assert_eq!(recorded[2].0, Event::FrameRequested as u32);
        assert_eq!(recorded[2].1, 2);
        assert!(recorded[2].2.starts_with("3|"));

        assert_eq!(
            *delivered
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            [FrameToken(2)],
        );
    }
}
