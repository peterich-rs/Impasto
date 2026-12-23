//! Process log dispatcher. Call sites emit `tracing` events. This layer
//! filters once and hands the same record to every sink.

use std::fmt::Write as _;
#[cfg(not(target_os = "android"))]
use std::io::{self, Write as _};
#[cfg(not(target_os = "ios"))]
use std::sync::atomic::{AtomicU64, Ordering};
// The console worker runs on every host except Android, including iOS.
// The xlog worker runs on every host except iOS. Atomics and `TrySendError` are xlog-only.
#[cfg(not(target_os = "ios"))]
use std::sync::mpsc::TrySendError;
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, LazyLock, Mutex, OnceLock, RwLock, Weak};
use std::thread;

use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::subscriber::Interest;
use tracing::{Level, Metadata, Subscriber};
use tracing_subscriber::Layer;
use tracing_subscriber::filter::{LevelFilter, Targets};
use tracing_subscriber::layer::{Context, Filter};
use tracing_subscriber::prelude::*;
use tracing_subscriber::registry::LookupSpan;

use crate::diagnostics::{DiagnosticsStore, LogEntry, LogSource};

#[cfg(not(target_os = "ios"))]
const XLOG_QUEUE: usize = 256;
#[cfg(not(target_os = "android"))]
const CONSOLE_QUEUE: usize = 1024;

/// One filtered event. Sinks must not filter again.
pub struct LogRecord {
    pub level: Level,
    pub target: &'static str,
    pub message: String,
    pub fields: Vec<(&'static str, String)>,
    pub frame: Option<u64>,
}

/// A place an already-filtered event is written.
pub trait LogSink: Send + Sync {
    /// `line` is the same text every sink sees. Do not block the caller.
    fn write(&self, record: &LogRecord, line: &str);
}

#[derive(Clone, Copy)]
struct FrameTag(u64);

struct LogFilter;

impl<S> Filter<S> for LogFilter {
    fn enabled(&self, metadata: &Metadata<'_>, _cx: &Context<'_, S>) -> bool {
        if metadata.is_span() {
            return metadata.fields().field("frame").is_some();
        }
        if metadata.fields().field("trace_event").is_some() {
            return false;
        }
        lock(shared_filter()).would_enable(metadata.target(), metadata.level())
    }

    fn callsite_enabled(&self, metadata: &'static Metadata<'static>) -> Interest {
        if metadata.is_span() {
            if metadata.fields().field("frame").is_some() {
                Interest::always()
            } else {
                Interest::never()
            }
        } else if metadata.fields().field("trace_event").is_none()
            && lock(shared_filter()).would_enable(metadata.target(), metadata.level())
        {
            Interest::always()
        } else {
            Interest::never()
        }
    }
}

/// Filters with the process [`Targets`] and fans out to the installed sinks.
pub struct LogLayer {
    sinks: Vec<Arc<dyn LogSink>>,
}

impl LogLayer {
    pub fn new(sinks: Vec<Arc<dyn LogSink>>) -> Self {
        Self { sinks }
    }
}

impl<S> Layer<S> for LogLayer
where
    S: Subscriber + for<'a> LookupSpan<'a>,
{
    fn on_new_span(&self, attrs: &Attributes<'_>, id: &Id, ctx: Context<'_, S>) {
        let mut visitor = FrameVisitor::default();
        attrs.record(&mut visitor);
        if let Some(frame) = visitor.frame
            && let Some(span) = ctx.span(id)
        {
            span.extensions_mut().insert(FrameTag(frame));
        }
    }

    fn on_record(&self, id: &Id, values: &Record<'_>, ctx: Context<'_, S>) {
        let mut visitor = FrameVisitor::default();
        values.record(&mut visitor);
        if let Some(frame) = visitor.frame
            && let Some(span) = ctx.span(id)
        {
            span.extensions_mut().insert(FrameTag(frame));
        }
    }

    fn on_event(&self, event: &tracing::Event<'_>, ctx: Context<'_, S>) {
        let mut visitor = FieldVisitor::default();
        event.record(&mut visitor);
        let frame = ctx.event_scope(event).and_then(|scope| {
            scope
                .into_iter()
                .find_map(|span| span.extensions().get::<FrameTag>().map(|tag| tag.0))
        });
        let record = LogRecord {
            level: *event.metadata().level(),
            target: event.metadata().target(),
            message: visitor.message,
            fields: visitor.fields,
            frame,
        };
        let line = format_line(&record);
        for sink in &self.sinks {
            sink.write(&record, &line);
        }
    }
}

#[derive(Default)]
struct FrameVisitor {
    frame: Option<u64>,
}

impl Visit for FrameVisitor {
    fn record_u64(&mut self, field: &Field, value: u64) {
        if field.name() == "frame" {
            self.frame = Some(value);
        }
    }

    fn record_debug(&mut self, _field: &Field, _value: &dyn std::fmt::Debug) {}
}

#[derive(Default)]
struct FieldVisitor {
    message: String,
    fields: Vec<(&'static str, String)>,
}

impl Visit for FieldVisitor {
    fn record_str(&mut self, field: &Field, value: &str) {
        self.store(field, value.to_owned());
    }

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        self.store(field, format!("{value:?}"));
    }

    fn record_i64(&mut self, field: &Field, value: i64) {
        self.store(field, value.to_string());
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        self.store(field, value.to_string());
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        self.store(field, value.to_string());
    }

    fn record_f64(&mut self, field: &Field, value: f64) {
        self.store(field, format!("{value}"));
    }
}

impl FieldVisitor {
    fn store(&mut self, field: &Field, value: String) {
        if field.name() == "message" {
            self.message = value;
            return;
        }
        if field.name() == "frame" {
            return;
        }
        self.fields.push((field.name(), value));
    }
}

pub fn format_line(record: &LogRecord) -> String {
    let mut out = String::new();
    let _ = write!(
        out,
        "{} {} {}",
        record.level.as_str(),
        record.target,
        format_body(record)
    );
    out
}

/// Message, fields, and frame. Android logcat already has a level column and uses the target as the tag.
fn format_body(record: &LogRecord) -> String {
    let mut out = record.message.clone();
    for (name, value) in &record.fields {
        out.push(' ');
        out.push_str(name);
        out.push('=');
        push_value(&mut out, value);
    }
    if let Some(frame) = record.frame {
        let _ = write!(out, " frame={frame}");
    }
    out
}

fn push_value(out: &mut String, raw: &str) {
    let quote = raw.is_empty()
        || raw
            .chars()
            .any(|c| c.is_whitespace() || c == '"' || c == '=');
    if !quote {
        out.push_str(raw);
        return;
    }
    out.push('"');
    for c in raw.chars() {
        if c == '"' || c == '\\' {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
}

#[cfg(debug_assertions)]
struct DevChannelLogSink(Arc<crate::dev_channel::Development>);

#[cfg(debug_assertions)]
impl LogSink for DevChannelLogSink {
    fn write(&self, record: &LogRecord, _line: &str) {
        if self.0.accepts(record) {
            self.0.record(record);
        }
    }
}

#[cfg(debug_assertions)]
pub(crate) fn message_with_fields(record: &LogRecord) -> String {
    let mut message = record.message.clone();
    for (name, value) in &record.fields {
        let _ = write!(message, " {name}={value}");
    }
    message
}

/// stdout / stderr, or Android logcat. Does not filter.
pub struct ConsoleSink;

impl LogSink for ConsoleSink {
    #[cfg(target_os = "android")]
    fn write(&self, record: &LogRecord, _line: &str) {
        android_log(record);
    }

    #[cfg(not(target_os = "android"))]
    fn write(&self, record: &LogRecord, line: &str) {
        #[cfg(debug_assertions)]
        if crate::dev_channel::current().is_some_and(|development| {
            development.suppress_console() && development.accepts(record)
        }) {
            return;
        }
        desktop_log(record.level, line);
    }
}

#[cfg(not(target_os = "android"))]
fn desktop_log(level: Level, line: &str) {
    let is_stderr = level <= Level::WARN;
    if let Some(tx) = console_sender() {
        let _ = tx.try_send((is_stderr, line.to_owned()));
        return;
    }
    if is_stderr {
        let _ = writeln!(io::stderr(), "{line}");
    } else {
        let _ = writeln!(io::stdout(), "{line}");
    }
}

#[cfg(not(target_os = "android"))]
fn console_sender() -> Option<&'static SyncSender<(bool, String)>> {
    static SENDER: OnceLock<Option<SyncSender<(bool, String)>>> = OnceLock::new();
    SENDER
        .get_or_init(|| {
            let (tx, rx) = mpsc::sync_channel::<(bool, String)>(CONSOLE_QUEUE);
            let spawned = thread::Builder::new()
                .name("impasto-console".into())
                .spawn(move || {
                    impasto::thread::apply_thread_role(impasto::thread::ThreadRole::Background);
                    let mut out = io::BufWriter::new(io::stdout());
                    let mut err = io::BufWriter::new(io::stderr());
                    while let Ok(first) = rx.recv() {
                        let mut wrote_out = false;
                        let mut wrote_err = false;
                        let mut write_one = |(is_stderr, line): (bool, String)| {
                            if is_stderr {
                                let _ = writeln!(err, "{line}");
                                wrote_err = true;
                            } else {
                                let _ = writeln!(out, "{line}");
                                wrote_out = true;
                            }
                        };
                        write_one(first);
                        while let Ok(next) = rx.try_recv() {
                            write_one(next);
                        }
                        if wrote_out {
                            let _ = out.flush();
                        }
                        if wrote_err {
                            let _ = err.flush();
                        }
                    }
                });
            spawned.ok().map(|_| tx)
        })
        .as_ref()
}

#[cfg(target_os = "android")]
#[allow(unsafe_code, reason = "logcat is the NDK __android_log_write entry")]
fn android_log(record: &LogRecord) {
    let priority: i32 = match record.level {
        Level::ERROR => 6,
        Level::WARN => 5,
        Level::INFO => 4,
        Level::DEBUG => 3,
        Level::TRACE => 2,
    };
    let mut tag = c_bytes(record.target);
    if tag.len() == 1 {
        tag.splice(0..0, b"impasto".iter().copied());
    }
    let text = c_bytes(&format_body(record));
    unsafe extern "C" {
        fn __android_log_write(priority: i32, tag: *const i8, text: *const i8) -> i32;
    }
    // SAFETY: both buffers are NUL-terminated and live until this call returns.
    unsafe {
        __android_log_write(priority, tag.as_ptr().cast(), text.as_ptr().cast());
    }
}

#[cfg(target_os = "android")]
fn c_bytes(text: &str) -> Vec<u8> {
    let mut bytes = text.replace('\0', " ").into_bytes();
    bytes.push(0);
    bytes
}

/// File sink. The render thread only enqueues. `mars-xlog` runs on a worker.
#[cfg(not(target_os = "ios"))]
pub struct XlogSink {
    tx: SyncSender<String>,
    dropped: Arc<AtomicU64>,
}

#[cfg(not(target_os = "ios"))]
impl XlogSink {
    pub fn open(dir: &std::path::Path) -> Option<Self> {
        let dir = dir.to_str()?;
        let config =
            mars_xlog::XlogConfig::new(dir, "impasto").mode(mars_xlog::AppenderMode::Async);
        let layout =
            mars_xlog::Layout::pieces([mars_xlog::Piece::Message, mars_xlog::Piece::Literal("\n")]);
        let logger =
            mars_xlog::Xlog::init_with_layout(config, mars_xlog::LogLevel::Verbose, layout).ok()?;
        let (tx, rx) = mpsc::sync_channel(XLOG_QUEUE);
        let dropped = Arc::new(AtomicU64::new(0));
        let dropped_worker = Arc::clone(&dropped);
        let spawned = thread::Builder::new()
            .name("impasto-xlog".into())
            .spawn(move || {
                impasto::thread::apply_thread_role(impasto::thread::ThreadRole::Background);
                while let Ok(line) = rx.recv() {
                    let missed = dropped_worker.swap(0, Ordering::Relaxed);
                    if missed > 0 {
                        logger.log(
                            mars_xlog::LogLevel::Verbose,
                            None,
                            format!("WARN impasto::shell xlog queue dropped {missed}"),
                        );
                    }
                    logger.log(mars_xlog::LogLevel::Verbose, None, line);
                }
            });
        spawned.ok()?;
        Some(Self { tx, dropped })
    }
}

#[cfg(not(target_os = "ios"))]
impl LogSink for XlogSink {
    fn write(&self, _record: &LogRecord, line: &str) {
        match self.tx.try_send(line.to_owned()) {
            Ok(()) => {}
            Err(TrySendError::Full(_)) | Err(TrySendError::Disconnected(_)) => {
                self.dropped.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

static INSTALLED: OnceLock<()> = OnceLock::new();
static LOG_HUBS: LazyLock<RwLock<Vec<Weak<DiagnosticsStore>>>> =
    LazyLock::new(|| RwLock::new(Vec::new()));

fn register_store(store: Arc<DiagnosticsStore>) {
    let mut hubs = LOG_HUBS
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    hubs.retain(|entry| entry.strong_count() > 0);
    let weak = Arc::downgrade(&store);
    if !hubs.iter().any(|entry| entry.ptr_eq(&weak)) {
        hubs.push(weak);
    }
}

fn dispatch_log_to_stores(record: &LogRecord) {
    let hubs: Vec<Arc<DiagnosticsStore>> = {
        let guard = LOG_HUBS
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.iter().filter_map(Weak::upgrade).collect()
    };
    if hubs.is_empty() {
        return;
    }
    let at_ms = crate::timing::mono_ms();
    let source = LogSource::from_target(record.target);
    for store in hubs {
        store.push_log(LogEntry {
            seq: 0,
            at_ms,
            level: record.level,
            source,
            target: record.target,
            message: record.message.clone(),
            fields: record.fields.clone(),
            frame: record.frame,
        });
    }
}

struct DiagnosticsStoreSink;

impl LogSink for DiagnosticsStoreSink {
    fn write(&self, record: &LogRecord, _line: &str) {
        dispatch_log_to_stores(record);
    }
}

/// Installs the process subscriber once and registers `devtools` for log fan-out.
/// The optional file sink is available on desktop and Android.
pub fn install(log_dir: Option<&std::path::Path>, devtools: Option<Arc<DiagnosticsStore>>) {
    if let Some(devtools) = devtools {
        register_store(devtools);
    }
    if INSTALLED.set(()).is_err() {
        return;
    }
    let mut sinks: Vec<Arc<dyn LogSink>> =
        vec![Arc::new(ConsoleSink), Arc::new(DiagnosticsStoreSink)];
    #[cfg(target_os = "ios")]
    let _ = log_dir;
    #[cfg(not(target_os = "ios"))]
    if let Some(dir) = log_dir
        && std::fs::create_dir_all(dir).is_ok()
        && let Some(file) = XlogSink::open(dir)
    {
        sinks.push(Arc::new(file));
    }
    #[cfg(debug_assertions)]
    if let Some(development) = crate::dev_channel::current() {
        sinks.push(Arc::new(DevChannelLogSink(Arc::clone(development))));
    }
    let subscriber = tracing_subscriber::Registry::default()
        .with(LogLayer::new(sinks).with_filter(LogFilter))
        .with(crate::diagnostics::system_trace::layer())
        .with(crate::diagnostics::timeline::layer());
    let _ = tracing::subscriber::set_global_default(subscriber);
}

/// Replaces the process filter and rebuilds callsite interest.
///
/// Pass a whole [`Targets`] (`with_default` plus any `with_target`). The lock
/// is dropped before the rebuild, because `register_callsite` reads it.
pub fn set_log_targets(targets: Targets) {
    {
        let mut slot = lock(shared_filter());
        *slot = targets;
    }
    tracing::callsite::rebuild_interest_cache();
}

/// `info`, or `info,impasto::render=warn` when a prefix is set. For display.
pub fn log_filter_text() -> String {
    format_targets(&lock(shared_filter()))
}

fn shared_filter() -> &'static Mutex<Targets> {
    static FILTER: OnceLock<Mutex<Targets>> = OnceLock::new();
    FILTER.get_or_init(|| Mutex::new(Targets::new().with_default(default_level())))
}

fn default_level() -> Level {
    if cfg!(debug_assertions) {
        Level::TRACE
    } else {
        Level::INFO
    }
}

fn format_targets(targets: &Targets) -> String {
    let mut specific: Vec<(&str, LevelFilter)> = targets.iter().collect();
    specific.sort_by(|left, right| left.0.cmp(right.0));
    let mut parts = Vec::new();
    if let Some(level) = targets.default_level() {
        parts.push(level.to_string());
    }
    for (target, level) in specific {
        parts.push(format!("{target}={level}"));
    }
    if parts.is_empty() {
        "off".to_owned()
    } else {
        parts.join(",")
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_quotes_values_with_spaces() {
        let record = LogRecord {
            level: Level::WARN,
            target: "impasto::layout",
            message: "overflow".to_owned(),
            fields: vec![
                ("axis", "horizontal".to_owned()),
                ("note", "a b".to_owned()),
            ],
            frame: Some(12),
        };
        assert_eq!(
            format_line(&record),
            "WARN impasto::layout overflow axis=horizontal note=\"a b\" frame=12"
        );
    }

    #[test]
    fn tighter_target_hides_info_under_that_prefix() {
        let targets = Targets::new()
            .with_default(Level::INFO)
            .with_target("impasto::render", LevelFilter::WARN);
        assert!(targets.would_enable("impasto::shell", &Level::INFO));
        assert!(!targets.would_enable("impasto::shell", &Level::DEBUG));
        assert!(targets.would_enable("impasto::render", &Level::WARN));
        assert!(!targets.would_enable("impasto::render", &Level::INFO));
        assert!(!targets.would_enable("impasto::render::gpu", &Level::INFO));
        assert_eq!(format_targets(&targets), "info,impasto::render=warn");
    }

    #[test]
    fn set_log_targets_replaces_the_process_filter() {
        let previous = lock(shared_filter()).clone();
        let _restore = Restore(previous);
        set_log_targets(
            Targets::new()
                .with_default(Level::DEBUG)
                .with_target("impasto::shell", LevelFilter::ERROR),
        );
        let targets = lock(shared_filter());
        assert!(targets.would_enable("impasto::render", &Level::DEBUG));
        assert!(!targets.would_enable("impasto::shell", &Level::WARN));
        assert_eq!(format_targets(&targets), "debug,impasto::shell=error");
    }

    struct Restore(Targets);

    impl Drop for Restore {
        fn drop(&mut self) {
            set_log_targets(self.0.clone());
        }
    }

    #[test]
    fn second_window_hub_receives_logs_after_first_window_drops() {
        let store1 = Arc::new(DiagnosticsStore::new());
        let weak1 = Arc::downgrade(&store1);
        register_store(Arc::clone(&store1));
        assert!(weak1.upgrade().is_some());
        drop(store1);
        assert!(weak1.upgrade().is_none());

        let store2 = Arc::new(DiagnosticsStore::new());
        install(None, Some(Arc::clone(&store2)));

        let record = LogRecord {
            level: Level::INFO,
            target: "impasto::shell",
            message: "window-two-log".to_owned(),
            fields: Vec::new(),
            frame: None,
        };
        dispatch_log_to_stores(&record);

        let (_, logs) = store2.logs_since(0);
        assert!(logs.iter().any(|entry| entry.message == "window-two-log"));
        let registry = LOG_HUBS
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        assert!(!registry.iter().any(|entry| entry.ptr_eq(&weak1)));
    }
}
