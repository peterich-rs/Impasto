//! Process log dispatcher. Call sites emit `tracing` events; this layer filters
//! once and fans out to the platform-native log channel and diagnostics stores.

use std::fmt::Write as _;
#[cfg(not(any(target_vendor = "apple", target_os = "android", target_env = "ohos")))]
use std::io::{self, Write as _};
#[cfg(not(any(target_vendor = "apple", target_os = "android", target_env = "ohos")))]
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, LazyLock, Mutex, OnceLock, RwLock, Weak};
#[cfg(not(any(target_vendor = "apple", target_os = "android", target_env = "ohos")))]
use std::thread;

#[cfg(target_vendor = "apple")]
use rustc_hash::FxHashMap;
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::subscriber::Interest;
use tracing::{Level, Metadata, Subscriber};
use tracing_subscriber::Layer;
use tracing_subscriber::filter::{LevelFilter, Targets};
use tracing_subscriber::layer::{Context, Filter};
use tracing_subscriber::prelude::*;
use tracing_subscriber::registry::LookupSpan;

use crate::host::diagnostics::{DiagnosticsStore, LogEntry, LogSource};

#[cfg(target_vendor = "apple")]
const APPLE_LOG_SUBSYSTEM: &str = "org.impasto";

#[cfg(any(test, target_os = "android", target_env = "ohos"))]
const ANDROID_MAX_LOG_BYTES: usize = 4000;

#[cfg(not(any(target_vendor = "apple", target_os = "android", target_env = "ohos")))]
const CONSOLE_QUEUE: usize = 1024;

/// One filtered event. Sinks must not filter again.
struct LogRecord {
    level: Level,
    target: &'static str,
    message: String,
    fields: Vec<(&'static str, String)>,
    frame: Option<u64>,
}

/// A place an already-filtered event is written.
trait LogSink: Send + Sync {
    /// Writes one already-filtered event without blocking the caller.
    fn write(&self, record: &LogRecord);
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
struct LogLayer {
    sinks: Vec<Arc<dyn LogSink>>,
}

impl LogLayer {
    fn new(sinks: Vec<Arc<dyn LogSink>>) -> Self {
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
        for sink in &self.sinks {
            sink.write(&record);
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

#[cfg(any(
    test,
    not(any(target_vendor = "apple", target_os = "android", target_env = "ohos"))
))]
fn format_line(record: &LogRecord) -> String {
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

/// Message, fields, and frame without target/level columns.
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
struct DevChannelLogSink(Arc<crate::host::dev_channel::Development>);

#[cfg(debug_assertions)]
impl LogSink for DevChannelLogSink {
    fn write(&self, record: &LogRecord) {
        if self.0.accepts(record.level, record.target) {
            self.0.record(
                record.level,
                record.target,
                &message_with_fields(record),
                record.frame,
            );
        }
    }
}

#[cfg(debug_assertions)]
fn message_with_fields(record: &LogRecord) -> String {
    let mut message = record.message.clone();
    for (name, value) in &record.fields {
        let _ = write!(message, " {name}={value}");
    }
    message
}

/// Platform-native system log sink:
/// - macOS / iOS: Apple Unified Logging (`os_log`) via `oslog`
/// - Android: `logcat` via `android_log-sys`
/// - OpenHarmony: HiLog via `libhilog_ndk.z.so`
/// - Other platforms: non-blocking stdout / stderr
struct PlatformLogSink;

impl LogSink for PlatformLogSink {
    #[cfg(target_vendor = "apple")]
    fn write(&self, record: &LogRecord) {
        apple_log(record);
    }

    #[cfg(target_os = "android")]
    fn write(&self, record: &LogRecord) {
        android_log(record);
    }

    #[cfg(target_env = "ohos")]
    fn write(&self, record: &LogRecord) {
        ohos_log(record);
    }

    #[cfg(not(any(target_vendor = "apple", target_os = "android", target_env = "ohos")))]
    fn write(&self, record: &LogRecord) {
        #[cfg(debug_assertions)]
        if crate::host::dev_channel::current().is_some_and(|development| {
            development.suppress_console() && development.accepts(record.level, record.target)
        }) {
            return;
        }
        stdio_log(record.level, &format_line(record));
    }
}

#[cfg(target_vendor = "apple")]
fn apple_log(record: &LogRecord) {
    let category = if record.target.is_empty() {
        "impasto"
    } else {
        record.target
    };
    let level = apple_log_level(record.level);
    let message = format_apple_message(record);
    with_apple_logger(category, |logger| logger.with_level(level, &message));
}

#[cfg(target_vendor = "apple")]
fn apple_log_level(level: Level) -> oslog::Level {
    match level {
        // Reserve OS_LOG_TYPE_FAULT for unrecoverable OS/system faults; map
        // both WARN and ERROR to OS_LOG_TYPE_ERROR and preserve exact level in text.
        Level::ERROR | Level::WARN => oslog::Level::Error,
        Level::INFO => oslog::Level::Default,
        Level::DEBUG => oslog::Level::Info,
        Level::TRACE => oslog::Level::Debug,
    }
}

#[cfg(target_vendor = "apple")]
fn format_apple_message(record: &LogRecord) -> String {
    format!("{} {}", record.level.as_str(), format_body(record))
}

#[cfg(target_vendor = "apple")]
fn with_apple_logger(category: &'static str, emit: impl FnOnce(&oslog::OsLog)) {
    static LOGGERS: OnceLock<RwLock<FxHashMap<&'static str, oslog::OsLog>>> = OnceLock::new();
    let registry = LOGGERS.get_or_init(|| RwLock::new(FxHashMap::default()));
    {
        let map = registry.read().unwrap_or_else(|e| e.into_inner());
        if let Some(logger) = map.get(category) {
            emit(logger);
            return;
        }
    }
    let mut map = registry.write().unwrap_or_else(|e| e.into_inner());
    let logger = map
        .entry(category)
        .or_insert_with(|| oslog::OsLog::new(APPLE_LOG_SUBSYSTEM, category));
    emit(logger);
}

#[cfg(target_os = "android")]
#[allow(unsafe_code, reason = "logcat uses NDK liblog __android_log_write")]
fn android_log(record: &LogRecord) {
    use android_log_sys::{__android_log_write, LogPriority, c_int};

    let priority = match record.level {
        Level::ERROR => LogPriority::ERROR,
        Level::WARN => LogPriority::WARN,
        Level::INFO => LogPriority::INFO,
        Level::DEBUG => LogPriority::DEBUG,
        Level::TRACE => LogPriority::VERBOSE,
    } as c_int;
    let tag = c_bytes(if record.target.is_empty() {
        "impasto"
    } else {
        record.target
    });
    let body = format_body(record);
    for chunk in split_utf8_chunks(&body, ANDROID_MAX_LOG_BYTES) {
        let text = c_bytes(chunk);
        // SAFETY: both buffers are NUL-terminated and live until this call returns.
        unsafe {
            __android_log_write(priority, tag.as_ptr().cast(), text.as_ptr().cast());
        }
    }
}

#[cfg(target_env = "ohos")]
const OHOS_LOG_QUEUE: usize = 512;

#[cfg(target_env = "ohos")]
#[allow(unsafe_code, reason = "HiLog uses NDK libhilog_ndk.z.so OH_LOG_Print")]
fn ohos_log_write_sync(level: Level, target: &'static str, body: &str) {
    use std::ffi::{c_char, c_int, c_uint};

    const LOG_APP: c_int = 0;
    const LOG_DEBUG: c_int = 3;
    const LOG_INFO: c_int = 4;
    const LOG_WARN: c_int = 5;
    const LOG_ERROR: c_int = 6;
    const IMPASTO_DOMAIN: c_uint = 0xD001;

    type OhLogPrintFn =
        unsafe extern "C" fn(c_int, c_int, c_uint, *const c_char, *const c_char, ...) -> c_int;

    struct HiLogApi {
        _lib: libloading::Library,
        print: OhLogPrintFn,
    }

    static HILOG: OnceLock<Option<HiLogApi>> = OnceLock::new();
    let api = HILOG.get_or_init(|| {
        // SAFETY: `libhilog_ndk.z.so` is an OpenHarmony NDK system library kept alive in `HILOG`.
        unsafe {
            let lib = libloading::Library::new("libhilog_ndk.z.so").ok()?;
            let print = *lib.get::<OhLogPrintFn>(b"OH_LOG_Print\0").ok()?;
            Some(HiLogApi { _lib: lib, print })
        }
    });
    let Some(api) = api.as_ref() else {
        return;
    };

    let hilog_level = match level {
        Level::ERROR => LOG_ERROR,
        Level::WARN => LOG_WARN,
        Level::INFO => LOG_INFO,
        Level::DEBUG | Level::TRACE => LOG_DEBUG,
    };
    let tag = c_bytes(if target.is_empty() { "impasto" } else { target });
    for chunk in split_utf8_chunks(body, ANDROID_MAX_LOG_BYTES) {
        let text = c_bytes(chunk);
        // SAFETY: `tag`, format literal `%{public}s`, and `text` are valid NUL-terminated C strings.
        unsafe {
            (api.print)(
                LOG_APP,
                hilog_level,
                IMPASTO_DOMAIN,
                tag.as_ptr().cast(),
                c"%{public}s".as_ptr(),
                text.as_ptr().cast::<c_char>(),
            );
        }
    }
}

#[cfg(target_env = "ohos")]
fn ohos_log_sender() -> Option<&'static std::sync::mpsc::SyncSender<(Level, &'static str, String)>>
{
    static SENDER: OnceLock<Option<std::sync::mpsc::SyncSender<(Level, &'static str, String)>>> =
        OnceLock::new();
    SENDER
        .get_or_init(|| {
            let (tx, rx) =
                std::sync::mpsc::sync_channel::<(Level, &'static str, String)>(OHOS_LOG_QUEUE);
            let spawned = std::thread::Builder::new()
                .name("impasto-hilog".into())
                .spawn(move || {
                    embedder::plugin::thread::apply_thread_role(
                        embedder::plugin::thread::ThreadRole::Background,
                    );
                    while let Ok((level, target, body)) = rx.recv() {
                        ohos_log_write_sync(level, target, &body);
                    }
                });
            spawned.ok().map(|_| tx)
        })
        .as_ref()
}

#[cfg(target_env = "ohos")]
fn ohos_log(record: &LogRecord) {
    let body = format_body(record);
    // Write WARN/ERROR synchronously so crash context is never lost; offload INFO/DEBUG/TRACE
    // to a bounded background thread so UI and Raster hot paths never stall on hilogd socket I/O.
    if record.level <= Level::WARN {
        ohos_log_write_sync(record.level, record.target, &body);
        return;
    }
    if let Some(tx) = ohos_log_sender() {
        let _ = tx.try_send((record.level, record.target, body));
    } else {
        ohos_log_write_sync(record.level, record.target, &body);
    }
}

#[cfg(any(target_os = "android", target_env = "ohos"))]
fn c_bytes(text: &str) -> Vec<u8> {
    let mut bytes = text.replace('\0', " ").into_bytes();
    bytes.push(0);
    bytes
}

#[cfg(any(test, target_os = "android", target_env = "ohos"))]
fn split_utf8_chunks(mut text: &str, max_bytes: usize) -> Vec<&str> {
    if text.is_empty() || max_bytes == 0 {
        return vec![text];
    }
    let mut chunks = Vec::new();
    while !text.is_empty() {
        if text.len() <= max_bytes {
            chunks.push(text);
            break;
        }
        let mut split = max_bytes;
        while split > 0 && !text.is_char_boundary(split) {
            split -= 1;
        }
        if split == 0 {
            split = text.chars().next().map_or(text.len(), char::len_utf8);
        }
        let (head, tail) = text.split_at(split);
        chunks.push(head);
        text = tail;
    }
    chunks
}

#[cfg(not(any(target_vendor = "apple", target_os = "android", target_env = "ohos")))]
fn stdio_log(level: Level, line: &str) {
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

#[cfg(not(any(target_vendor = "apple", target_os = "android", target_env = "ohos")))]
fn console_sender() -> Option<&'static SyncSender<(bool, String)>> {
    static SENDER: OnceLock<Option<SyncSender<(bool, String)>>> = OnceLock::new();
    SENDER
        .get_or_init(|| {
            let (tx, rx) = mpsc::sync_channel::<(bool, String)>(CONSOLE_QUEUE);
            let spawned = thread::Builder::new()
                .name("impasto-console".into())
                .spawn(move || {
                    embedder::plugin::thread::apply_thread_role(
                        embedder::plugin::thread::ThreadRole::Background,
                    );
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
    let at_ms = crate::host::timing::mono_ms();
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
    fn write(&self, record: &LogRecord) {
        dispatch_log_to_stores(record);
    }
}

/// Routes QuickJS `console.*` output and unhandled rejections into the tracing subscriber.
pub fn console_log() -> crate::host::ConsoleLog {
    Box::new(|level, message| {
        // QuickJS console levels: 0 log, 1 info, 2 warn, 3 error, 4 debug.
        if message.starts_with("unhandled rejection:") {
            tracing::error!(target: "impasto::script::promise", "{message}");
            return;
        }
        match level {
            3 => tracing::error!(target: "impasto::script::console", "{message}"),
            2 => tracing::warn!(target: "impasto::script::console", "{message}"),
            4 => tracing::debug!(target: "impasto::script::console", "{message}"),
            _ => tracing::info!(target: "impasto::script::console", "{message}"),
        }
    })
}

/// Installs the process subscriber once and registers `devtools` for log fan-out.
pub fn install(devtools: Option<Arc<DiagnosticsStore>>) {
    if let Some(devtools) = devtools {
        register_store(devtools);
    }
    if INSTALLED.set(()).is_err() {
        return;
    }
    let mut sinks: Vec<Arc<dyn LogSink>> =
        vec![Arc::new(PlatformLogSink), Arc::new(DiagnosticsStoreSink)];
    #[cfg(debug_assertions)]
    if let Some(development) = crate::host::dev_channel::current() {
        sinks.push(Arc::new(DevChannelLogSink(Arc::clone(development))));
    }
    let subscriber = tracing_subscriber::Registry::default()
        .with(LogLayer::new(sinks).with_filter(LogFilter))
        .with(crate::host::diagnostics::system_trace::layer())
        .with(crate::host::diagnostics::timeline::layer());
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
    #[cfg(target_env = "ohos")]
    {
        Level::INFO
    }
    #[cfg(not(target_env = "ohos"))]
    {
        if cfg!(debug_assertions) {
            Level::TRACE
        } else {
            Level::INFO
        }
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
    fn split_utf8_chunks_preserves_multibyte_boundaries() {
        let text = "abc你好世界xyz";
        let chunks = split_utf8_chunks(text, 5);
        assert_eq!(chunks, vec!["abc", "你", "好", "世", "界xy", "z"]);
        assert_eq!(chunks.concat(), text);
        assert!(chunks.iter().all(|chunk| chunk.len() <= 5));
        assert_eq!(split_utf8_chunks("", ANDROID_MAX_LOG_BYTES), vec![""]);
    }

    #[cfg(target_vendor = "apple")]
    #[test]
    fn apple_message_preserves_level_and_structured_fields() {
        let record = LogRecord {
            level: Level::WARN,
            target: "impasto::layout",
            message: "overflow".to_owned(),
            fields: vec![("axis", "horizontal".to_owned())],
            frame: Some(7),
        };
        assert_eq!(
            format_apple_message(&record),
            "WARN overflow axis=horizontal frame=7"
        );
        assert!(matches!(apple_log_level(Level::ERROR), oslog::Level::Error));
        assert!(matches!(apple_log_level(Level::WARN), oslog::Level::Error));
        assert!(matches!(
            apple_log_level(Level::INFO),
            oslog::Level::Default
        ));
        assert!(matches!(apple_log_level(Level::DEBUG), oslog::Level::Info));
        assert!(matches!(apple_log_level(Level::TRACE), oslog::Level::Debug));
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
        install(Some(Arc::clone(&store2)));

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
