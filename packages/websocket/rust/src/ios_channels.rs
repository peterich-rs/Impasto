//! Dual-channel event transport for iOS WebSocket callbacks.
//!
//! Control events (`Open`, `Sent`, `Pong`, `Terminal`) travel on an unbounded channel so
//! lifecycle/error/close notices are never dropped when inbound data frames saturate the
//! bounded data channel.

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

#[derive(Clone)]
pub(crate) struct EventChannels {
    control_tx: Sender<ControlEvent>,
    data_tx: SyncSender<(bool, Vec<u8>)>,
    wake: Arc<(Mutex<bool>, Condvar)>,
}

impl EventChannels {
    pub(crate) fn send_control(&self, event: ControlEvent) {
        if self.control_tx.send(event).is_ok() {
            self.notify();
        }
    }

    pub(crate) fn try_send_data(&self, text: bool, data: Vec<u8>) -> bool {
        let ok = self.data_tx.try_send((text, data)).is_ok();
        if ok {
            self.notify();
        }
        ok
    }

    fn notify(&self) {
        let mut ready = self
            .wake
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *ready = true;
        self.wake.1.notify_one();
    }
}

pub(crate) struct EventReceivers {
    control_rx: Receiver<ControlEvent>,
    data_rx: Receiver<(bool, Vec<u8>)>,
    wake: Arc<(Mutex<bool>, Condvar)>,
}

pub(crate) enum DualRecv {
    Event(DualEvent),
    Timeout,
    Disconnected,
}

impl EventReceivers {
    fn try_recv_prioritized(&self) -> Result<DualEvent, TryRecvError> {
        match self.control_rx.try_recv() {
            Ok(event) => return Ok(DualEvent::Control(event)),
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => match self.data_rx.try_recv() {
                Ok((text, data)) => return Ok(DualEvent::Data(text, data)),
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => {
                    return Err(TryRecvError::Disconnected);
                }
            },
        }
        match self.data_rx.try_recv() {
            Ok((text, data)) => Ok(DualEvent::Data(text, data)),
            Err(TryRecvError::Empty) => Err(TryRecvError::Empty),
            Err(TryRecvError::Disconnected) => Err(TryRecvError::Empty),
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
            let mut ready = self
                .wake
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if *ready {
                *ready = false;
                continue;
            }
            let (mut guard, result) = self
                .wake
                .1
                .wait_timeout(ready, remaining)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *guard = false;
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
    let wake = Arc::new((Mutex::new(false), Condvar::new()));
    (
        EventChannels {
            control_tx,
            data_tx,
            wake: Arc::clone(&wake),
        },
        EventReceivers {
            control_rx,
            data_rx,
            wake,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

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
        // Control events must still be delivered immediately and ahead of queued data frames.
        channels.send_control(ControlEvent::Open("chat".into()));
        channels.send_control(ControlEvent::Sent(Ok(())));
        channels.send_control(ControlEvent::Pong(Ok(())));
        channels.send_control(ControlEvent::Terminal(Ok(())));

        match receivers.recv_timeout(Duration::from_millis(50)) {
            DualRecv::Event(DualEvent::Control(ControlEvent::Open(proto))) => {
                assert_eq!(proto, "chat");
            }
            _ => panic!("expected prioritized ControlEvent::Open"),
        }
        assert!(matches!(
            receivers.recv_timeout(Duration::from_millis(50)),
            DualRecv::Event(DualEvent::Control(ControlEvent::Sent(Ok(()))))
        ));
        assert!(matches!(
            receivers.recv_timeout(Duration::from_millis(50)),
            DualRecv::Event(DualEvent::Control(ControlEvent::Pong(Ok(()))))
        ));
        match receivers.recv_timeout(Duration::from_millis(50)) {
            DualRecv::Event(DualEvent::Control(ControlEvent::Terminal(Ok(())))) => {}
            _ => panic!("expected prioritized ControlEvent::Terminal even when data is full"),
        }
        match receivers.recv_timeout(Duration::from_millis(50)) {
            DualRecv::Event(DualEvent::Data(is_text, payload)) => {
                assert!(!is_text);
                assert_eq!(payload, vec![0]);
            }
            _ => panic!("expected queued data frame after control events drain"),
        }
    }
}
