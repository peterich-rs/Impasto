//! Locate the framework sources and run platform build tools.
use anyhow::{Context, Result, bail};
use std::cell::Cell;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

pub(crate) struct Step {
    label: String,
    started: Instant,
}

impl Step {
    pub(crate) fn start(label: impl Into<String>) -> Self {
        let label = label.into();
        eprintln!("impasto: {label}...");
        let _ = std::io::stderr().flush();
        Self {
            label,
            started: Instant::now(),
        }
    }

    pub(crate) fn finish(self) {
        eprintln!(
            "impasto: {} ({})",
            self.label,
            format_duration(self.started.elapsed())
        );
    }
}

pub(crate) fn format_duration(duration: Duration) -> String {
    if duration < Duration::from_secs(1) {
        format!("{}ms", duration.as_millis())
    } else {
        format!("{:.1}s", duration.as_secs_f64())
    }
}

pub(crate) fn format_command(command: &Command) -> String {
    std::iter::once(command.get_program())
        .chain(command.get_args())
        .map(|part| {
            let text = part.to_string_lossy();
            if text.is_empty()
                || text
                    .bytes()
                    .any(|byte| byte.is_ascii_whitespace() || matches!(byte, b'"' | b'\''))
            {
                format!("{text:?}")
            } else {
                text.into_owned()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub(crate) fn log_command(command: &Command, verbose: bool) {
    if verbose {
        eprintln!("impasto: + {}", format_command(command));
        let _ = std::io::stderr().flush();
    }
}

pub(crate) struct CommandOutput {
    pub(crate) status: ExitStatus,
    pub(crate) stdout: Vec<u8>,
    pub(crate) stderr: Vec<u8>,
}

pub(crate) fn run_verbose(command: Command, action: &str, verbose: bool) -> Result<()> {
    log_command(&command, verbose);
    run(command, action)
}

pub(crate) fn run_capture(
    mut command: Command,
    action: &str,
    stream_stderr: bool,
) -> Result<CommandOutput> {
    apply_offline_flag(&mut command);
    log_command(&command, stream_stderr);
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| {
            format!(
                "{action}: Start {}",
                command.get_program().to_string_lossy()
            )
        })?;
    let mut stdout_pipe = child.stdout.take().context("Read command stdout")?;
    let mut stderr_pipe = child.stderr.take().context("Read command stderr")?;
    let (stdout, stderr) = std::thread::scope(|scope| -> Result<(Vec<u8>, Vec<u8>)> {
        let reader = scope.spawn(move || -> std::io::Result<Vec<u8>> {
            let mut buffer = Vec::new();
            stdout_pipe.read_to_end(&mut buffer)?;
            Ok(buffer)
        });
        let mut stderr_buf = Vec::new();
        let mut chunk = [0; 4096];
        loop {
            let length = stderr_pipe.read(&mut chunk)?;
            if length == 0 {
                break;
            }
            if stream_stderr {
                let mut err = std::io::stderr().lock();
                let _ = err.write_all(&chunk[..length]);
                let _ = err.flush();
            }
            stderr_buf.extend_from_slice(&chunk[..length]);
        }
        let stdout_buf = reader
            .join()
            .map_err(|_| anyhow::anyhow!("{action}: stdout reader panicked"))??;
        Ok((stdout_buf, stderr_buf))
    })?;
    let status = child.wait()?;
    Ok(CommandOutput {
        status,
        stdout,
        stderr,
    })
}

pub fn distribution() -> Option<PathBuf> {
    if let Some(tools) = crate::project::sdk::locate_existing().and_then(|sdk| sdk.tools) {
        return Some(tools);
    }
    let root = std::env::current_exe()
        .ok()?
        .parent()?
        .join("impasto-tools");
    root.is_dir().then_some(root)
}
pub fn framework() -> Result<PathBuf> {
    crate::project::sdk::resolve_or_install().map(|sdk| sdk.framework)
}
pub fn target_dir(default: &Path) -> Result<PathBuf> {
    match std::env::var_os("CARGO_TARGET_DIR") {
        Some(path) => Ok(std::env::current_dir()?.join(path)),
        None => Ok(default.to_owned()),
    }
}

thread_local! {
    static BUILD_DIAGNOSTICS: Cell<bool> = const { Cell::new(false) };
    static OFFLINE_MODE: Cell<bool> = const { Cell::new(false) };
}

struct TlsBoolGuard {
    key: &'static std::thread::LocalKey<Cell<bool>>,
    previous: bool,
}

impl TlsBoolGuard {
    fn enter(key: &'static std::thread::LocalKey<Cell<bool>>, value: bool) -> Self {
        let previous = key.replace(value);
        Self { key, previous }
    }
}

impl Drop for TlsBoolGuard {
    fn drop(&mut self) {
        self.key.set(self.previous);
    }
}

pub(crate) fn with_build_diagnostics<T>(build: impl FnOnce() -> T) -> T {
    let _guard = TlsBoolGuard::enter(&BUILD_DIAGNOSTICS, true);
    build()
}

pub(crate) fn with_network_policy<T>(
    network: crate::workflow::request::NetworkPolicy,
    run_fn: impl FnOnce() -> T,
) -> T {
    let offline = network == crate::workflow::request::NetworkPolicy::Offline;
    let _guard = TlsBoolGuard::enter(&OFFLINE_MODE, offline);
    run_fn()
}

pub(crate) fn is_offline() -> bool {
    if OFFLINE_MODE.get() {
        return true;
    }
    env_flag("IMPASTO_OFFLINE") || env_flag("CARGO_NET_OFFLINE")
}

fn env_flag(name: &str) -> bool {
    std::env::var(name).is_ok_and(|value| {
        matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes"
        )
    })
}

pub(crate) fn apply_offline_flag(command: &mut Command) {
    if !is_offline() {
        return;
    }
    let stem = Path::new(command.get_program())
        .file_stem()
        .and_then(|s| s.to_str())
        .map(str::to_ascii_lowercase);
    let args = command
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    if args.iter().any(|arg| arg == "--offline") {
        return;
    }
    match stem.as_deref() {
        Some("cargo") => {
            if matches!(
                args.first().map(String::as_str),
                Some("build" | "run" | "check" | "rustc" | "metadata" | "test" | "install")
            ) {
                command.arg("--offline");
            }
        }
        Some("gradlew" | "gradle") => {
            command.arg("--offline");
        }
        _ => {}
    }
}

pub fn run(mut command: Command, action: &str) -> Result<()> {
    apply_offline_flag(&mut command);
    if BUILD_DIAGNOSTICS.get() {
        return run_with_diagnostics(command, action);
    }
    let status = command.status().with_context(|| {
        format!(
            "{action}: Start {}",
            command.get_program().to_string_lossy()
        )
    })?;
    if !status.success() {
        bail!("{action} failed ({status})");
    }
    Ok(())
}

fn run_with_diagnostics(mut command: Command, action: &str) -> Result<()> {
    const LIMIT: usize = 24 * 1024;
    let mut child = command.stderr(Stdio::piped()).spawn().with_context(|| {
        format!(
            "{action}: Start {}",
            command.get_program().to_string_lossy()
        )
    })?;
    let mut stderr = child.stderr.take().context("Read build diagnostics")?;
    let mut tail = Vec::new();
    let mut chunk = [0; 4096];
    loop {
        let length = stderr.read(&mut chunk)?;
        if length == 0 {
            break;
        }
        let _ = std::io::stderr().write_all(&chunk[..length]);
        let excess = (tail.len() + length).saturating_sub(LIMIT);
        tail.drain(..excess);
        tail.extend_from_slice(&chunk[..length]);
    }
    let status = child.wait()?;
    if !status.success() {
        bail!(
            "{action} failed ({status})\n{}",
            String::from_utf8_lossy(&tail).trim()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_durations_and_commands() {
        assert_eq!(format_duration(Duration::from_millis(42)), "42ms");
        assert_eq!(format_duration(Duration::from_millis(1520)), "1.5s");

        let mut command = Command::new("xcodebuild");
        command.args(["-scheme", "Runner", "MY FLAG=hello world"]);
        assert_eq!(
            format_command(&command),
            "xcodebuild -scheme Runner \"MY FLAG=hello world\""
        );
    }

    #[cfg(unix)]
    #[test]
    fn run_capture_collects_stdout_and_stderr() -> Result<()> {
        let mut command = Command::new("sh");
        command.args(["-c", "printf 'out-line'; printf 'err-line' >&2"]);
        let output = run_capture(command, "Capture test", false)?;
        assert!(output.status.success());
        assert_eq!(String::from_utf8_lossy(&output.stdout), "out-line");
        assert_eq!(String::from_utf8_lossy(&output.stderr), "err-line");
        Ok(())
    }

    #[test]
    fn tls_bool_guards_restore_flags_on_panic_unwind() {
        assert!(!BUILD_DIAGNOSTICS.get());
        assert!(!OFFLINE_MODE.get());

        let diag_panic = std::panic::catch_unwind(|| {
            with_build_diagnostics(|| {
                assert!(BUILD_DIAGNOSTICS.get());
                panic!("simulated diagnostics panic");
            });
        });
        assert!(diag_panic.is_err());
        assert!(
            !BUILD_DIAGNOSTICS.get(),
            "BUILD_DIAGNOSTICS must restore on panic unwind"
        );

        let offline_panic = std::panic::catch_unwind(|| {
            with_network_policy(crate::workflow::request::NetworkPolicy::Offline, || {
                assert!(OFFLINE_MODE.get());
                panic!("simulated network policy panic");
            });
        });
        assert!(offline_panic.is_err());
        assert!(
            !OFFLINE_MODE.get(),
            "OFFLINE_MODE must restore on panic unwind"
        );
    }
}
