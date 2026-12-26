//! Choreographer returns the token that scheduled each callback.

use std::sync::{Arc, Mutex};

use embedder::{FrameRateHint, FrameTime, FrameToken, Vsync};

type Schedule = dyn Fn(u64, Option<(FrameToken, FrameRateHint)>) + Send + Sync;

type VsyncCallback = Arc<dyn Fn(FrameToken, FrameTime) + Send + Sync>;

#[derive(Default)]
struct ClockState {
    post: Option<VsyncCallback>,
    pending: Option<FrameToken>,
    order: u64,
}

pub struct FrameClock {
    state: Mutex<ClockState>,
    schedule: Arc<Schedule>,
}

impl FrameClock {
    pub fn new(schedule: Arc<Schedule>) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(ClockState::default()),
            schedule,
        })
    }

    /// Consumes `state.pending` when `token == TOUCH_VSYNC || pending == token`.
    /// When `TOUCH_VSYNC` consumes a pending token, advances `state.order` and returns the
    /// resulting order so `FrameScheduler.deliver()` advances `latestOrder` and rejects any
    /// stale queued async `onMain { frames.update(oldOrder, pending) }` message.
    /// Returns `0` when no pending token was consumed.
    pub fn on_vsync(
        &self,
        token: FrameToken,
        frame_time_nanos: i64,
        target_nanos: i64,
        interval_nanos: i64,
    ) -> u64 {
        const TOUCH_VSYNC: FrameToken = FrameToken(0);
        let (token, post, consumed_order) = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            let Some(pending) = state.pending else {
                return 0;
            };
            if token != TOUCH_VSYNC && pending != token {
                return 0;
            }
            state.pending = None;
            if token == TOUCH_VSYNC {
                state.order = state.order.wrapping_add(1);
            }
            (pending, state.post.clone(), state.order)
        };
        let Some(post) = post else {
            return consumed_order;
        };
        let vsync_ms = frame_time_nanos as f64 / 1_000_000.0;
        let target_ms = target_nanos as f64 / 1_000_000.0;
        let interval_ms = if interval_nanos > 0 {
            interval_nanos as f64 / 1_000_000.0
        } else if target_ms > vsync_ms {
            target_ms - vsync_ms
        } else {
            1000.0 / 60.0
        };
        post(
            token,
            FrameTime {
                vsync_ms,
                target_ms: if target_ms > vsync_ms {
                    target_ms
                } else {
                    vsync_ms + interval_ms
                },
                interval_ms,
                mono_ms: 0.0,
            },
        );
        consumed_order
    }
}

impl Vsync for FrameClock {
    fn bind(&self, post_frame: VsyncCallback) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .post = Some(post_frame);
    }

    fn request_frame(&self, token: FrameToken) {
        self.request_frame_with_rate(token, FrameRateHint::Display);
    }

    fn request_frame_with_rate(&self, token: FrameToken, hint: FrameRateHint) {
        self.publish(Some((token, hint)), None);
    }

    fn cancel_if_token(&self, token: FrameToken) {
        self.publish(None, Some(token));
    }
}

impl FrameClock {
    fn publish(&self, request: Option<(FrameToken, FrameRateHint)>, cancel: Option<FrameToken>) {
        let order = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            if cancel.is_some() && cancel != state.pending {
                return;
            }
            state.pending = request.map(|(token, _)| token);
            state.order = state.order.wrapping_add(1);
            state.order
        };
        (self.schedule)(order, request);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use embedder::{FrameToken, Vsync};

    use super::FrameClock;

    #[test]
    fn cancelled_or_duplicate_callbacks_cannot_consume_a_new_request() {
        let scheduled = Arc::new(Mutex::new(Vec::new()));
        let delivered = Arc::new(Mutex::new(Vec::new()));
        let schedule_log = Arc::clone(&scheduled);
        let frame_log = Arc::clone(&delivered);
        let clock = FrameClock::new(Arc::new(move |_, request| {
            let Some((token, _)) = request else { return };
            schedule_log
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .push(token);
        }));
        clock.bind(Arc::new(move |token, _| {
            frame_log
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .push(token);
        }));

        clock.request_frame(FrameToken(1));
        clock.cancel_if_token(FrameToken(1));
        clock.request_frame(FrameToken(2));
        clock.cancel_if_token(FrameToken(1));
        clock.on_vsync(FrameToken(1), 1_000_000, 2_000_000, 1_000_000);
        clock.on_vsync(FrameToken(2), 2_000_000, 3_000_000, 1_000_000);
        clock.on_vsync(FrameToken(2), 3_000_000, 4_000_000, 1_000_000);

        assert_eq!(
            *scheduled.lock().unwrap_or_else(|error| error.into_inner()),
            [FrameToken(1), FrameToken(2)],
        );
        assert_eq!(
            *delivered.lock().unwrap_or_else(|error| error.into_inner()),
            [FrameToken(2)],
        );
    }

    #[test]
    fn touch_vsync_consumption_advances_order_to_invalidate_stale_async_update() {
        let scheduled = Arc::new(Mutex::new(Vec::new()));
        let delivered = Arc::new(Mutex::new(Vec::new()));
        let schedule_log = Arc::clone(&scheduled);
        let frame_log = Arc::clone(&delivered);
        let clock = FrameClock::new(Arc::new(move |order, request| {
            schedule_log
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .push((order, request.map(|(token, _)| token)));
        }));
        clock.bind(Arc::new(move |token, _| {
            frame_log
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .push(token);
        }));

        // Idle TOUCH_VSYNC does not advance order.
        assert_eq!(
            clock.on_vsync(FrameToken(0), 1_000_000, 2_000_000, 1_000_000),
            0
        );

        // Background thread requests T1; Handler message `(order1, T1)` is queued on Main.
        clock.request_frame(FrameToken(1));
        let (order1, tok1) = scheduled.lock().unwrap_or_else(|error| error.into_inner())[0];
        assert_eq!(tok1, Some(FrameToken(1)));

        // Choreographer fires early via primeTouch (TOUCH_VSYNC = 0) before Handler runs.
        let consumed_order = clock.on_vsync(FrameToken(0), 2_000_000, 3_000_000, 1_000_000);
        assert!(
            consumed_order > order1,
            "TOUCH_VSYNC consumption must return an order > queued async order ({consumed_order} <= {order1})"
        );

        // Next request gets an order strictly greater than consumed_order.
        clock.request_frame(FrameToken(2));
        let (order2, tok2) = scheduled.lock().unwrap_or_else(|error| error.into_inner())[1];
        assert_eq!(tok2, Some(FrameToken(2)));
        assert!(order2 > consumed_order);

        // Mismatched token returns 0 and leaves T2 pending.
        assert_eq!(
            clock.on_vsync(FrameToken(1), 3_000_000, 4_000_000, 1_000_000),
            0
        );
        assert_eq!(
            clock.on_vsync(FrameToken(2), 4_000_000, 5_000_000, 1_000_000),
            order2
        );
        assert_eq!(
            *delivered.lock().unwrap_or_else(|error| error.into_inner()),
            [FrameToken(1), FrameToken(2)],
        );
    }
}
