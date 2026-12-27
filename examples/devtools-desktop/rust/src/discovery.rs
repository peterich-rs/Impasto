use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use impasto::diagnostics::devtools_protocol::{DeviceKind, DeviceSessionEntry, LocalSessionEntry};
use impasto::ImpastoType;
use serde::de::DeserializeOwned;

const STALE_REGISTRATION_GRACE_MS: u64 = 5_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProcessState {
    Alive,
    Dead,
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| u64::try_from(elapsed.as_millis()).ok())
        .unwrap_or_default()
}

#[derive(Clone, PartialEq, Eq, ImpastoType)]
pub struct TargetSummary {
    pub id: String,
    pub name: String,
    pub platform: String,
    pub pid: Option<u32>,
    pub project_root: Option<String>,
    pub framework_root: Option<String>,
    pub has_source_map: bool,
    pub is_self: bool,
}

#[derive(Clone)]
pub(crate) enum Target {
    Local(LocalSessionEntry),
    Device(DeviceSessionEntry),
}

impl Target {
    pub(crate) fn summary(&self) -> TargetSummary {
        match self {
            Self::Local(entry) => TargetSummary {
                id: entry.target_id(),
                name: entry.app_name.clone(),
                platform: entry.platform.clone(),
                pid: Some(entry.pid),
                project_root: entry
                    .project_root
                    .as_ref()
                    .map(|path| path.display().to_string()),
                framework_root: entry
                    .framework_root
                    .as_ref()
                    .map(|path| path.display().to_string()),
                has_source_map: self.symbol_path().is_some_and(Path::is_file),
                is_self: entry.pid == std::process::id(),
            },
            Self::Device(entry) => {
                let platform = match entry.device_kind {
                    DeviceKind::Android => "android",
                    DeviceKind::Ios => "ios",
                };
                TargetSummary {
                    id: format!("{platform}:{}", entry.serial),
                    name: entry.package.clone(),
                    platform: platform.to_owned(),
                    pid: None,
                    project_root: Some(entry.project_root.display().to_string()),
                    framework_root: None,
                    has_source_map: self.symbol_path().is_some_and(Path::is_file),
                    is_self: false,
                }
            }
        }
    }

    pub(crate) fn matches(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Local(left), Self::Local(right)) => {
                left.app_name == right.app_name
                    && left.platform == right.platform
                    && left.project_root == right.project_root
            }
            (Self::Device(left), Self::Device(right)) => {
                left.serial == right.serial
                    && left.package == right.package
                    && std::mem::discriminant(&left.device_kind)
                        == std::mem::discriminant(&right.device_kind)
            }
            _ => false,
        }
    }

    pub(crate) fn roots(&self) -> (Option<PathBuf>, Option<PathBuf>) {
        match self {
            Self::Local(entry) => (entry.project_root.clone(), entry.framework_root.clone()),
            Self::Device(entry) => (Some(entry.project_root.clone()), None),
        }
    }

    pub(crate) fn same_registration(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Local(left), Self::Local(right)) => {
                left.pid == right.pid && left.port == right.port && left.token == right.token
            }
            (Self::Device(left), Self::Device(right)) => {
                left.token == right.token && self.matches(other)
            }
            _ => false,
        }
    }

    pub(crate) fn connection(&self) -> Result<(u16, &str, Option<Tunnel>), String> {
        let valid = |port, token: &str| {
            port != 0
                && (32..=128).contains(&token.len())
                && token.bytes().all(|byte| byte.is_ascii_hexdigit())
        };
        match self {
            Self::Local(entry) if valid(entry.port, &entry.token) => {
                Ok((entry.port, &entry.token, None))
            }
            Self::Device(entry) if valid(entry.remote_port, &entry.token) => {
                let (port, tunnel) = Tunnel::open(entry)?;
                Ok((port, &entry.token, Some(tunnel)))
            }
            _ => Err("invalid session registration".to_owned()),
        }
    }

    pub(crate) fn symbol_path(&self) -> Option<&Path> {
        match self {
            Self::Local(entry) => entry.source_map.as_deref(),
            Self::Device(entry) => entry.source_map.as_deref(),
        }
    }
}

pub(crate) fn targets() -> Vec<Target> {
    let root = std::env::var_os("IMPASTO_DEVTOOLS_DISCOVERY_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("impasto-devtools"));
    targets_in(&root)
}

fn targets_in(root: &Path) -> Vec<Target> {
    if !private_directory(root) {
        return Vec::new();
    }
    let now_ms = now_epoch_ms();
    let mut local: Vec<_> =
        registrations::<LocalSessionEntry>(&root.join("sessions"), |path, entry| {
            path.file_stem()
                .and_then(|stem| stem.to_str())
                .is_some_and(|stem| entry.matches_stem(stem))
        })
        .into_iter()
        .filter_map(|(path, entry)| live_local_entry(&path, entry, now_ms))
        .collect();
    local.sort_by_key(|entry| std::cmp::Reverse(entry.started_at_ms));
    let devices = registrations::<DeviceSessionEntry>(&root.join("devices"), |_, entry| {
        !entry.serial.is_empty()
            && entry.serial.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b':' | b'.' | b'_' | b'-')
            })
    });
    local
        .into_iter()
        .map(Target::Local)
        .chain(devices.into_iter().map(|(_, entry)| Target::Device(entry)))
        .collect()
}

fn live_local_entry(
    path: &Path,
    entry: LocalSessionEntry,
    now_ms: u64,
) -> Option<LocalSessionEntry> {
    if process_state(entry.pid) == ProcessState::Dead {
        maybe_remove_stale_registration(path, &entry, now_ms);
        return None;
    }
    Some(entry)
}

fn maybe_remove_stale_registration(path: &Path, entry: &LocalSessionEntry, now_ms: u64) {
    let aged_by_start = entry.started_at_ms > 0
        && now_ms.saturating_sub(entry.started_at_ms) >= STALE_REGISTRATION_GRACE_MS;
    let aged_by_mtime = fs::symlink_metadata(path)
        .ok()
        .filter(|meta| meta.is_file() && meta.permissions().mode() & 0o777 == 0o600)
        .and_then(|meta| meta.modified().ok())
        .and_then(|modified| SystemTime::now().duration_since(modified).ok())
        .is_some_and(|age| age >= Duration::from_millis(STALE_REGISTRATION_GRACE_MS));
    if aged_by_start || aged_by_mtime {
        let _ = fs::remove_file(path);
    }
}

#[cfg(unix)]
#[expect(
    unsafe_code,
    reason = "probes local PID liveness with POSIX kill(pid, 0) instead of spawning /bin/ps"
)]
fn process_state(pid: u32) -> ProcessState {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return ProcessState::Dead;
    };
    if pid <= 0 {
        return ProcessState::Dead;
    }
    // SAFETY: `kill(pid, 0)` performs a permission/existence probe only and delivers no signal.
    if unsafe { libc::kill(pid, 0) } == 0 {
        return ProcessState::Alive;
    }
    match std::io::Error::last_os_error().raw_os_error() {
        Some(libc::ESRCH) => ProcessState::Dead,
        Some(libc::EPERM) | None | Some(_) => ProcessState::Alive,
    }
}

fn private_directory(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .is_ok_and(|meta| meta.is_dir() && meta.permissions().mode() & 0o777 == 0o700)
}

fn registrations<T: DeserializeOwned>(
    directory: &Path,
    validate: impl Fn(&Path, &T) -> bool,
) -> Vec<(PathBuf, T)> {
    if !private_directory(directory) {
        return Vec::new();
    }
    fs::read_dir(directory)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|file| {
            let path = file.path();
            let metadata = fs::symlink_metadata(&path).ok()?;
            if path.extension()? != "json"
                || !metadata.is_file()
                || metadata.len() > 64 * 1024
                || metadata.permissions().mode() & 0o777 != 0o600
            {
                return None;
            }
            let entry = serde_json::from_slice(&fs::read(&path).ok()?).ok()?;
            validate(&path, &entry).then_some((path, entry))
        })
        .collect()
}

fn platform_tool(name: &str) -> PathBuf {
    let candidates = std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).collect::<Vec<_>>())
        .unwrap_or_default();
    candidates
        .into_iter()
        .chain([
            PathBuf::from("/opt/homebrew/bin"),
            PathBuf::from("/usr/local/bin"),
        ])
        .chain(
            ["ANDROID_HOME", "ANDROID_SDK_ROOT"]
                .into_iter()
                .filter_map(|variable| {
                    std::env::var_os(variable)
                        .map(|root| PathBuf::from(root).join("platform-tools"))
                }),
        )
        .chain(std::env::home_dir().map(|home| home.join("Library/Android/sdk/platform-tools")))
        .map(|root| root.join(name))
        .find(|path| path.is_file())
        .unwrap_or_else(|| PathBuf::from(name))
}

fn tunnel_command(command: &mut Command) -> std::io::Result<Output> {
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if child.try_wait()?.is_some() {
            return child.wait_with_output();
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "USB tunnel command timed out",
            ));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

pub(crate) enum Tunnel {
    Adb { serial: String, port: u16 },
    Iproxy(Child),
}

impl Tunnel {
    fn open(entry: &DeviceSessionEntry) -> Result<(u16, Self), String> {
        let remote = entry.remote_port;
        match entry.device_kind {
            DeviceKind::Android => {
                let output = tunnel_command(Command::new(platform_tool("adb")).args([
                    "-s",
                    &entry.serial,
                    "forward",
                    "--no-rebind",
                    "tcp:0",
                    &format!("tcp:{remote}"),
                ]))
                .map_err(|error| format!("Start adb forward: {error}"))?;
                if !output.status.success() {
                    return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
                }
                let port = String::from_utf8_lossy(&output.stdout)
                    .trim()
                    .parse::<u16>()
                    .map_err(|error| error.to_string())?;
                Ok((
                    port,
                    Self::Adb {
                        serial: entry.serial.clone(),
                        port,
                    },
                ))
            }
            DeviceKind::Ios => {
                let listener = std::net::TcpListener::bind(("127.0.0.1", 0))
                    .map_err(|error| error.to_string())?;
                let port = listener
                    .local_addr()
                    .map_err(|error| error.to_string())?
                    .port();
                drop(listener);
                let child = Command::new(platform_tool("iproxy"))
                    .args(["-s", "127.0.0.1", "-u", &entry.serial])
                    .arg(format!("{port}:{remote}"))
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .map_err(|error| format!("Start iproxy: {error}"))?;
                Ok((port, Self::Iproxy(child)))
            }
        }
    }
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        match self {
            Self::Adb { serial, port } => {
                let _ = tunnel_command(Command::new(platform_tool("adb")).args([
                    "-s",
                    serial,
                    "forward",
                    "--remove",
                    &format!("tcp:{port}"),
                ]));
            }
            Self::Iproxy(child) => {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_discovery_keeps_live_pid_and_reaps_aged_dead_registration() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().ok();
        let Some(dir) = dir else {
            panic!("tempdir");
        };
        let root = dir.path().join("discovery");
        let sessions = root.join("sessions");
        assert!(fs::create_dir_all(&sessions).is_ok());
        assert!(fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).is_ok());
        assert!(fs::set_permissions(&sessions, fs::Permissions::from_mode(0o700)).is_ok());

        let now = now_epoch_ms();
        let write_entry = |entry: &LocalSessionEntry| {
            let path = sessions.join(format!("{}.json", entry.pid));
            let bytes = serde_json::to_vec(entry).ok();
            let Some(bytes) = bytes else {
                panic!("serialize entry");
            };
            assert!(fs::write(&path, bytes).is_ok());
            assert!(fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).is_ok());
            path
        };

        let live_pid = std::process::id();
        let live_path = write_entry(&LocalSessionEntry {
            pid: live_pid,
            app_name: "devtools-desktop".to_owned(),
            platform: std::env::consts::OS.to_owned(),
            port: 12345,
            token: "0123456789abcdef0123456789abcdef".to_owned(),
            protocol_version: impasto::diagnostics::devtools_protocol::PROTOCOL_VERSION,
            project_root: None,
            framework_root: None,
            source_map: None,
            started_at_ms: now,
        });

        // Use a PID outside valid signed pid_t range? Better: use a large unlikely dead PID or u32::MAX.
        let dead_old_pid = u32::MAX - 1;
        let dead_old_path = write_entry(&LocalSessionEntry {
            pid: dead_old_pid,
            app_name: "stale-app".to_owned(),
            platform: std::env::consts::OS.to_owned(),
            port: 12346,
            token: "0123456789abcdef0123456789abcdef".to_owned(),
            protocol_version: impasto::diagnostics::devtools_protocol::PROTOCOL_VERSION,
            project_root: None,
            framework_root: None,
            source_map: None,
            started_at_ms: now.saturating_sub(STALE_REGISTRATION_GRACE_MS + 1_000),
        });

        let dead_fresh_pid = u32::MAX - 2;
        let dead_fresh_path = write_entry(&LocalSessionEntry {
            pid: dead_fresh_pid,
            app_name: "fresh-dead".to_owned(),
            platform: std::env::consts::OS.to_owned(),
            port: 12347,
            token: "0123456789abcdef0123456789abcdef".to_owned(),
            protocol_version: impasto::diagnostics::devtools_protocol::PROTOCOL_VERSION,
            project_root: None,
            framework_root: None,
            source_map: None,
            started_at_ms: now,
        });

        let found = targets_in(&root);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].summary().pid, Some(live_pid));
        assert!(live_path.exists(), "live registration must remain");
        assert!(
            !dead_old_path.exists(),
            "aged dead registration must be reaped"
        );
        assert!(
            dead_fresh_path.exists(),
            "fresh registration within grace period must not be deleted prematurely"
        );
    }

    #[test]
    fn native_discovery_supports_same_pid_dual_port_targets_with_distinct_ids() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("discovery");
        let sessions = root.join("sessions");
        fs::create_dir_all(&sessions).expect("mkdir");
        fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).expect("chmod root");
        fs::set_permissions(&sessions, fs::Permissions::from_mode(0o700)).expect("chmod sessions");

        let pid = std::process::id();
        let now = now_epoch_ms();
        let make = |port, started_at_ms| LocalSessionEntry {
            pid,
            app_name: "DualWindow".to_owned(),
            platform: std::env::consts::OS.to_owned(),
            port,
            token: "0123456789abcdef0123456789abcdef".to_owned(),
            protocol_version: impasto::diagnostics::devtools_protocol::PROTOCOL_VERSION,
            project_root: None,
            framework_root: None,
            source_map: None,
            started_at_ms,
        };
        let first = make(19001, now);
        let second = make(19002, now + 1);
        let p1 = sessions.join(first.registration_filename());
        let p2 = sessions.join(second.registration_filename());
        for (path, entry) in [(&p1, &first), (&p2, &second)] {
            fs::write(path, serde_json::to_vec(entry).expect("json")).expect("write");
            fs::set_permissions(path, fs::Permissions::from_mode(0o600)).expect("chmod");
        }

        let found = targets_in(&root);
        assert_eq!(found.len(), 2);
        let ids: Vec<String> = found.iter().map(|t| t.summary().id).collect();
        assert_eq!(ids, vec![format!("{pid}:19002"), format!("{pid}:19001")]);

        fs::remove_file(&p1).expect("remove first");
        let remaining = targets_in(&root);
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].summary().id, format!("{pid}:19002"));
    }
}
