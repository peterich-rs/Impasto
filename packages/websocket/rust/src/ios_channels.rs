//! Dual-channel event transport for iOS WebSocket callbacks.
//!
//! Control events (`Open`, `Sent`, `Pong`, `Terminal`) travel on unbounded channels so
//! lifecycle/error/close notices are never dropped when inbound data frames saturate the
//! bounded data channel, while accepted data frames are delivered strictly before any
//! subsequently queued `Terminal` event.

use std::sync::mpsc::{self, Receiver, Sender, SyncSender, TryRecvError};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

pub(crate) const EVENT_CAPACITY: usize = 16;

pub(crate) enum ControlEvent {
    Open(String),
    Sent(Result<(), String>),
    Pong(Result<(), String>),
    Terminal(Result<(), String>),
}

pub(crate) enum DualEvent {
    Control(ControlEvent),
    Data(bool, Vec<u8>),
}

#[derive(Default)]
struct WakeState {
    ready: bool,
    next_seq: u64,
}

#[derive(Clone)]
pub(crate) struct EventChannels {
    control_tx: Sender<ControlEvent>,
    data_tx: SyncSender<(u64, bool, Vec<u8>)>,
    terminal_tx: Sender<(u64, Result<(), String>)>,
    wake: Arc<(Mutex<WakeState>, Condvar)>,
}

impl EventChannels {
    pub(crate) fn send_control(&self, event: ControlEvent) {
        let mut state = self
            .wake
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let sent = match event {
            ControlEvent::Terminal(result) => {
                let seq = state.next_seq;
                state.next_seq = state.next_seq.saturating_add(1);
                self.terminal_tx.send((seq, result)).is_ok()
            }
            non_terminal => self.control_tx.send(non_terminal).is_ok(),
        };
        if sent {
            state.ready = true;
            drop(state);
            self.wake.1.notify_one();
        }
    }

    pub(crate) fn try_send_data(&self, text: bool, data: Vec<u8>) -> bool {
        let mut state = self
            .wake
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let seq = state.next_seq;
        let ok = self.data_tx.try_send((seq, text, data)).is_ok();
        if ok {
            state.next_seq = state.next_seq.saturating_add(1);
            state.ready = true;
            drop(state);
            self.wake.1.notify_one();
        }
        ok
    }
}

#[derive(Default)]
struct PeekedOrdered {
    data: Option<(u64, bool, Vec<u8>)>,
    terminal: Option<(u64, Result<(), String>)>,
}

pub(crate) struct EventReceivers {
    control_rx: Receiver<ControlEvent>,
    data_rx: Receiver<(u64, bool, Vec<u8>)>,
    terminal_rx: Receiver<(u64, Result<(), String>)>,
    peeked: Mutex<PeekedOrdered>,
    wake: Arc<(Mutex<WakeState>, Condvar)>,
}

pub(crate) enum DualRecv {
    Event(DualEvent),
    Timeout,
    Disconnected,
}

impl EventReceivers {
    fn try_recv_prioritized(&self) -> Result<DualEvent, TryRecvError> {
        let control_disconnected = match self.control_rx.try_recv() {
            Ok(event) => return Ok(DualEvent::Control(event)),
            Err(TryRecvError::Empty) => false,
            Err(TryRecvError::Disconnected) => true,
        };

        let mut peeked = self
            .peeked
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        let mut data_disconnected = false;
        if peeked.data.is_none() {
            match self.data_rx.try_recv() {
                Ok(item) => peeked.data = Some(item),
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => data_disconnected = true,
            }
        }

        let mut terminal_disconnected = false;
        if peeked.terminal.is_none() {
            match self.terminal_rx.try_recv() {
                Ok(item) => peeked.terminal = Some(item),
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => terminal_disconnected = true,
            }
        }

        match (peeked.data.take(), peeked.terminal.take()) {
            (Some((d_seq, text, data)), Some((t_seq, term))) => {
                if d_seq < t_seq {
                    peeked.terminal = Some((t_seq, term));
                    Ok(DualEvent::Data(text, data))
                } else {
                    peeked.data = Some((d_seq, text, data));
                    Ok(DualEvent::Control(ControlEvent::Terminal(term)))
                }
            }
            (Some((_, text, data)), None) => Ok(DualEvent::Data(text, data)),
            (None, Some((_, term))) => Ok(DualEvent::Control(ControlEvent::Terminal(term))),
            (None, None) => {
                if control_disconnected && data_disconnected && terminal_disconnected {
                    Err(TryRecvError::Disconnected)
                } else {
                    Err(TryRecvError::Empty)
                }
            }
        }
    }

    pub(crate) fn recv_timeout(&self, timeout: Duration) -> DualRecv {
        let deadline = Instant::now() + timeout;
        loop {
            match self.try_recv_prioritized() {
                Ok(event) => return DualRecv::Event(event),
                Err(TryRecvError::Disconnected) => return DualRecv::Disconnected,
                Err(TryRecvError::Empty) => {}
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return DualRecv::Timeout;
            }
            let mut state = self
                .wake
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if state.ready {
                state.ready = false;
                continue;
            }
            let (mut guard, result) = self
                .wake
                .1
                .wait_timeout(state, remaining)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.ready = false;
            if result.timed_out() {
                drop(guard);
                return match self.try_recv_prioritized() {
                    Ok(event) => DualRecv::Event(event),
                    Err(TryRecvError::Disconnected) => DualRecv::Disconnected,
                    Err(TryRecvError::Empty) => DualRecv::Timeout,
                };
            }
        }
    }
}

pub(crate) fn channel_pair() -> (EventChannels, EventReceivers) {
    let (control_tx, control_rx) = mpsc::channel();
    let (data_tx, data_rx) = mpsc::sync_channel(EVENT_CAPACITY);
    let (terminal_tx, terminal_rx) = mpsc::channel();
    let wake = Arc::new((Mutex::new(WakeState::default()), Condvar::new()));
    (
        EventChannels {
            control_tx,
            data_tx,
            terminal_tx,
            wake: Arc::clone(&wake),
        },
        EventReceivers {
            control_rx,
            data_rx,
            terminal_rx,
            peeked: Mutex::new(PeekedOrdered::default()),
            wake,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Models the production `ios.rs` consumer loop, which immediately exits upon `Terminal`.
    fn drain_until_terminal(receivers: &EventReceivers) -> (Vec<DualEvent>, Result<(), String>) {
        let mut before_terminal = Vec::new();
        loop {
            match receivers.recv_timeout(Duration::from_millis(50)) {
                DualRecv::Event(DualEvent::Control(ControlEvent::Terminal(result))) => {
                    return (before_terminal, result);
                }
                DualRecv::Event(other) => before_terminal.push(other),
                DualRecv::Timeout => panic!("timed out waiting for Terminal event"),
                DualRecv::Disconnected => panic!("disconnected before Terminal event"),
            }
        }
    }

    #[test]
    fn queued_message_followed_by_peer_close_delivers_message_before_terminal() {
        let (channels, receivers) = channel_pair();
        channels.send_control(ControlEvent::Open("chat".into()));
        assert!(channels.try_send_data(true, b"final-payload".to_vec()));
        channels.send_control(ControlEvent::Terminal(Ok(())));

        let (events, terminal) = drain_until_terminal(&receivers);
        assert_eq!(terminal, Ok(()));
        assert_eq!(events.len(), 2);
        assert!(matches!(
            &events[0],
            DualEvent::Control(ControlEvent::Open(proto)) if proto == "chat"
        ));
        assert!(matches!(
            &events[1],
            DualEvent::Data(true, payload) if payload == b"final-payload"
        ));
    }

    #[test]
    fn control_terminal_is_never_dropped_when_data_channel_is_saturated() {
        let (channels, receivers) = channel_pair();
        // Saturate the bounded data channel beyond EVENT_CAPACITY (16).
        for i in 0..(EVENT_CAPACITY + 4) {
            let sent = channels.try_send_data(false, vec![u8::try_from(i).unwrap_or(0)]);
            if i < EVENT_CAPACITY {
                assert!(sent);
            } else {
                assert!(!sent, "bounded data channel should apply backpressure");
            }
        }
        // Non-terminal control events stay prioritized ahead of queued data, while Terminal
        // is retained independently of data capacity and delivered right after accepted frames.
        channels.send_control(ControlEvent::Open("chat".into()));
        channels.send_control(ControlEvent::Sent(Ok(())));
        channels.send_control(ControlEvent::Pong(Ok(())));
        channels.send_control(ControlEvent::Terminal(Err(
            "socket event queue is full".into()
        )));

        let (events, terminal) = drain_until_terminal(&receivers);
        assert_eq!(terminal, Err("socket event queue is full".to_owned()));
        assert_eq!(events.len(), 3 + EVENT_CAPACITY);
        assert!(matches!(
            &events[0],
            DualEvent::Control(ControlEvent::Open(proto)) if proto == "chat"
        ));
        assert!(matches!(
            &events[1],
            DualEvent::Control(ControlEvent::Sent(Ok(())))
        ));
        assert!(matches!(
            &events[2],
            DualEvent::Control(ControlEvent::Pong(Ok(())))
        ));
        for i in 0..EVENT_CAPACITY {
            let expected = vec![u8::try_from(i).unwrap_or(0)];
            assert!(
                matches!(&events[3 + i], DualEvent::Data(false, payload) if *payload == expected),
                "expected accepted data frame {i} before Terminal"
            );
        }
    }
}
