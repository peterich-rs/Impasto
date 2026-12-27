use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::diagnostics::devtools_protocol::{LocalSessionEntry, PROTOCOL_VERSION};

use crate::host::config::DevtoolsConfig;

pub(super) struct Registration(PathBuf);

impl Registration {
    pub(super) fn publish(
        port: u16,
        token: &str,
        app_name: &str,
        config: &DevtoolsConfig,
    ) -> io::Result<Self> {
        let root = config
            .discovery_dir
            .clone()
            .unwrap_or_else(|| std::env::temp_dir().join("impasto-devtools"));
        let entry = LocalSessionEntry {
            pid: std::process::id(),
            app_name: app_name.to_owned(),
            platform: std::env::consts::OS.to_owned(),
            port,
            token: token.to_owned(),
            protocol_version: PROTOCOL_VERSION,
            project_root: config.project_root.clone(),
            framework_root: config.framework_root.clone(),
            source_map: config.source_map.clone(),
            started_at_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .ok()
                .and_then(|elapsed| u64::try_from(elapsed.as_millis()).ok())
                .unwrap_or_default(),
        };
        Self::write(&root, &entry)
    }

    fn write(root: &Path, entry: &LocalSessionEntry) -> io::Result<Self> {
        private_directory(root)?;
        let directory = root.join("sessions");
        private_directory(&directory)?;
        let path = directory.join(entry.registration_filename());
        let mut file = tempfile::NamedTempFile::new_in(directory)?;
        serde_json::to_writer(file.as_file_mut(), entry)?;
        file.flush()?;
        file.persist(&path).map_err(|error| error.error)?;
        Ok(Self(path))
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn private_directory(path: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    match builder.create(path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    let metadata = fs::symlink_metadata(path)?;
    #[cfg(unix)]
    let private = {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o777 == 0o700
    };
    #[cfg(not(unix))]
    let private = true;
    if !metadata.is_dir() || !private {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "DevTools discovery directory must be private",
        ));
    }
    Ok(())
}

pub(super) fn app_name(bundle_name: Option<&str>, configured_name: Option<&str>) -> String {
    configured_name
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            bundle_name
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
        })
        .or_else(|| {
            std::env::current_exe().ok().and_then(|exe| {
                exe.file_stem()
                    .map(|name| name.to_string_lossy().into_owned())
            })
        })
        .unwrap_or_else(|| "Impasto".to_owned())
}

#[cfg(any(test, not(target_os = "android")))]
pub(super) fn token() -> io::Result<String> {
    use std::fmt::Write as _;

    let mut random = [0; 32];
    getrandom::fill(&mut random).map_err(|error| io::Error::other(error.to_string()))?;
    let mut token = String::with_capacity(64);
    for byte in random {
        let _ = write!(token, "{byte:02x}");
    }
    Ok(token)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_file_is_private_and_removed_on_drop() {
        let root = tempfile::tempdir().unwrap();
        let entry = LocalSessionEntry {
            pid: 123,
            app_name: "Example".to_owned(),
            platform: "macos".to_owned(),
            port: 1234,
            token: token().unwrap(),
            protocol_version: PROTOCOL_VERSION,
            project_root: None,
            framework_root: None,
            source_map: None,
            started_at_ms: 0,
        };
        let registration = Registration::write(&root.path().join("devtools"), &entry).unwrap();
        let path = registration.0.clone();
        let stored: LocalSessionEntry = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(stored.token, entry.token);
        assert_eq!(stored.token.len(), 64);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
            assert_eq!(
                fs::metadata(path.parent().unwrap())
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o700
            );
        }
        drop(registration);
        assert!(!path.exists());
    }

    #[test]
    fn same_pid_dual_port_registrations_isolate_files_on_drop() {
        let root = tempfile::tempdir().unwrap();
        let discovery = root.path().join("devtools");
        let make_entry = |port| LocalSessionEntry {
            pid: 4242,
            app_name: "MultiWindow".to_owned(),
            platform: "macos".to_owned(),
            port,
            token: token().unwrap(),
            protocol_version: PROTOCOL_VERSION,
            project_root: None,
            framework_root: None,
            source_map: None,
            started_at_ms: 100,
        };
        let entry_a = make_entry(9201);
        let entry_b = make_entry(9202);
        let reg_a = Registration::write(&discovery, &entry_a).unwrap();
        let reg_b = Registration::write(&discovery, &entry_b).unwrap();
        let path_a = reg_a.0.clone();
        let path_b = reg_b.0.clone();
        assert_ne!(path_a, path_b);
        assert_eq!(
            path_a.file_name().and_then(|n| n.to_str()),
            Some("4242-9201.json")
        );
        assert_eq!(
            path_b.file_name().and_then(|n| n.to_str()),
            Some("4242-9202.json")
        );
        assert!(path_a.is_file());
        assert!(path_b.is_file());

        drop(reg_a);
        assert!(!path_a.exists());
        assert!(path_b.is_file());

        drop(reg_b);
        assert!(!path_b.exists());
    }
}
