//! Foreground WebSockets through NSURLSession with bounded driver queues.

#![allow(
    non_snake_case,
    reason = "delegate method names match the Objective-C protocol"
)]

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use tokio::sync::mpsc::{Receiver, error::TryRecvError};

use crate::SocketError;
use crate::ios_channels::{ControlEvent, DualEvent, DualRecv, EventChannels, channel_pair};
use crate::socket::{
    TransportEvents, WebSocketCommand, WebSocketEvent, WebSocketSettings, WebSocketTransport,
};
use block2::RcBlock;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, DefinedClass, define_class, msg_send};
use objc2_foundation::{
    NSData, NSError, NSMutableURLRequest, NSString, NSURL, NSURLSession, NSURLSessionConfiguration,
    NSURLSessionDelegate, NSURLSessionTask, NSURLSessionTaskDelegate,
    NSURLSessionWebSocketCloseCode, NSURLSessionWebSocketDelegate, NSURLSessionWebSocketMessage,
    NSURLSessionWebSocketTask,
};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const SEND_TIMEOUT: Duration = Duration::from_secs(2);
const POLL_INTERVAL: Duration = Duration::from_millis(25);
const MAX_MESSAGE_BYTES: isize = 256 << 10;
const MAX_PENDING_SENDS: usize = 64;

pub(super) struct WebSocket;

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "ImpastoWebSocketPackageDelegate"]
    #[ivars = EventChannels]
    struct Delegate;

    // SAFETY: Delegate is an NSObject subclass with a thread-safe sender.
    unsafe impl NSObjectProtocol for Delegate {}
    // SAFETY: Callbacks send owned events from the Foundation delegate queue.
    unsafe impl NSURLSessionDelegate for Delegate {}

    // SAFETY: The selectors and encodings are those of NSURLSessionTaskDelegate.
    unsafe impl NSURLSessionTaskDelegate for Delegate {
        #[unsafe(method(URLSession:task:didCompleteWithError:))]
        fn URLSession_task_didCompleteWithError(
            &self,
            _: &NSURLSession,
            _: &NSURLSessionTask,
            error: Option<&NSError>,
        ) {
            let result = error.map_or(Ok(()), |error| {
                Err(error.localizedDescription().to_string())
            });
            self.ivars().send_control(ControlEvent::Terminal(result));
        }
    }

    // SAFETY: The selectors and encodings are those of NSURLSessionWebSocketDelegate.
    unsafe impl NSURLSessionWebSocketDelegate for Delegate {
        #[unsafe(method(URLSession:webSocketTask:didOpenWithProtocol:))]
        fn URLSession_webSocketTask_didOpenWithProtocol(
            &self,
            _: &NSURLSession,
            _: &NSURLSessionWebSocketTask,
            protocol: Option<&NSString>,
        ) {
            let protocol = protocol.map_or_else(String::new, ToString::to_string);
            self.ivars().send_control(ControlEvent::Open(protocol));
        }

        #[unsafe(method(URLSession:webSocketTask:didCloseWithCode:reason:))]
        fn URLSession_webSocketTask_didCloseWithCode_reason(
            &self,
            _: &NSURLSession,
            _: &NSURLSessionWebSocketTask,
            _: NSURLSessionWebSocketCloseCode,
            _: Option<&NSData>,
        ) {
            self.ivars().send_control(ControlEvent::Terminal(Ok(())));
        }
    }
);

impl Delegate {
    fn new(send: EventChannels) -> Retained<Self> {
        let this = Self::alloc().set_ivars(send);
        // SAFETY: this is an allocated NSObject subclass initialized once.
        unsafe { msg_send![super(this), init] }
    }
}

struct Connection {
    session: Retained<NSURLSession>,
    task: Retained<NSURLSessionWebSocketTask>,
    close_requested: bool,
}

impl Connection {
    fn new(
        url: &str,
        protocols: &[String],
        settings: &WebSocketSettings,
        events: EventChannels,
    ) -> Result<Self, SocketError> {
        let url = NSURL::URLWithString(&NSString::from_str(url))
            .filter(|url| {
                matches!(
                    url.scheme().as_deref().map(ToString::to_string).as_deref(),
                    Some("ws" | "wss")
                ) && url.host().is_some()
            })
            .ok_or_else(|| SocketError::BadUrl("invalid WebSocket URL".to_owned()))?;
        let request = NSMutableURLRequest::requestWithURL(&url);
        if !protocols.is_empty() {
            request.addValue_forHTTPHeaderField(
                &NSString::from_str(&protocols.join(", ")),
                &NSString::from_str("Sec-WebSocket-Protocol"),
            );
        }
        for (name, value) in settings.headers.iter().flatten() {
            request
                .addValue_forHTTPHeaderField(&NSString::from_str(value), &NSString::from_str(name));
        }
        let configuration = NSURLSessionConfiguration::ephemeralSessionConfiguration();
        configuration.setTimeoutIntervalForRequest(CONNECT_TIMEOUT.as_secs_f64());
        configuration.setHTTPShouldSetCookies(false);
        let delegate = Delegate::new(events);
        // SAFETY: NSURLSession creates a serial delegate queue. Delegate owns a Send+Sync sender.
        let session = unsafe {
            NSURLSession::sessionWithConfiguration_delegate_delegateQueue(
                &configuration,
                Some(ProtocolObject::from_ref(&*delegate)),
                None,
            )
        };
        let task = session.webSocketTaskWithRequest(&request);
        task.setMaximumMessageSize(MAX_MESSAGE_BYTES);
        task.resume();
        Ok(Self {
            session,
            task,
            close_requested: false,
        })
    }

    fn close(&mut self, code: Option<u16>, reason: &str) {
        let (code, reason) = close_arguments(code, reason);
        self.task
            .cancelWithCloseCode_reason(code, reason.as_deref());
        self.close_requested = true;
    }

    fn ping(&self, sender: &EventChannels) {
        let sender = sender.clone();
        let handler = RcBlock::new(move |error: *mut NSError| {
            // SAFETY: Foundation lends the error only for this callback.
            let result =
                unsafe { error.as_ref() }.map_or(Ok(()), |_| Err("WebSocket ping failed".into()));
            sender.send_control(ControlEvent::Pong(result));
        });
        // SAFETY: Foundation copies the block, which only captures a thread-safe sender.
        unsafe { self.task.sendPingWithPongReceiveHandler(&handler) };
    }

    fn receive(&self, sender: &EventChannels) {
        let sender = sender.clone();
        let handler = RcBlock::new(
            move |message: *mut NSURLSessionWebSocketMessage, error: *mut NSError| {
                // SAFETY: Foundation lends the message and error only for this callback.
                let (message, error) = unsafe { (message.as_ref(), error.as_ref()) };
                if let Some(message) = message {
                    if let Some(text) = message.string() {
                        if !sender.try_send_data(true, text.to_string().into_bytes()) {
                            sender.send_control(ControlEvent::Terminal(Err(
                                "socket event queue is full".into(),
                            )));
                        }
                    } else if let Some(bytes) = message.data() {
                        if !sender.try_send_data(false, bytes.to_vec()) {
                            sender.send_control(ControlEvent::Terminal(Err(
                                "socket event queue is full".into(),
                            )));
                        }
                    } else {
                        sender.send_control(ControlEvent::Terminal(Err(
                            "unknown iOS WebSocket message".into(),
                        )));
                    }
                } else if let Some(error) = error {
                    sender.send_control(ControlEvent::Terminal(Err(error
                        .localizedDescription()
                        .to_string())));
                } else {
                    sender.send_control(ControlEvent::Terminal(Ok(())));
                }
            },
        );
        // SAFETY: the block only captures a Send+Sync sender and Foundation copies it.
        unsafe { self.task.receiveMessageWithCompletionHandler(&handler) }
    }

    fn send(&self, text: bool, data: &[u8], sender: &EventChannels) -> Result<(), SocketError> {
        let message = if text {
            let text = std::str::from_utf8(data)
                .map_err(|error| SocketError::Network(error.to_string()))?;
            NSURLSessionWebSocketMessage::initWithString(
                NSURLSessionWebSocketMessage::alloc(),
                &NSString::from_str(text),
            )
        } else {
            NSURLSessionWebSocketMessage::initWithData(
                NSURLSessionWebSocketMessage::alloc(),
                &NSData::with_bytes(data),
            )
        };
        let sender = sender.clone();
        let handler = RcBlock::new(move |error: *mut NSError| {
            // SAFETY: Foundation lends the error for this callback.
            let error = unsafe { error.as_ref() };
            sender.send_control(ControlEvent::Sent(error.map_or(Ok(()), |error| {
                Err(error.localizedDescription().to_string())
            })));
        });
        // SAFETY: the block only captures a Send+Sync sender and Foundation copies it.
        unsafe { self.task.sendMessage_completionHandler(&message, &handler) }
        Ok(())
    }
}

fn close_arguments(
    code: Option<u16>,
    reason: &str,
) -> (NSURLSessionWebSocketCloseCode, Option<Retained<NSData>>) {
    let code = code.map_or(NSURLSessionWebSocketCloseCode::NormalClosure, |code| {
        NSURLSessionWebSocketCloseCode(code as isize)
    });
    let reason = (!reason.is_empty()).then(|| NSData::with_bytes(reason.as_bytes()));
    (code, reason)
}

impl Drop for Connection {
    fn drop(&mut self) {
        if !self.close_requested && self.task.closeCode() == NSURLSessionWebSocketCloseCode::Invalid
        {
            self.task
                .cancelWithCloseCode_reason(NSURLSessionWebSocketCloseCode::NormalClosure, None);
        }
        self.session.finishTasksAndInvalidate();
    }
}

impl WebSocketTransport for WebSocket {
    fn run(
        &self,
        url: &str,
        protocols: &[String],
        settings: &WebSocketSettings,
        mut commands: Receiver<WebSocketCommand>,
        active: &dyn Fn() -> bool,
        TransportEvents { emit, mut sent }: TransportEvents<'_>,
    ) -> Result<(), SocketError> {
        let (sender, receive) = channel_pair();
        let mut connection =
            autoreleasepool(|_| Connection::new(url, protocols, settings, sender.clone()))?;
        let started = Instant::now();
        let mut opened = false;
        let mut pending_sends: VecDeque<(bool, Vec<u8>)> = VecDeque::new();
        let mut sending: Option<Instant> = None;
        let mut observed = None;
        let mut next_ping = None;
        let mut pong_deadline: Option<Instant> = None;
        while active() {
            if !opened && started.elapsed() >= CONNECT_TIMEOUT {
                return Err(SocketError::Timeout(
                    "iOS WebSocket handshake timed out".into(),
                ));
            }
            if sending.is_some_and(|since| since.elapsed() >= SEND_TIMEOUT) {
                return Err(SocketError::Timeout("iOS WebSocket send timed out".into()));
            }
            if pong_deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                return Err(SocketError::Timeout("WebSocket heartbeat timed out".into()));
            }
            if next_ping.is_some_and(|deadline| Instant::now() >= deadline)
                && let Some(heartbeat) = settings.heartbeat
            {
                autoreleasepool(|_| connection.ping(&sender));
                pong_deadline = Some(Instant::now() + heartbeat.timeout());
                next_ping = None;
            }
            let next_send = if !opened {
                loop {
                    match commands.try_recv() {
                        Ok(WebSocketCommand::Send { text, data }) => {
                            if pending_sends.len() >= MAX_PENDING_SENDS {
                                return Err(SocketError::BufferFull(
                                    "outbound WebSocket buffer is full".into(),
                                ));
                            }
                            pending_sends.push_back((text, data));
                        }
                        Ok(WebSocketCommand::Close { code, reason }) => {
                            autoreleasepool(|_| connection.close(code, &reason));
                            return Ok(());
                        }
                        Err(TryRecvError::Disconnected) => return Ok(()),
                        Err(TryRecvError::Empty) => break,
                    }
                }
                None
            } else if sending.is_none() {
                if let Some(msg) = pending_sends.pop_front() {
                    Some(msg)
                } else {
                    match commands.try_recv() {
                        Ok(WebSocketCommand::Send { text, data }) => Some((text, data)),
                        Ok(WebSocketCommand::Close { code, reason }) => {
                            autoreleasepool(|_| connection.close(code, &reason));
                            return Ok(());
                        }
                        Err(TryRecvError::Disconnected) => return Ok(()),
                        Err(TryRecvError::Empty) => None,
                    }
                }
            } else {
                None
            };
            if let Some((text, data)) = next_send {
                autoreleasepool(|_| connection.send(text, &data, &sender))?;
                observed = sent.is_some().then_some((text, data));
                sending = Some(Instant::now());
            }
            match receive.recv_timeout(POLL_INTERVAL) {
                DualRecv::Event(DualEvent::Control(ControlEvent::Open(protocol))) => {
                    opened = true;
                    next_ping = settings
                        .heartbeat
                        .map(|heartbeat| Instant::now() + heartbeat.interval());
                    if !emit(WebSocketEvent::Open { protocol }) {
                        return Err(SocketError::BufferFull("socket event queue is full".into()));
                    }
                    autoreleasepool(|_| connection.receive(&sender));
                }
                DualRecv::Event(DualEvent::Data(text, data)) => {
                    if !emit(WebSocketEvent::Message { text, data }) {
                        return Err(SocketError::BufferFull("socket event queue is full".into()));
                    }
                    autoreleasepool(|_| connection.receive(&sender));
                }
                DualRecv::Event(DualEvent::Control(ControlEvent::Pong(result))) => {
                    result.map_err(SocketError::Network)?;
                    pong_deadline = None;
                    next_ping = settings
                        .heartbeat
                        .map(|heartbeat| Instant::now() + heartbeat.interval());
                }
                DualRecv::Event(DualEvent::Control(ControlEvent::Sent(result))) => {
                    sending = None;
                    result.map_err(SocketError::Network)?;
                    if let (Some(observer), Some((text, bytes))) = (sent.as_mut(), observed.take())
                    {
                        observer(text, &bytes);
                    }
                }
                DualRecv::Event(DualEvent::Control(ControlEvent::Terminal(result))) => {
                    // A native receive may race with the delegate's normal peer-close notice.
                    if connection.task.closeCode() != NSURLSessionWebSocketCloseCode::Invalid {
                        return Ok(());
                    }
                    return result.map_err(SocketError::Network);
                }
                DualRecv::Timeout => {}
                DualRecv::Disconnected => return Ok(()),
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::net::TcpListener;
    use std::thread;

    use super::*;

    #[test]
    fn native_websocket_sends_and_receives_owned_messages() -> Result<(), String> {
        let listener = TcpListener::bind("127.0.0.1:0").map_err(|error| error.to_string())?;
        listener
            .set_nonblocking(true)
            .map_err(|error| error.to_string())?;
        let address = listener.local_addr().map_err(|error| error.to_string())?;
        let server = thread::spawn(move || -> Result<(), String> {
            let started = Instant::now();
            let stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(error)
                        if error.kind() == std::io::ErrorKind::WouldBlock
                            && started.elapsed() < Duration::from_secs(3) =>
                    {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(error) => return Err(error.to_string()),
                }
            };
            stream
                .set_nonblocking(false)
                .map_err(|error| error.to_string())?;
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .map_err(|error| error.to_string())?;
            let mut socket = tungstenite::accept(stream).map_err(|error| error.to_string())?;
            let received = socket.read().map_err(|error| error.to_string())?;
            assert_eq!(
                received.to_text().map_err(|error| error.to_string())?,
                "hello"
            );
            socket
                .send(tungstenite::Message::Binary(vec![1, 2, 3].into()))
                .map_err(|error| error.to_string())?;
            let received = socket.read().map_err(|error| error.to_string())?;
            let tungstenite::Message::Close(Some(frame)) = received else {
                return Err(format!("expected a close frame, got {received:?}"));
            };
            assert_eq!(u16::from(frame.code), 4001);
            assert_eq!(frame.reason.as_str(), "départ");
            Ok(())
        });
        let (send, commands) = mpsc::channel();
        let messages = RefCell::new(Vec::new());
        let started = Instant::now();
        let result = WebSocket.run(
            &format!("ws://{address}"),
            &[],
            &WebSocketSettings::default(),
            commands,
            &|| started.elapsed() < Duration::from_secs(4),
            TransportEvents {
                emit: &mut |event| {
                    let command = match event {
                        WebSocketEvent::Open { protocol } => {
                            assert!(protocol.is_empty());
                            WebSocketCommand::Send {
                                text: true,
                                data: b"hello".to_vec(),
                            }
                        }
                        WebSocketEvent::Message { text, data } => {
                            messages.borrow_mut().push((text, data));
                            WebSocketCommand::Close {
                                code: Some(4001),
                                reason: "départ".to_owned(),
                            }
                        }
                        WebSocketEvent::Close { .. } | WebSocketEvent::Error(_) => return true,
                    };
                    send.send(command).is_ok()
                },
                sent: None,
            },
        );
        let server = server
            .join()
            .map_err(|_| "WebSocket fixture panicked".to_owned())?;
        result?;
        server?;
        assert_eq!(messages.into_inner(), [(false, vec![1, 2, 3])]);
        Ok(())
    }

    #[test]
    fn delegate_uses_a_sync_sender() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<<Delegate as DefinedClass>::Ivars>();
        let _: fn(&Delegate) -> &SyncSender<NativeEvent> = Delegate::ivars;
    }

    #[test]
    fn native_close_arguments_preserve_code_and_utf8_reason() {
        autoreleasepool(|_| {
            let (code, reason) = close_arguments(Some(4001), "départ");
            assert_eq!(code.0, 4001);
            assert_eq!(
                reason.map(|bytes| bytes.to_vec()),
                Some("départ".as_bytes().to_vec())
            );

            let (code, reason) = close_arguments(None, "");
            assert_eq!(code, NSURLSessionWebSocketCloseCode::NormalClosure);
            assert!(reason.is_none());
        });
    }

    #[test]
    fn pre_open_close_exits_before_connect_timeout() -> Result<(), String> {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        let address = listener.local_addr().map_err(|e| e.to_string())?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop_server = Arc::clone(&stop);
        let (send, commands) = mpsc::channel();
        let server = thread::spawn(move || {
            let mut held = None;
            while !stop_server.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        held = Some(stream);
                        let _ = send.send(WebSocketCommand::Close {
                            code: Some(4002),
                            reason: "cancelled before open".to_owned(),
                        });
                        break;
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
            while !stop_server.load(Ordering::Acquire) {
                thread::sleep(Duration::from_millis(10));
            }
            drop(held);
        });
        let started = Instant::now();
        let result = WebSocket.run(
            &format!("ws://{address}"),
            &[],
            &WebSocketSettings::default(),
            commands,
            &|| started.elapsed() < Duration::from_secs(5),
            TransportEvents {
                emit: &mut |_| true,
                sent: None,
            },
        );
        let elapsed = started.elapsed();
        stop.store(true, Ordering::Release);
        let _ = server.join();
        result?;
        assert!(
            elapsed < Duration::from_secs(2),
            "pre-open close stalled for {elapsed:?}"
        );
        Ok(())
    }

    #[test]
    fn send_followed_by_close_delivers_message_before_close() -> Result<(), String> {
        let listener = TcpListener::bind("127.0.0.1:0").map_err(|error| error.to_string())?;
        listener
            .set_nonblocking(true)
            .map_err(|error| error.to_string())?;
        let address = listener.local_addr().map_err(|error| error.to_string())?;
        let server = thread::spawn(move || -> Result<(), String> {
            let started = Instant::now();
            let stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(error)
                        if error.kind() == std::io::ErrorKind::WouldBlock
                            && started.elapsed() < Duration::from_secs(3) =>
                    {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(error) => return Err(error.to_string()),
                }
            };
            stream
                .set_nonblocking(false)
                .map_err(|error| error.to_string())?;
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .map_err(|error| error.to_string())?;
            let mut socket = tungstenite::accept(stream).map_err(|error| error.to_string())?;
            let first = socket.read().map_err(|error| error.to_string())?;
            assert_eq!(first.to_text().map_err(|error| error.to_string())?, "last");
            let second = socket.read().map_err(|error| error.to_string())?;
            let tungstenite::Message::Close(Some(frame)) = second else {
                return Err(format!("expected close frame after send, got {second:?}"));
            };
            assert_eq!(u16::from(frame.code), 4001);
            assert_eq!(frame.reason.as_str(), "bye");
            Ok(())
        });

        let (send, commands) = mpsc::channel();
        let started = Instant::now();
        let result = WebSocket.run(
            &format!("ws://{address}"),
            &[],
            &WebSocketSettings::default(),
            commands,
            &|| started.elapsed() < Duration::from_secs(4),
            TransportEvents {
                emit: &mut |event| {
                    if matches!(event, WebSocketEvent::Open { .. }) {
                        let sent_msg = send
                            .send(WebSocketCommand::Send {
                                text: true,
                                data: b"last".to_vec(),
                            })
                            .is_ok();
                        let sent_close = send
                            .send(WebSocketCommand::Close {
                                code: Some(4001),
                                reason: "bye".to_owned(),
                            })
                            .is_ok();
                        return sent_msg && sent_close;
                    }
                    true
                },
                sent: None,
            },
        );
        let server = server
            .join()
            .map_err(|_| "WebSocket fixture panicked".to_owned())?;
        result?;
        server?;
        Ok(())
    }

    #[test]
    fn pre_open_close_not_blocked_by_64_sends() -> Result<(), String> {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        let address = listener.local_addr().map_err(|e| e.to_string())?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop_server = Arc::clone(&stop);
        let (send, commands) = mpsc::channel();
        for _ in 0..MAX_PENDING_SENDS {
            send.send(WebSocketCommand::Send {
                text: true,
                data: b"queued".to_vec(),
            })
            .map_err(|e| e.to_string())?;
        }
        send.send(WebSocketCommand::Close {
            code: Some(4003),
            reason: "after 64".to_owned(),
        })
        .map_err(|e| e.to_string())?;

        let server = thread::spawn(move || {
            let mut held = None;
            while !stop_server.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        held = Some(stream);
                        break;
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
            while !stop_server.load(Ordering::Acquire) {
                thread::sleep(Duration::from_millis(10));
            }
            drop(held);
        });
        let started = Instant::now();
        let result = WebSocket.run(
            &format!("ws://{address}"),
            &[],
            &WebSocketSettings::default(),
            commands,
            &|| started.elapsed() < Duration::from_secs(5),
            TransportEvents {
                emit: &mut |_| true,
                sent: None,
            },
        );
        let elapsed = started.elapsed();
        stop.store(true, Ordering::Release);
        let _ = server.join();
        result?;
        assert!(
            elapsed < Duration::from_secs(2),
            "pre-open close after 64 sends stalled for {elapsed:?}"
        );
        Ok(())
    }

    #[test]
    fn pre_open_session_close_exits_before_connect_timeout() -> Result<(), String> {
        use crate::NativeWebSocketEvent;
        use crate::socket::{ConnectionLimiter, READY_CLOSED, SocketSession};
        use impasto::CancelToken;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};

        let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        let address = listener.local_addr().map_err(|e| e.to_string())?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop_server = Arc::clone(&stop);
        let limiter = ConnectionLimiter::default();
        let session = SocketSession::open(
            format!("ws://{address}"),
            Vec::new(),
            WebSocketSettings::default(),
            &limiter,
            Some(Arc::new(WebSocket)),
            None,
        )?;
        let session_close = Arc::clone(&session);
        let server = thread::spawn(move || {
            let mut held = None;
            while !stop_server.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        held = Some(stream);
                        let _ = session_close.close(Some(4002), "cancelled before open".to_owned());
                        break;
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
            while !stop_server.load(Ordering::Acquire) {
                thread::sleep(Duration::from_millis(10));
            }
            drop(held);
        });

        let runtime = tokio::runtime::Runtime::new().map_err(|e| e.to_string())?;
        let (tx, rx) = mpsc::channel();
        let started = Instant::now();
        let stream_res = runtime.block_on(session.start_stream_for_test(tx, CancelToken::new()));
        let elapsed = started.elapsed();
        stop.store(true, Ordering::Release);
        let _ = server.join();
        stream_res?;
        assert!(
            elapsed < Duration::from_secs(2),
            "session pre-open close stalled for {elapsed:?}"
        );
        assert_eq!(session.ready_state(), READY_CLOSED);
        let events: Vec<NativeWebSocketEvent> = rx.try_iter().collect();
        assert!(
            matches!(
                events.as_slice(),
                [NativeWebSocketEvent::Close {
                    code: 4002,
                    reason,
                    clean: false,
                }] if reason == "cancelled before open"
            ),
            "unexpected session close events: {events:?}"
        );
        Ok(())
    }

    #[test]
    fn session_send_followed_by_close_delivers_message_and_emits_close() -> Result<(), String> {
        use crate::NativeWebSocketEvent;
        use crate::socket::{ConnectionLimiter, READY_CLOSED, SocketSession};
        use impasto::CancelToken;
        use std::sync::Arc;

        let listener = TcpListener::bind("127.0.0.1:0").map_err(|error| error.to_string())?;
        listener
            .set_nonblocking(true)
            .map_err(|error| error.to_string())?;
        let address = listener.local_addr().map_err(|error| error.to_string())?;
        let server = thread::spawn(move || -> Result<(), String> {
            let started = Instant::now();
            let stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(error)
                        if error.kind() == std::io::ErrorKind::WouldBlock
                            && started.elapsed() < Duration::from_secs(3) =>
                    {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(error) => return Err(error.to_string()),
                }
            };
            stream
                .set_nonblocking(false)
                .map_err(|error| error.to_string())?;
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .map_err(|error| error.to_string())?;
            let mut socket = tungstenite::accept(stream).map_err(|error| error.to_string())?;
            let first = socket.read().map_err(|error| error.to_string())?;
            assert_eq!(first.to_text().map_err(|error| error.to_string())?, "last");
            let second = socket.read().map_err(|error| error.to_string())?;
            let tungstenite::Message::Close(Some(frame)) = second else {
                return Err(format!("expected close frame after send, got {second:?}"));
            };
            assert_eq!(u16::from(frame.code), 4001);
            assert_eq!(frame.reason.as_str(), "bye");
            Ok(())
        });

        let limiter = ConnectionLimiter::default();
        let session = SocketSession::open(
            format!("ws://{address}"),
            Vec::new(),
            WebSocketSettings::default(),
            &limiter,
            Some(Arc::new(WebSocket)),
            None,
        )?;
        let (tx, rx) = mpsc::channel();
        let client_session = Arc::clone(&session);
        let client = thread::spawn(move || -> Result<Vec<NativeWebSocketEvent>, String> {
            let mut events = Vec::new();
            while let Ok(event) = rx.recv() {
                let is_open = matches!(event, NativeWebSocketEvent::Open { .. });
                events.push(event);
                if is_open {
                    client_session.send_text("last".to_owned())?;
                    client_session.close(Some(4001), "bye".to_owned())?;
                }
            }
            Ok(events)
        });

        let runtime = tokio::runtime::Runtime::new().map_err(|error| error.to_string())?;
        let stream_res = runtime.block_on(session.start_stream_for_test(tx, CancelToken::new()));
        let events = client
            .join()
            .map_err(|_| "WebSocket client helper panicked".to_owned())??;
        let server_res = server
            .join()
            .map_err(|_| "WebSocket fixture panicked".to_owned())?;
        stream_res?;
        server_res?;
        assert_eq!(session.ready_state(), READY_CLOSED);
        assert_eq!(limiter.active_count(), 0);
        assert!(
            matches!(
                events.as_slice(),
                [
                    NativeWebSocketEvent::Open { protocol },
                    NativeWebSocketEvent::Close {
                        code: 4001,
                        reason,
                        clean: false,
                    }
                ] if protocol.is_empty() && reason == "bye"
            ),
            "unexpected session events: {events:?}"
        );
        Ok(())
    }
}
