//! Explicit host, telemetry, tracing, and DevTools configuration injected via [`crate::Boot`].
//!
//! Library code in `impasto-embedder` never reads process environment variables directly;
//! platform entry points parse environment overrides at the process boundary via
//! [`HostConfig::from_lookup`].

use std::ffi::OsString;
use std::path::PathBuf;

use crate::diagnostics::store::CaptureOptions;
use crate::diagnostics::telemetry::TelemetryProfile;
use crate::diagnostics::timeline::TraceDetail;

/// Explicit runtime configuration attached to [`crate::Boot`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostConfig {
    /// Whether off-thread compositor animation mode is allowed on split pipelines.
    pub compositor_enabled: bool,
    /// Emit periodic FPS summary logs from the presentation thread.
    pub fps_reporter: bool,
    /// Optional JSONL file path for per-frame FPS telemetry series (`IMPASTO_FPS_OUT`).
    pub fps_output_path: Option<PathBuf>,
    /// Emit a single structured startup-to-first-frame timing summary line to stderr.
    pub startup_timing: bool,
    /// Optional startup Perfetto trace export path (runs a 5-second startup capture).
    pub trace_output_path: Option<PathBuf>,
    /// Capture detail and GPU timing options for startup and on-demand traces.
    pub trace_capture: TraceCaptureConfig,
    /// Explicit telemetry profile override (`None` lets host defaults apply).
    pub telemetry_profile: Option<TelemetryProfile>,
    /// Whether any telemetry env override was explicitly present (even if unrecognized).
    pub telemetry_explicit: bool,
    /// Opt in to unredacted HTTP headers in debug builds (release builds always redact).
    pub raw_headers: bool,
    /// Optional dump output path surfaced to the DevTools platform panel.
    pub dump_path: Option<String>,
    /// Remote DevTools server, discovery, and source-opening configuration.
    pub devtools: DevtoolsConfig,
}

impl Default for HostConfig {
    fn default() -> Self {
        Self {
            compositor_enabled: true,
            fps_reporter: false,
            fps_output_path: None,
            startup_timing: false,
            trace_output_path: None,
            trace_capture: TraceCaptureConfig::default(),
            telemetry_profile: None,
            telemetry_explicit: false,
            raw_headers: false,
            dump_path: None,
            devtools: DevtoolsConfig::default(),
        }
    }
}

/// Trace capture granularity and GPU timing collection options.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TraceCaptureConfig {
    pub detail: TraceDetail,
    pub gpu: bool,
}

impl Default for TraceCaptureConfig {
    fn default() -> Self {
        Self {
            detail: TraceDetail::Stages,
            gpu: true,
        }
    }
}

impl TraceCaptureConfig {
    pub(crate) fn to_capture_options(self) -> CaptureOptions {
        CaptureOptions {
            detail: self.detail,
            gpu: self.gpu,
            js_sampling: self.detail == TraceDetail::Detailed,
        }
    }
}

/// Controls whether the loopback DevTools server starts automatically.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DevtoolsMode {
    Disabled,
    #[default]
    Auto,
    Enabled,
}

/// URL scheme used when opening source locations from DevTools on macOS.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EditorScheme {
    #[default]
    VsCode,
    Cursor,
    Zed,
}

impl EditorScheme {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::VsCode => "vscode",
            Self::Cursor => "cursor",
            Self::Zed => "zed",
        }
    }
}

/// External editor invocation settings for DevTools `openSource`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EditorConfig {
    pub visual: Option<OsString>,
    pub scheme: EditorScheme,
}

/// Configuration for the loopback DevTools server, session discovery, and source links.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DevtoolsConfig {
    pub mode: DevtoolsMode,
    pub port: Option<String>,
    pub token: Option<String>,
    pub console_eval: bool,
    pub discovery_dir: Option<PathBuf>,
    pub project_root: Option<PathBuf>,
    pub framework_root: Option<PathBuf>,
    pub source_map: Option<PathBuf>,
    pub app_name: Option<String>,
    pub editor: EditorConfig,
}

impl HostConfig {
    /// Builds a [`HostConfig`] from a caller-provided key-value lookup closure.
    ///
    /// Platform entry points typically pass `|key| std::env::var_os(key)`.
    pub fn from_lookup(get: impl Fn(&str) -> Option<OsString>) -> Self {
        let get_str = |key: &str| get(key).and_then(|value| value.into_string().ok());

        let compositor_enabled = get_str("IMPASTO_COMPOSITOR").as_deref() != Some("0");
        let fps_output_path = get("IMPASTO_FPS_OUT")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from);
        let fps_reporter = fps_output_path.is_some()
            || get_str("IMPASTO_FPS")
                .as_deref()
                .is_some_and(|value| !value.is_empty() && value != "0");
        let startup_timing = get_str("IMPASTO_STARTUP_TIMING")
            .as_deref()
            .is_some_and(|value| !value.is_empty() && value != "0");
        let trace_output_path = get("IMPASTO_TRACE")
            .filter(|value| !value.is_empty() && value != "1")
            .map(PathBuf::from);
        let detail = match get_str("IMPASTO_TRACE_DETAIL").as_deref() {
            Some("detailed") => TraceDetail::Detailed,
            _ => TraceDetail::Stages,
        };
        let gpu = get_str("IMPASTO_TRACE_GPU").as_deref() != Some("0");

        let telemetry_raw = get("IMPASTO_TELEMETRY");
        let telemetry_explicit = telemetry_raw.is_some();
        let telemetry_profile = telemetry_raw
            .and_then(|value| value.into_string().ok())
            .and_then(|value| match value.as_str() {
                "off" => Some(TelemetryProfile::Off),
                "counters" => Some(TelemetryProfile::Counters),
                "gpu" => Some(TelemetryProfile::GpuAndTimeline),
                _ => None,
            });

        let raw_headers = get_str("IMPASTO_DEVTOOLS_RAW_HEADERS").as_deref() == Some("1");
        let dump_path = get_str("IMPASTO_DUMP");

        let mode = match get_str("IMPASTO_DEVTOOLS").as_deref() {
            Some("0") => DevtoolsMode::Disabled,
            Some("1") => DevtoolsMode::Enabled,
            _ => DevtoolsMode::Auto,
        };
        let scheme = match get_str("IMPASTO_EDITOR").as_deref() {
            Some("cursor") => EditorScheme::Cursor,
            Some("zed") => EditorScheme::Zed,
            _ => EditorScheme::VsCode,
        };

        Self {
            compositor_enabled,
            fps_reporter,
            fps_output_path,
            startup_timing,
            trace_output_path,
            trace_capture: TraceCaptureConfig { detail, gpu },
            telemetry_profile,
            telemetry_explicit,
            raw_headers,
            dump_path,
            devtools: DevtoolsConfig {
                mode,
                port: get_str("IMPASTO_DEVTOOLS_PORT"),
                token: get_str("IMPASTO_DEVTOOLS_TOKEN"),
                console_eval: get("IMPASTO_DEVTOOLS_EVAL").as_deref()
                    == Some(std::ffi::OsStr::new("1")),
                discovery_dir: get("IMPASTO_DEVTOOLS_DISCOVERY_DIR").map(PathBuf::from),
                project_root: get("IMPASTO_DEVTOOLS_PROJECT").map(PathBuf::from),
                framework_root: get("IMPASTO_DEVTOOLS_FRAMEWORK").map(PathBuf::from),
                source_map: get("IMPASTO_DEVTOOLS_SOURCE_MAP").map(PathBuf::from),
                app_name: get_str("IMPASTO_DEVTOOLS_APP_NAME"),
                editor: EditorConfig {
                    visual: get("VISUAL"),
                    scheme,
                },
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::ffi::OsString;
    use std::path::PathBuf;

    use super::{DevtoolsMode, EditorScheme, HostConfig};
    use crate::diagnostics::telemetry::TelemetryProfile;
    use crate::diagnostics::timeline::TraceDetail;

    fn parse(pairs: &[(&str, &str)]) -> HostConfig {
        let map: HashMap<&str, OsString> =
            pairs.iter().map(|(k, v)| (*k, OsString::from(v))).collect();
        HostConfig::from_lookup(|k| map.get(k).cloned())
    }

    #[test]
    fn empty_lookup_matches_default() {
        assert_eq!(parse(&[]), HostConfig::default());
    }

    #[test]
    fn parses_all_host_and_devtools_overrides() {
        let cfg = parse(&[
            ("IMPASTO_COMPOSITOR", "0"),
            ("IMPASTO_FPS", "1"),
            ("IMPASTO_FPS_OUT", "/tmp/frames.jsonl"),
            ("IMPASTO_STARTUP_TIMING", "1"),
            ("IMPASTO_TRACE", "/tmp/boot.pftrace"),
            ("IMPASTO_TRACE_DETAIL", "detailed"),
            ("IMPASTO_TRACE_GPU", "0"),
            ("IMPASTO_TELEMETRY", "gpu"),
            ("IMPASTO_DEVTOOLS_RAW_HEADERS", "1"),
            ("IMPASTO_DUMP", "/tmp/dump.png"),
            ("IMPASTO_DEVTOOLS", "1"),
            ("IMPASTO_DEVTOOLS_PORT", "9222"),
            ("IMPASTO_DEVTOOLS_TOKEN", "abcd"),
            ("IMPASTO_DEVTOOLS_EVAL", "1"),
            ("IMPASTO_DEVTOOLS_DISCOVERY_DIR", "/tmp/disc"),
            ("IMPASTO_DEVTOOLS_PROJECT", "/tmp/proj"),
            ("IMPASTO_DEVTOOLS_FRAMEWORK", "/tmp/fw"),
            ("IMPASTO_DEVTOOLS_SOURCE_MAP", "/tmp/app.js.map"),
            ("IMPASTO_DEVTOOLS_APP_NAME", "Demo"),
            ("VISUAL", "code"),
            ("IMPASTO_EDITOR", "zed"),
        ]);
        assert!(!cfg.compositor_enabled);
        assert!(cfg.fps_reporter);
        assert_eq!(
            cfg.fps_output_path,
            Some(PathBuf::from("/tmp/frames.jsonl"))
        );
        assert!(cfg.startup_timing);
        assert_eq!(
            cfg.trace_output_path,
            Some(PathBuf::from("/tmp/boot.pftrace"))
        );
        assert_eq!(cfg.trace_capture.detail, TraceDetail::Detailed);
        assert!(!cfg.trace_capture.gpu);
        assert!(cfg.trace_capture.to_capture_options().js_sampling);
        assert_eq!(
            cfg.telemetry_profile,
            Some(TelemetryProfile::GpuAndTimeline)
        );
        assert!(cfg.telemetry_explicit);
        assert!(cfg.raw_headers);
        assert_eq!(cfg.dump_path.as_deref(), Some("/tmp/dump.png"));
        assert_eq!(cfg.devtools.mode, DevtoolsMode::Enabled);
        assert_eq!(cfg.devtools.port.as_deref(), Some("9222"));
        assert_eq!(cfg.devtools.token.as_deref(), Some("abcd"));
        assert!(cfg.devtools.console_eval);
        assert_eq!(cfg.devtools.discovery_dir, Some(PathBuf::from("/tmp/disc")));
        assert_eq!(cfg.devtools.project_root, Some(PathBuf::from("/tmp/proj")));
        assert_eq!(cfg.devtools.framework_root, Some(PathBuf::from("/tmp/fw")));
        assert_eq!(
            cfg.devtools.source_map,
            Some(PathBuf::from("/tmp/app.js.map"))
        );
        assert_eq!(cfg.devtools.app_name.as_deref(), Some("Demo"));
        assert_eq!(cfg.devtools.editor.visual, Some(OsString::from("code")));
        assert_eq!(cfg.devtools.editor.scheme, EditorScheme::Zed);
    }

    #[test]
    fn trace_flag_value_one_does_not_set_trace_file_path() {
        let cfg = parse(&[("IMPASTO_TRACE", "1"), ("IMPASTO_FPS", "0")]);
        assert_eq!(cfg.trace_output_path, None);
        assert!(!cfg.fps_reporter);
    }
}
