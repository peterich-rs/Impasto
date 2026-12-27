//! Fan-out of events from the native plugin attached to a window.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::pin::Pin;
use std::sync::{Arc, Mutex, Weak};
use std::task::{Context, Poll, Waker};

use futures_channel::oneshot;
use futures_core::Stream;

use crate::plugin::os_channel::{ChannelError, NativeChannel};

const START: &str = "@impasto/events/start";
const STOP: &str = "@impasto/events/stop";

/// Subscriptions and native listeners for one window session.
#[derive(Clone)]
pub struct NativeEventChannel(Arc<Channel>);

impl fmt::Debug for NativeEventChannel {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.debug_struct("NativeEventChannel")
            .field("native", &self.0.native)
            .finish_non_exhaustive()
    }
}

struct Channel {
    native: NativeChannel,
    state: Mutex<State>,
}

enum ControlOp {
    Start {
        topic: String,
        params: String,
        generation: u64,
    },
    Stop {
        topic: String,
    },
}

#[derive(Default)]
struct State {
    closed: bool,
    next: u64,
    topics: HashMap<String, Topic>,
    dispatching: bool,
    pending: VecDeque<ControlOp>,
}

struct Topic {
    generation: u64,
    params: String,
    subscribers: HashMap<u64, Arc<Subscriber>>,
    starting: Option<HashMap<u64, oneshot::Sender<Result<(), ChannelError>>>>,
    overflow_reported: bool,
    latest: Option<String>,
}

struct Subscriber {
    capacity: usize,
    latest: bool,
    buffer: Mutex<Buffer>,
}

#[derive(Default)]
struct Buffer {
    events: VecDeque<String>,
    waker: Option<Waker>,
    closed: bool,
}

/// A bounded stream of raw events from a native plugin.
pub struct NativeEventStream {
    channel: Weak<Channel>,
    topic: String,
    id: u64,
    subscriber: Arc<Subscriber>,
}

impl fmt::Debug for NativeEventStream {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.debug_struct("NativeEventStream")
            .field("topic", &self.topic)
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl NativeEventChannel {
    /// Creates per-window subscriptions using the native request channel for control messages.
    #[doc(hidden)]
    pub fn new(native: NativeChannel) -> Self {
        Self(Arc::new(Channel {
            native,
            state: Mutex::default(),
        }))
    }

    /// Subscribes to a discrete event topic and drops the newest event on overflow.
    pub async fn subscribe(
        &self,
        topic: impl Into<String>,
        params: &str,
        capacity: usize,
    ) -> Result<NativeEventStream, ChannelError> {
        self.open(topic.into(), params, capacity, false).await
    }

    /// Subscribes to a state topic and replaces the oldest queued state on overflow.
    pub async fn subscribe_latest(
        &self,
        topic: impl Into<String>,
        params: &str,
        capacity: usize,
    ) -> Result<NativeEventStream, ChannelError> {
        self.open(topic.into(), params, capacity, true).await
    }

    async fn open(
        &self,
        topic: String,
        params: &str,
        capacity: usize,
        latest: bool,
    ) -> Result<NativeEventStream, ChannelError> {
        if topic.is_empty() || topic.chars().any(char::is_control) || capacity == 0 {
            return Err(ChannelError::Platform(
                "invalid native event topic or capacity".into(),
            ));
        }
        let subscriber = Arc::new(Subscriber {
            capacity,
            latest,
            buffer: Mutex::default(),
        });
        let (id, ready) = self.0.register(&topic, params, Arc::clone(&subscriber))?;
        let stream = NativeEventStream {
            channel: Arc::downgrade(&self.0),
            topic,
            id,
            subscriber,
        };
        if let Some(ready) = ready {
            ready.await.map_err(|_| ChannelError::WindowDetached)??;
        }
        Ok(stream)
    }

    /// Delivers an event from the platform plugin without waiting for any subscriber.
    #[doc(hidden)]
    pub fn emit(&self, topic: &str, payload: &str) -> bool {
        let mut wakes = Vec::new();
        let overflow = {
            let mut state = self
                .0
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let Some(topic) = state.topics.get_mut(topic) else {
                return false;
            };
            let mut overflow = false;
            for subscriber in topic.subscribers.values() {
                let mut buffer = subscriber
                    .buffer
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                if buffer.events.len() == subscriber.capacity {
                    if !subscriber.latest {
                        overflow = true;
                        continue;
                    }
                    buffer.events.pop_front();
                }
                buffer.events.push_back(payload.to_owned());
                wakes.extend(buffer.waker.take());
            }
            topic.latest = Some(payload.to_owned());
            overflow && !std::mem::replace(&mut topic.overflow_reported, true)
        };
        if overflow {
            tracing::warn!(%topic, "native event buffer is full");
        }
        for waker in wakes {
            waker.wake();
        }
        true
    }

    /// Closes subscriptions and asks native plugins to stop their listeners.
    #[doc(hidden)]
    pub fn close(&self) {
        self.retire(true);
    }

    /// Ends existing subscriptions when the session moves to another native window.
    #[doc(hidden)]
    pub fn detach_window(&self) {
        self.retire(false);
    }

    fn retire(&self, close: bool) {
        let topics = {
            let mut state = self
                .0
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            state.closed |= close;
            let topics = std::mem::take(&mut state.topics);
            for topic in topics.keys() {
                state.pending.push_back(ControlOp::Stop {
                    topic: topic.clone(),
                });
            }
            topics
        };
        self.0.drain_control();
        for (_, topic) in topics {
            topic.close(ChannelError::WindowDetached);
        }
    }
}

type Ready = oneshot::Receiver<Result<(), ChannelError>>;

impl Channel {
    fn register(
        self: &Arc<Self>,
        topic: &str,
        params: &str,
        subscriber: Arc<Subscriber>,
    ) -> Result<(u64, Option<Ready>), ChannelError> {
        let (id, ready, start) = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            if state.closed {
                return Err(ChannelError::SessionClosed);
            }
            state.next = state.next.checked_add(1).ok_or(ChannelError::Exhausted)?;
            let id = state.next;
            let entry = state
                .topics
                .entry(topic.to_owned())
                .or_insert_with(|| Topic {
                    generation: id,
                    params: params.to_owned(),
                    subscribers: HashMap::new(),
                    starting: Some(HashMap::new()),
                    overflow_reported: false,
                    latest: None,
                });
            if entry.params != params {
                return Err(ChannelError::Platform(format!(
                    "native event topic {topic} is in use with different parameters"
                )));
            }
            if subscriber.latest
                && let Some(latest) = &entry.latest
            {
                subscriber
                    .buffer
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .events
                    .push_back(latest.clone());
            }
            entry.subscribers.insert(id, subscriber);
            let ready = entry.starting.as_mut().map(|waiters| {
                let (ready, receiver) = oneshot::channel();
                waiters.insert(id, ready);
                receiver
            });
            let start = entry.generation == id;
            if start {
                state.pending.push_back(ControlOp::Start {
                    topic: topic.to_owned(),
                    params: params.to_owned(),
                    generation: id,
                });
            }
            (id, ready, start)
        };
        if start {
            self.drain_control();
        }
        Ok((id, ready))
    }

    fn drain_control(self: &Arc<Self>) {
        loop {
            let op = {
                let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
                if state.dispatching {
                    return;
                }
                let Some(op) = state.pending.pop_front() else {
                    return;
                };
                state.dispatching = true;
                op
            };
            let _guard = DispatchGuard(self);
            match op {
                ControlOp::Start {
                    topic,
                    params,
                    generation,
                } => {
                    let weak = Arc::downgrade(self);
                    let name = topic.clone();
                    let payload =
                        serde_json::json!({ "topic": topic, "params": params }).to_string();
                    let sent = self.native.notify(
                        START,
                        &payload,
                        Box::new(move |reply| {
                            if let Some(channel) = weak.upgrade() {
                                channel.started(&name, generation, reply.map(|_| ()));
                            }
                        }),
                    );
                    if let Err(error) = sent {
                        self.started(&topic, generation, Err(error));
                    }
                }
                ControlOp::Stop { topic } => {
                    self.stop(&topic);
                }
            }
        }
    }

    fn started(self: &Arc<Self>, name: &str, generation: u64, result: Result<(), ChannelError>) {
        let (waiters, removed, idle) = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            let Some(topic) = state
                .topics
                .get_mut(name)
                .filter(|topic| topic.generation == generation)
            else {
                return;
            };
            let waiters = topic.starting.take().unwrap_or_default();
            let idle = topic.subscribers.is_empty();
            let removed = if result.is_err() {
                state.topics.remove(name)
            } else {
                None
            };
            (waiters, removed, idle)
        };
        if let Some(topic) = removed {
            topic.close(ChannelError::Platform(
                "native event listener could not start".into(),
            ));
        }
        for waiter in waiters.into_values() {
            let _ = waiter.send(result.clone());
        }
        if idle && result.is_ok() {
            self.stop_if_unused(name, Some(generation));
        }
    }

    fn stop(&self, topic: &str) {
        let payload = serde_json::json!({ "topic": topic }).to_string();
        let _ = self.native.notify(STOP, &payload, Box::new(|_| {}));
    }

    fn stop_if_unused(self: &Arc<Self>, topic: &str, generation: Option<u64>) {
        let stopped = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            if state.topics.get(topic).is_some_and(|entry| {
                entry.subscribers.is_empty()
                    && entry.starting.is_none()
                    && generation.is_none_or(|generation| generation == entry.generation)
            }) {
                state.topics.remove(topic);
                state.pending.push_back(ControlOp::Stop {
                    topic: topic.to_owned(),
                });
                true
            } else {
                false
            }
        };
        if stopped {
            self.drain_control();
        }
    }

    fn unsubscribe(self: &Arc<Self>, topic: &str, id: u64) {
        let (idle, pending) = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            let Some(entry) = state.topics.get_mut(topic) else {
                return;
            };
            entry.subscribers.remove(&id);
            let pending = entry
                .starting
                .as_mut()
                .and_then(|waiters| waiters.remove(&id));
            (
                entry.subscribers.is_empty() && entry.starting.is_none(),
                pending,
            )
        };
        drop(pending);
        if idle {
            self.stop_if_unused(topic, None);
        }
    }
}

struct DispatchGuard<'a>(&'a Channel);

impl Drop for DispatchGuard<'_> {
    fn drop(&mut self) {
        let mut state = self
            .0
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        state.dispatching = false;
    }
}

impl Topic {
    fn close(self, error: ChannelError) {
        for waiter in self.starting.into_iter().flat_map(HashMap::into_values) {
            let _ = waiter.send(Err(error.clone()));
        }
        for subscriber in self.subscribers.into_values() {
            let waker = {
                let mut buffer = subscriber
                    .buffer
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                buffer.closed = true;
                buffer.events.clear();
                buffer.waker.take()
            };
            if let Some(waker) = waker {
                waker.wake();
            }
        }
    }
}

impl Stream for NativeEventStream {
    type Item = String;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<String>> {
        let mut buffer = self
            .subscriber
            .buffer
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(event) = buffer.events.pop_front() {
            Poll::Ready(Some(event))
        } else if buffer.closed {
            Poll::Ready(None)
        } else {
            buffer.waker = Some(cx.waker().clone());
            Poll::Pending
        }
    }
}

impl Drop for NativeEventStream {
    fn drop(&mut self) {
        if let Some(channel) = self.channel.upgrade() {
            channel.unsubscribe(&self.topic, self.id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::Future;

    #[test]
    fn dropped_pending_subscription_stops_after_native_start_acknowledgment() {
        let sent = Arc::new(Mutex::new(Vec::new()));
        let native = NativeChannel::new({
            let sent = Arc::clone(&sent);
            move |id, operation, _| {
                sent.lock().unwrap().push((id, operation.to_owned()));
                true
            }
        });
        let channel = NativeEventChannel::new(native.clone());
        let mut cx = Context::from_waker(Waker::noop());
        let mut pending = Box::pin(channel.subscribe("test/changes", "{}", 1));
        assert!(pending.as_mut().poll(&mut cx).is_pending());
        drop(pending);
        let start = {
            let sent = sent.lock().unwrap();
            assert_eq!(sent.len(), 1);
            sent[0].0
        };
        native.complete(start, Ok(None));
        assert_eq!(sent.lock().unwrap()[1].1, STOP);
    }

    #[test]
    fn native_listeners_are_shared_and_backpressure_preserves_the_requested_events() {
        let sent = Arc::new(Mutex::new(Vec::new()));
        let native = Arc::new_cyclic(|channel: &Weak<NativeChannel>| {
            let channel = Weak::clone(channel);
            let sent = Arc::clone(&sent);
            NativeChannel::new(move |id, operation, _| {
                sent.lock().unwrap().push(operation.to_owned());
                channel.upgrade().unwrap().complete(id, Ok(None))
            })
        });
        let channel = NativeEventChannel::new((*native).clone());
        let mut cx = Context::from_waker(Waker::noop());
        let newest =
            std::pin::pin!(channel.subscribe_latest("test/changes", "{}", 1)).poll(&mut cx);
        let oldest = std::pin::pin!(channel.subscribe("test/changes", "{}", 1)).poll(&mut cx);
        let (Poll::Ready(Ok(mut newest)), Poll::Ready(Ok(mut oldest))) = (newest, oldest) else {
            panic!("the simulated listener did not acknowledge its start");
        };
        assert!(channel.emit("test/changes", "first"));
        assert!(channel.emit("test/changes", "second"));
        let replay =
            std::pin::pin!(channel.subscribe_latest("test/changes", "{}", 1)).poll(&mut cx);
        let Poll::Ready(Ok(mut replay)) = replay else {
            panic!("a second state subscriber did not attach");
        };
        assert_eq!(
            Pin::new(&mut replay).poll_next(&mut cx),
            Poll::Ready(Some("second".into()))
        );
        assert_eq!(
            Pin::new(&mut newest).poll_next(&mut cx),
            Poll::Ready(Some("second".into()))
        );
        assert_eq!(
            Pin::new(&mut oldest).poll_next(&mut cx),
            Poll::Ready(Some("first".into()))
        );
        drop(newest);
        drop(replay);
        assert_eq!(*sent.lock().unwrap(), [START]);
        channel.close();
        assert_eq!(*sent.lock().unwrap(), [START, STOP]);
        assert_eq!(Pin::new(&mut oldest).poll_next(&mut cx), Poll::Ready(None));
    }

    #[test]
    fn latest_replay_updates_while_only_discrete_subscriber_is_active() {
        let native = Arc::new_cyclic(|channel: &Weak<NativeChannel>| {
            let channel = Weak::clone(channel);
            NativeChannel::new(move |id, _, _| channel.upgrade().unwrap().complete(id, Ok(None)))
        });
        let channel = NativeEventChannel::new((*native).clone());
        let mut cx = Context::from_waker(Waker::noop());
        let Poll::Ready(Ok(discrete)) =
            std::pin::pin!(channel.subscribe("battery/level", "{}", 4)).poll(&mut cx)
        else {
            panic!("discrete subscriber did not attach");
        };
        let Poll::Ready(Ok(initial_watch)) =
            std::pin::pin!(channel.subscribe_latest("battery/level", "{}", 1)).poll(&mut cx)
        else {
            panic!("initial watch subscriber did not attach");
        };
        assert!(channel.emit("battery/level", "80%"));
        drop(initial_watch);
        assert!(channel.emit("battery/level", "15%"));
        let Poll::Ready(Ok(mut late_watch)) =
            std::pin::pin!(channel.subscribe_latest("battery/level", "{}", 1)).poll(&mut cx)
        else {
            panic!("late watch subscriber did not attach");
        };
        assert_eq!(
            Pin::new(&mut late_watch).poll_next(&mut cx),
            Poll::Ready(Some("15%".into()))
        );
        drop(late_watch);
        drop(discrete);
    }

    #[test]
    fn reentrant_close_during_start_callback_does_not_deadlock_and_preserves_order() {
        let sent = Arc::new(Mutex::new(Vec::new()));
        let slot: Arc<Mutex<Option<NativeEventChannel>>> = Arc::new(Mutex::new(None));
        let native = Arc::new_cyclic(|channel: &Weak<NativeChannel>| {
            let channel = Weak::clone(channel);
            let sent = Arc::clone(&sent);
            let slot = Arc::clone(&slot);
            NativeChannel::new(move |id, operation, _| {
                sent.lock().unwrap().push(operation.to_owned());
                if operation == START {
                    if let Some(ev) = slot.lock().unwrap().clone() {
                        ev.close();
                    }
                    channel.upgrade().unwrap().complete(id, Ok(None));
                }
                true
            })
        });
        let channel = NativeEventChannel::new((*native).clone());
        *slot.lock().unwrap() = Some(channel.clone());
        let mut cx = Context::from_waker(Waker::noop());
        let result = std::pin::pin!(channel.subscribe("reentrant/topic", "{}", 1)).poll(&mut cx);
        assert!(matches!(
            result,
            Poll::Ready(Err(ChannelError::WindowDetached))
        ));
        assert_eq!(*sent.lock().unwrap(), [START, STOP]);
    }
}
