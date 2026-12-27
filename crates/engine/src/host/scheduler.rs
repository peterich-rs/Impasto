//! When the next vsync is armed, and what a frame should do with its list.

use crate::host::command::FrameToken;
use crate::host::present::AfterPresent;

/// Whether this frame may touch the GPU.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Gpu {
    /// Context is usable. Present may acquire.
    Live,
    /// Caches were released. A visible frame must submit before it acquires.
    Flush,
    /// Do not touch the GPU. The frame is cancelled.
    Dead,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct FrameView {
    pub surface_open: bool,
    pub paused: bool,
    pub unchanged: bool,
    pub needs_present: bool,
    pub again: bool,
    pub gpu: Gpu,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FrameStep {
    Cancel,
    Skip { again: bool },
    Submit,
    PresentCached,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PresentFollowup {
    pub needs_present: bool,
    pub clear_surface: bool,
    pub vsync: VsyncOp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum VsyncOp {
    Request,
    Cancel,
    Stop,
}

pub(crate) fn frame_step(view: &FrameView) -> FrameStep {
    if !view.surface_open || view.paused || view.gpu == Gpu::Dead {
        return FrameStep::Cancel;
    }
    // The display list was released. Acquiring it would touch a cold GPU.
    if view.gpu == Gpu::Flush {
        return FrameStep::Submit;
    }
    if view.unchanged && !view.needs_present {
        return FrameStep::Skip { again: view.again };
    }
    if view.unchanged {
        FrameStep::PresentCached
    } else {
        FrameStep::Submit
    }
}

pub(crate) fn present_followup(after: AfterPresent) -> PresentFollowup {
    match after {
        AfterPresent::Shown { again } => PresentFollowup {
            needs_present: false,
            clear_surface: false,
            vsync: if again {
                VsyncOp::Request
            } else {
                VsyncOp::Cancel
            },
        },
        AfterPresent::Stop => PresentFollowup {
            needs_present: false,
            clear_surface: false,
            vsync: VsyncOp::Stop,
        },
        AfterPresent::Retry => PresentFollowup {
            needs_present: true,
            clear_surface: false,
            vsync: VsyncOp::Request,
        },
        AfterPresent::Rejected => PresentFollowup {
            needs_present: false,
            clear_surface: false,
            vsync: VsyncOp::Cancel,
        },
        AfterPresent::Fatal => PresentFollowup {
            needs_present: false,
            clear_surface: false,
            vsync: VsyncOp::Stop,
        },
    }
}

/// Surface destruction clears the last list. Present failures do not.
pub(crate) fn surface_lost() -> PresentFollowup {
    PresentFollowup {
        needs_present: false,
        clear_surface: true,
        vsync: VsyncOp::Cancel,
    }
}

/// One armed vsync at a time. A request during an in-flight frame is remembered.
pub struct FrameScheduler {
    next: u64,
    armed: Option<FrameToken>,
    in_flight: bool,
    pending: bool,
}

impl FrameScheduler {
    pub fn new() -> Self {
        Self {
            next: 0,
            armed: None,
            in_flight: false,
            pending: false,
        }
    }

    /// Arms one token. Returns `None` when a token is already armed or a frame
    /// is running; that call sets [`Self::pending`] so [`Self::finish`] can arm
    /// the next one.
    pub fn request(&mut self) -> Option<FrameToken> {
        if self.armed.is_some() || self.in_flight {
            self.pending = true;
            return None;
        }
        Some(self.arm())
    }

    fn arm(&mut self) -> FrameToken {
        self.pending = false;
        self.next = self.next.wrapping_add(1);
        let token = FrameToken(self.next);
        self.armed = Some(token);
        token
    }

    /// Posts the next callback while present is in progress. The render thread
    /// accepts the token after the current frame has ended.
    pub(crate) fn prepare_next(&mut self) -> Option<FrameToken> {
        if self.in_flight && self.armed.is_none() {
            return Some(self.arm());
        }
        None
    }

    /// Accepts the token the platform echoed. A stale token does not open a frame.
    pub fn accept(&mut self, token: FrameToken) -> bool {
        if self.in_flight || self.armed != Some(token) {
            return false;
        }
        self.armed = None;
        self.in_flight = true;
        true
    }

    /// Ends the in-flight frame. `again` is the session's request for one more.
    pub fn finish(&mut self, again: bool) -> Option<FrameToken> {
        let was_in_flight = std::mem::replace(&mut self.in_flight, false);
        if was_in_flight && self.armed.is_some() {
            if !again && !self.pending {
                self.armed = None;
            }
            self.pending = false;
            return None;
        }
        if again || self.pending {
            self.request()
        } else {
            None
        }
    }

    pub fn cancel(&mut self) -> Option<FrameToken> {
        self.pending = false;
        self.armed.take()
    }

    pub(crate) fn busy(&self) -> bool {
        self.in_flight
    }

    /// A platform vsync is already carrying a token. Wake must not steal it.
    pub(crate) fn token_armed(&self) -> bool {
        self.armed.is_some()
    }

    pub(crate) fn armed(&self) -> Option<FrameToken> {
        self.armed
    }
}

#[cfg(test)]
mod tests {
    use super::{
        AfterPresent, FrameScheduler, FrameStep, FrameView, Gpu, VsyncOp, frame_step,
        present_followup, surface_lost,
    };

    fn open_view() -> FrameView {
        FrameView {
            surface_open: true,
            paused: false,
            unchanged: false,
            needs_present: false,
            again: false,
            gpu: Gpu::Live,
        }
    }

    #[test]
    fn prearmed_callback_waits_for_finish_and_can_be_cancelled() {
        let mut scheduler = FrameScheduler::new();
        let first = scheduler.request().expect("the first frame needs a token");
        assert!(scheduler.accept(first));
        let next = scheduler
            .prepare_next()
            .expect("present can prearm one callback");
        assert!(scheduler.prepare_next().is_none());
        assert!(!scheduler.accept(next));
        assert!(scheduler.finish(true).is_none());
        assert!(scheduler.accept(next));

        let cancelled = scheduler
            .prepare_next()
            .expect("prearm before present failure");
        assert!(scheduler.finish(false).is_none());
        assert!(!scheduler.token_armed());
        assert!(!scheduler.accept(cancelled));
    }

    #[test]
    fn a_closed_surface_or_pause_cancels() {
        assert_eq!(
            frame_step(&FrameView {
                surface_open: false,
                ..open_view()
            }),
            FrameStep::Cancel
        );
        assert_eq!(
            frame_step(&FrameView {
                paused: true,
                ..open_view()
            }),
            FrameStep::Cancel
        );
    }

    #[test]
    fn an_unchanged_list_skips_unless_present_must_retry() {
        assert_eq!(
            frame_step(&FrameView {
                unchanged: true,
                again: true,
                ..open_view()
            }),
            FrameStep::Skip { again: true }
        );
        assert_eq!(
            frame_step(&FrameView {
                unchanged: true,
                ..open_view()
            }),
            FrameStep::Skip { again: false }
        );
        assert_eq!(
            frame_step(&FrameView {
                unchanged: true,
                needs_present: true,
                ..open_view()
            }),
            FrameStep::PresentCached
        );
        assert_eq!(frame_step(&open_view()), FrameStep::Submit);
        assert_eq!(
            frame_step(&FrameView {
                unchanged: true,
                needs_present: true,
                gpu: Gpu::Flush,
                ..open_view()
            }),
            FrameStep::Submit
        );
        assert_eq!(
            frame_step(&FrameView {
                gpu: Gpu::Dead,
                ..open_view()
            }),
            FrameStep::Cancel
        );
    }

    #[test]
    fn a_failed_present_retries_and_destruction_clears_the_surface() {
        let retry = present_followup(AfterPresent::Retry);
        assert!(retry.needs_present);
        assert_eq!(retry.vsync, VsyncOp::Request);
        assert!(!retry.clear_surface);
        let lost = surface_lost();
        assert!(lost.clear_surface);
        assert_eq!(lost.vsync, VsyncOp::Cancel);
        let shown = present_followup(AfterPresent::Shown { again: false });
        assert_eq!(shown.vsync, VsyncOp::Cancel);
    }

    #[test]
    fn a_request_during_the_frame_is_armed_when_the_frame_finishes() {
        let mut scheduler = FrameScheduler::new();
        let token = scheduler.request().expect("first token");
        assert!(scheduler.request().is_none());
        assert!(scheduler.accept(token));
        assert!(!scheduler.accept(token));
        let next = scheduler.finish(false).expect("pending request");
        assert_ne!(next, token);
    }

    #[test]
    fn cancel_drops_an_armed_token() {
        let mut scheduler = FrameScheduler::new();
        let token = scheduler.request().expect("token");
        scheduler.cancel();
        assert!(!scheduler.accept(token));
    }

    #[test]
    fn finish_without_accept_keeps_the_armed_token() {
        let mut scheduler = FrameScheduler::new();
        let token = scheduler.request().expect("token");
        assert!(scheduler.token_armed());
        assert!(scheduler.finish(true).is_none());
        assert!(scheduler.token_armed());
        assert!(scheduler.accept(token));
        let next = scheduler
            .finish(false)
            .expect("again left a pending request");
        assert_ne!(next, token);
    }
}
