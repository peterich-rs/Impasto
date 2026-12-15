//! Locate the framework sources and run platform build tools.
use anyhow::{Context, Result, bail};
use std::cell::Cell;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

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
}

pub(crate) fn with_build_diagnostics<T>(build: impl FnOnce() -> T) -> T {
    let previous = BUILD_DIAGNOSTICS.replace(true);
    let result = build();
    BUILD_DIAGNOSTICS.set(previous);
    result
}

pub fn run(mut command: Command, action: &str) -> Result<()> {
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
