use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};
use clap::Args;
use impasto::diagnostics::devtools_protocol::{DeviceKind, DeviceSessionEntry, LocalSessionEntry};

#[derive(Args)]
pub(crate) struct Options {
    /// Local process ID, android:<serial>, or ios:<UDID>.
    #[arg(long)]
    attach: Option<String>,
    /// android, an Android serial, or ios:<USB UDID>. Omit for desktop and iOS Simulator.
    #[arg(short = 'd', long)]
    device: Option<String>,
}

pub(crate) fn config() -> Result<Option<(u16, String)>> {
    if std::env::var("IMPASTO_DEVTOOLS").as_deref() == Ok("0") {
        return Ok(None);
    }
    let Some(port) = std::env::var_os("IMPASTO_DEVTOOLS_PORT") else {
        return Ok(None);
    };
    let port = port
        .to_string_lossy()
        .parse::<u16>()
        .context("IMPASTO_DEVTOOLS_PORT")?;
    let token = std::env::var("IMPASTO_DEVTOOLS_TOKEN").context("IMPASTO_DEVTOOLS_TOKEN")?;
    if port == 0
        || !(32..=128).contains(&token.len())
        || !token.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        bail!("DevTools requires a nonzero port and a 32–128 character hexadecimal token");
    }
    Ok(Some((port, token)))
}

pub(crate) fn device_config() -> Result<Option<(u16, String)>> {
    if std::env::var("IMPASTO_DEVTOOLS").as_deref() == Ok("0") {
        return Ok(None);
    }
    if let Some(config) = config()? {
        return Ok(Some(config));
    }
    use std::fmt::Write as _;
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|error| anyhow::anyhow!("DevTools token: {error}"))?;
    let mut token = String::with_capacity(64);
    for byte in bytes {
        write!(token, "{byte:02x}")?;
    }
    Ok(Some((8765, token)))
}

pub(crate) fn discovery_root() -> PathBuf {
    std::env::var_os("IMPASTO_DEVTOOLS_DISCOVERY_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("impasto-devtools"))
}

pub(crate) fn private_dir(path: &Path) -> Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    match builder.create(path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.into()),
    }
    let metadata = std::fs::symlink_metadata(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o777 != 0o700 {
            bail!("DevTools discovery directory must be private");
        }
    }
    if !metadata.is_dir() {
        bail!("Invalid DevTools discovery directory");
    }
    Ok(())
}

pub(crate) fn register_device(
    kind: DeviceKind,
    serial: &str,
    package: &str,
    config: (u16, String),
    project_root: &Path,
    bundle: &Path,
) -> Result<String> {
    let prefix = match kind {
        DeviceKind::Android => "android",
        DeviceKind::Ios => "ios",
    };
    let filename = device_filename(prefix, serial)?;
    let root = discovery_root();
    private_dir(&root)?;
    let directory = root.join("devices");
    private_dir(&directory)?;
    let mut file = tempfile::NamedTempFile::new_in(&directory)?;
    serde_json::to_writer(
        file.as_file_mut(),
        &DeviceSessionEntry {
            device_kind: kind,
            serial: serial.to_owned(),
            package: package.to_owned(),
            remote_port: config.0,
            token: config.1,
            project_root: project_root.to_owned(),
            source_map: ["app.sym", "app.js.map"]
                .into_iter()
                .map(|name| bundle.join(name))
                .find(|path| path.is_file()),
        },
    )?;
    file.flush()?;
    file.persist(directory.join(filename))
        .map_err(|error| error.error)?;
    Ok(format!("{prefix}:{serial}"))
}

fn device_filename(kind: &str, serial: &str) -> Result<String> {
    if !matches!(kind, "android" | "ios")
        || serial.is_empty()
        || !serial
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b':' | b'_' | b'-'))
    {
        bail!("Invalid DevTools device identifier");
    }
    Ok(format!("{kind}-{serial}.json"))
}

fn local_sessions() -> Result<Vec<LocalSessionEntry>> {
    local_sessions_in(&discovery_root())
}

fn local_sessions_in(root: &Path) -> Result<Vec<LocalSessionEntry>> {
    let directory = root.join("sessions");
    let files = match std::fs::read_dir(&directory) {
        Ok(files) => files,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    let mut sessions = Vec::new();
    for file in files.flatten() {
        let path = file.path();
        let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        let Some((pid, _port)) = LocalSessionEntry::parse_registration_stem(stem) else {
            continue;
        };
        if path.extension().is_none_or(|extension| extension != "json")
            || !file.file_type().is_ok_and(|kind| kind.is_file())
        {
            continue;
        }
        let live = Command::new("ps")
            .args(["-p", &pid.to_string(), "-o", "pid="])
            .stdout(Stdio::null())
            .status()
            .map(|status| status.success());
        if matches!(live, Ok(false)) {
            let _ = std::fs::remove_file(&path);
            continue;
        }
        if let Ok(entry) = read_registration::<LocalSessionEntry>(&path)
            && entry.matches_stem(stem)
        {
            sessions.push(entry);
        }
    }
    sessions.sort_by_key(|entry| std::cmp::Reverse(entry.started_at_ms));
    Ok(sessions)
}

fn read_registration<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    let metadata = std::fs::symlink_metadata(path)?;
    if !metadata.is_file() || metadata.len() > 64 * 1024 {
        bail!("Invalid DevTools registration");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o777 != 0o600 {
            bail!("DevTools registration must be private");
        }
    }
    Ok(serde_json::from_slice(&std::fs::read(path)?)?)
}

pub(crate) fn launch_native(attach: Option<&str>) -> Result<()> {
    if !cfg!(target_os = "macos") {
        bail!("The Impasto DevTools desktop app requires macOS.");
    }
    if attach.is_none() {
        // Prune stale records before the client presents its target list.
        let _ = local_sessions();
    }
    let bundled = crate::project::toolchain::distribution()
        .map(|root| root.join("Impasto DevTools.app"))
        .filter(|app| app.is_dir())
        .or_else(|| {
            let installed = PathBuf::from("/Applications/Impasto DevTools.app");
            installed.is_dir().then_some(installed)
        });
    let application = match bundled {
        Some(path) => path,
        None => {
            let checkout = crate::project::sdk::locate_existing()
                .map(|sdk| sdk.framework.join("examples/devtools-desktop"))
                .filter(|path| path.join("app.toml").is_file());
            let Some(root) = checkout else {
                bail!(
                    "Impasto DevTools.app is not installed (expected /Applications/Impasto DevTools.app or alongside the portable CLI). Install the standalone Impasto DevTools release package, or run from an Impasto source checkout."
                );
            };
            let app = crate::project::app::App::load(&root)
                .context("Load the local DevTools desktop app")?;
            crate::workflow::build::macos(
                &app,
                &crate::workflow::build::BuildOptions {
                    debug: false,
                    script_mode: crate::workflow::request::ScriptMode::Release,
                    hot: None,
                    verbose: false,
                    trace: false,
                    defines: Default::default(),
                },
            )?
            .path
        }
    };
    let mut command = Command::new("open");
    command.arg("-n");
    for variable in ["PATH", "IMPASTO_DEVTOOLS_DISCOVERY_DIR"] {
        if let Some(value) = std::env::var_os(variable) {
            let mut entry = std::ffi::OsString::from(format!("{variable}="));
            entry.push(value);
            command.arg("--env").arg(entry);
        }
    }
    command.arg(application);
    if let Some(attach) = attach {
        command.args(["--args", "--attach", attach]);
    }
    crate::project::toolchain::run(command, "Launch Impasto DevTools")
}

pub(crate) fn validate_devtools_endpoint(port: u16, token: &str) -> Result<()> {
    anyhow::ensure!(port != 0, "DevTools port must be non-zero");
    anyhow::ensure!(
        (32..=128).contains(&token.len()) && token.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "Invalid DevTools token: expected 32..=128 ASCII hex characters"
    );
    Ok(())
}

pub(crate) fn configure_android(
    adb: &impl Fn() -> Command,
    package: &str,
    port: u16,
    token: &str,
) -> Result<()> {
    crate::platforms::android::watch::validate_package(package)?;
    validate_devtools_endpoint(port, token)?;
    let mut child = adb()
        .args([
            "shell",
            "-T",
            "run-as",
            package,
            "sh",
            "-c",
            "'umask 077 && cat > cache/impasto-devtools.tmp && mv cache/impasto-devtools.tmp cache/impasto-devtools'",
        ])
        .stdin(Stdio::piped())
        .spawn()?;
    let write = child
        .stdin
        .take()
        .context("adb stdin")
        .and_then(|mut input| {
            writeln!(input, "{port}\n{token}").context("configure Android DevTools")
        });
    let status = child.wait()?;
    write?;
    if !status.success() {
        bail!("Android DevTools configuration failed ({status})");
    }
    Ok(())
}

pub(crate) fn android_serial() -> Result<String> {
    let output = Command::new("adb").arg("get-serialno").output()?;
    anyhow::ensure!(
        output.status.success(),
        "Select an Android device with -d <serial>"
    );
    let serial = String::from_utf8(output.stdout)?.trim().to_owned();
    device_filename("android", &serial)?;
    Ok(serial)
}

pub(crate) fn run(options: Options) -> Result<()> {
    let device = if options.attach.is_none() {
        match options.device.as_deref() {
            Some("android") => Some(format!("android:{}", android_serial()?)),
            Some(device) if device.starts_with("ios:") || device.starts_with("android:") => {
                Some(device.to_owned())
            }
            Some(device) => Some(format!("android:{device}")),
            None => None,
        }
    } else {
        None
    };
    launch_native(options.attach.as_deref().or(device.as_deref()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configure_android_rejects_shell_injection_and_invalid_endpoints_before_running_adb() {
        let valid_token = "0123456789abcdef0123456789abcdef";
        let fail_adb = || -> Command {
            panic!("adb closure must not be called when validation fails");
        };

        for bad_pkg in ["com.a;id", "com.a$(id)", "singleword", "com.a b", ""] {
            assert!(
                configure_android(&fail_adb, bad_pkg, 9222, valid_token).is_err(),
                "expected invalid package {bad_pkg:?} to be rejected"
            );
        }
        assert!(configure_android(&fail_adb, "com.example.app", 0, valid_token).is_err());
        for bad_token in [
            "",
            "short",
            "0123456789abcdef0123456789abcdeg", // non-hex 'g'
            "0123456789abcdef0123456789abcd\n",
        ] {
            assert!(
                configure_android(&fail_adb, "com.example.app", 9222, bad_token).is_err(),
                "expected invalid token {bad_token:?} to be rejected"
            );
        }
        assert!(validate_devtools_endpoint(9222, valid_token).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn configure_android_preserves_remote_shell_quoting_across_adb_arg_joining() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().expect("tempdir");
        let bin_dir = dir.path().join("bin");
        let outer_dir = dir.path().join("outer");
        let app_dir = dir.path().join("app-data");
        std::fs::create_dir_all(&bin_dir).expect("mkdir bin");
        std::fs::create_dir_all(&outer_dir).expect("mkdir outer");
        std::fs::create_dir_all(app_dir.join("cache")).expect("mkdir app cache");

        let run_as_path = bin_dir.join("run-as");
        std::fs::write(
            &run_as_path,
            format!(
                "#!/bin/sh\nset -eu\nif [ \"$1\" != \"com.example.app\" ]; then exit 2; fi\nshift\ncd '{}'\nexec \"$@\"\n",
                app_dir.display()
            ),
        )
        .expect("write mock run-as");
        std::fs::set_permissions(&run_as_path, std::fs::Permissions::from_mode(0o755))
            .expect("chmod run-as");

        // Emulate `adb shell -T <args...>`: join all remaining arguments with spaces
        // and execute via `/bin/sh -c` in an outer directory that has no `cache/`.
        let adb_path = bin_dir.join("mock-adb");
        let existing_path = std::env::var("PATH").unwrap_or_default();
        std::fs::write(
            &adb_path,
            format!(
                "#!/bin/sh\nset -eu\nif [ \"$1\" != \"shell\" ] || [ \"$2\" != \"-T\" ]; then exit 3; fi\nshift 2\nremote_cmd=\"$*\"\ncd '{}'\nPATH='{}:{existing_path}' exec /bin/sh -c \"$remote_cmd\"\n",
                outer_dir.display(),
                bin_dir.display(),
            ),
        )
        .expect("write mock adb");
        std::fs::set_permissions(&adb_path, std::fs::Permissions::from_mode(0o755))
            .expect("chmod adb");

        let valid_token = "0123456789abcdef0123456789abcdef";
        configure_android(
            &|| Command::new(&adb_path),
            "com.example.app",
            9222,
            valid_token,
        )
        .expect("configure_android should succeed inside run-as");

        let written = app_dir.join("cache/impasto-devtools");
        assert_eq!(
            std::fs::read_to_string(&written).expect("read config"),
            format!("9222\n{valid_token}\n")
        );
        let mode = std::fs::metadata(&written)
            .expect("stat config")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "umask 077 must apply inside run-as shell");
        assert!(!outer_dir.join("cache").exists());
    }

    #[cfg(unix)]
    #[test]
    fn local_sessions_discovers_same_pid_dual_port_and_legacy_files() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().expect("tempdir");
        let sessions_dir = dir.path().join("sessions");
        std::fs::create_dir_all(&sessions_dir).expect("mkdir");
        let pid = std::process::id();
        let make = |port, started| LocalSessionEntry {
            pid,
            app_name: "DualWindow".to_owned(),
            platform: std::env::consts::OS.to_owned(),
            port,
            token: "0123456789abcdef0123456789abcdef".to_owned(),
            protocol_version: impasto::diagnostics::devtools_protocol::PROTOCOL_VERSION,
            project_root: None,
            framework_root: None,
            source_map: None,
            started_at_ms: started,
        };
        let win1 = make(9301, 100);
        let win2 = make(9302, 200);
        let legacy = make(9303, 150);

        let write_private = |path: &Path, entry: &LocalSessionEntry| {
            std::fs::write(path, serde_json::to_vec(entry).expect("json")).expect("write");
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).expect("chmod");
        };
        let p1 = sessions_dir.join(win1.registration_filename());
        let p2 = sessions_dir.join(win2.registration_filename());
        let p_legacy = sessions_dir.join(format!("{pid}.json"));
        write_private(&p1, &win1);
        write_private(&p2, &win2);
        write_private(&p_legacy, &legacy);

        let found = local_sessions_in(dir.path()).expect("local_sessions_in");
        let ports: Vec<u16> = found.iter().map(|e| e.port).collect();
        assert_eq!(ports, vec![9302, 9303, 9301]);

        std::fs::remove_file(&p1).expect("drop win1");
        let after = local_sessions_in(dir.path()).expect("after drop");
        let ports_after: Vec<u16> = after.iter().map(|e| e.port).collect();
        assert_eq!(ports_after, vec![9302, 9303]);
    }
}
