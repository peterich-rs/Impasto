//! Framework SDK discovery, versioned caching, and verified release downloads.

use std::env;
use std::fmt;
use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use sha2::{Digest as _, Sha256};

/// Version of this CLI executable, matched against cached and released SDKs.
pub const CLI_VERSION: &str = env!("CARGO_PKG_VERSION");

const DEFAULT_RELEASE_BASE: &str = "https://github.com/peterich-rs/Impasto/releases/download";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SdkOrigin {
    Env,
    Portable,
    Cache,
    Checkout,
}

impl fmt::Display for SdkOrigin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Env => f.write_str("env"),
            Self::Portable => f.write_str("portable"),
            Self::Cache => f.write_str("cache"),
            Self::Checkout => f.write_str("checkout"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedSdk {
    pub framework: PathBuf,
    pub tools: Option<PathBuf>,
    pub origin: SdkOrigin,
}

pub fn impasto_home() -> Result<PathBuf> {
    if let Some(dir) = env::var_os("IMPASTO_HOME").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(dir));
    }
    let base = env::var_os("HOME")
        .or_else(|| env::var_os("USERPROFILE"))
        .context("Set IMPASTO_HOME to locate the Impasto SDK directory")?;
    Ok(PathBuf::from(base).join(".impasto"))
}

pub fn cache_root() -> Result<PathBuf> {
    Ok(impasto_home()?.join("sdk"))
}

pub fn cache_dir(version: &str) -> Result<PathBuf> {
    let tag = version.trim_start_matches('v');
    Ok(cache_root()?.join(format!("v{tag}")))
}

/// Locate an already-present Framework SDK without performing network I/O.
pub fn locate_existing() -> Option<ResolvedSdk> {
    if let Some(raw) = env::var_os("IMPASTO_SDK").filter(|v| !v.is_empty())
        && let Some(resolved) = inspect_candidate(Path::new(&raw), SdkOrigin::Env)
    {
        return Some(resolved);
    }

    if let Some(exe_dir) = env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(Path::to_path_buf))
        && let Some(resolved) = inspect_candidate(&exe_dir, SdkOrigin::Portable)
    {
        return Some(resolved);
    }

    if let Ok(cached) = cache_dir(CLI_VERSION)
        && let Some(resolved) = inspect_candidate(&cached, SdkOrigin::Cache)
    {
        return Some(resolved);
    }

    crate::framework_root().map(|framework| ResolvedSdk {
        framework,
        tools: None,
        origin: SdkOrigin::Checkout,
    })
}

/// Resolve the Framework SDK, downloading the matching release archive into the
/// versioned cache if no local SDK or framework checkout is available.
pub fn resolve_or_install() -> Result<ResolvedSdk> {
    if let Some(raw) = env::var_os("IMPASTO_SDK").filter(|v| !v.is_empty()) {
        let candidate = PathBuf::from(raw);
        return inspect_candidate(&candidate, SdkOrigin::Env).with_context(|| {
            format!(
                "IMPASTO_SDK ({}) does not contain a valid Impasto framework (missing Cargo.toml)",
                candidate.display()
            )
        });
    }

    if let Some(resolved) = locate_existing() {
        return Ok(resolved);
    }

    install_from_release(CLI_VERSION)
}

/// Inspect a candidate root directory under supported layouts:
/// - `<root>/impasto-tools/framework/Cargo.toml`
/// - `<root>/framework/Cargo.toml`
/// - `<root>/Cargo.toml` (with `crates/engine/Cargo.toml`)
pub(crate) fn inspect_candidate(root: &Path, origin: SdkOrigin) -> Option<ResolvedSdk> {
    let tools = root.join("impasto-tools");
    let tools_framework = tools.join("framework");
    if is_framework_root(&tools_framework) {
        return Some(ResolvedSdk {
            framework: tools_framework,
            tools: Some(tools),
            origin,
        });
    }

    let direct_framework = root.join("framework");
    if is_framework_root(&direct_framework) {
        return Some(ResolvedSdk {
            framework: direct_framework,
            tools: Some(root.to_path_buf()),
            origin,
        });
    }

    if is_framework_root(root) {
        return Some(ResolvedSdk {
            framework: root.to_path_buf(),
            tools: None,
            origin,
        });
    }

    None
}

fn is_framework_root(path: &Path) -> bool {
    path.join("Cargo.toml").is_file() && path.join("crates/engine/Cargo.toml").is_file()
}

pub fn install_from_release(version: &str) -> Result<ResolvedSdk> {
    let version = version.trim_start_matches('v');
    let target_dir = cache_dir(version)?;
    if let Some(existing) = inspect_candidate(&target_dir, SdkOrigin::Cache) {
        return Ok(existing);
    }

    let base = env::var("IMPASTO_SDK_BASE_URL")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_RELEASE_BASE.to_owned());
    let base = base.trim_end_matches('/');
    let archive_name = format!("impasto-sdk-v{version}.tar.gz");
    let archive_url = format!("{base}/v{version}/{archive_name}");
    let checksum_url = format!("{archive_url}.sha256");

    eprintln!("impasto: Downloading Framework SDK v{version}");
    let agent = http_agent();
    let checksum_bytes = download_bytes(&agent, &checksum_url).with_context(|| {
        format!(
            "Failed to download SDK checksum from {checksum_url}. \
             Set IMPASTO_SDK=/path/to/Impasto or run `cargo impasto sdk install --archive <path>` for offline use"
        )
    })?;
    let checksum_text =
        std::str::from_utf8(&checksum_bytes).context("SDK checksum file is not valid UTF-8")?;
    let expected_hex = parse_sha256(checksum_text)?;

    let archive_bytes = download_bytes(&agent, &archive_url).with_context(|| {
        format!(
            "Failed to download SDK archive from {archive_url}. \
             Set IMPASTO_SDK=/path/to/Impasto or run `cargo impasto sdk install --archive <path>` for offline use"
        )
    })?;
    verify_sha256(&archive_bytes, &expected_hex)?;

    install_tarball_bytes(&archive_bytes, &target_dir)
}

pub fn install_from_archive(archive: &Path, version: &str) -> Result<ResolvedSdk> {
    let version = version.trim_start_matches('v');
    let target_dir = cache_dir(version)?;
    let bytes =
        fs::read(archive).with_context(|| format!("Read SDK archive {}", archive.display()))?;
    install_tarball_bytes(&bytes, &target_dir)
}

pub fn install_tarball_bytes(bytes: &[u8], target_dir: &Path) -> Result<ResolvedSdk> {
    let parent = target_dir
        .parent()
        .context("Invalid Impasto SDK cache path")?;
    fs::create_dir_all(parent)?;

    let lock_file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(parent.join(".install.lock"))?;
    lock_file.lock()?;

    let staging = tempfile::tempdir_in(parent)?;
    tar::Archive::new(flate2::read::GzDecoder::new(bytes))
        .unpack(staging.path())
        .context("Unpack Impasto Framework SDK archive")?;

    let staged_root = find_unpacked_sdk_root(staging.path())
        .context("Impasto SDK archive is missing `impasto-tools/framework/Cargo.toml`")?;

    let previous = staging.path().join(".previous-sdk");
    if target_dir.exists() {
        fs::rename(target_dir, &previous)?;
    }
    if let Err(error) = fs::rename(&staged_root, target_dir) {
        if previous.exists() {
            let _ = fs::rename(&previous, target_dir);
        }
        return Err(error)
            .with_context(|| format!("Install Impasto Framework SDK to {}", target_dir.display()));
    }

    inspect_candidate(target_dir, SdkOrigin::Cache).with_context(|| {
        format!(
            "Installed SDK at {} is missing framework sources",
            target_dir.display()
        )
    })
}

fn find_unpacked_sdk_root(root: &Path) -> Option<PathBuf> {
    if inspect_candidate(root, SdkOrigin::Cache).is_some() {
        return Some(root.to_path_buf());
    }
    let mut subdirs = fs::read_dir(root)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir());
    let only = subdirs.next()?;
    if subdirs.next().is_some() {
        return None;
    }
    inspect_candidate(&only, SdkOrigin::Cache).map(|_| only)
}

pub fn clean(all: bool) -> Result<usize> {
    let root = cache_root()?;
    if !root.is_dir() {
        return Ok(0);
    }
    let current_dir_name = format!("v{CLI_VERSION}");
    let mut removed = 0;
    for entry in fs::read_dir(&root)? {
        let entry = entry?;
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        if !all && entry.file_name() == current_dir_name.as_str() {
            continue;
        }
        fs::remove_dir_all(&path)
            .with_context(|| format!("Remove cached SDK {}", path.display()))?;
        removed += 1;
    }
    Ok(removed)
}

pub(crate) fn run_path() -> Result<()> {
    let sdk = locate_existing().context(
        "No local Impasto Framework SDK found. Run `cargo impasto sdk install` or set IMPASTO_SDK",
    )?;
    println!("{} ({})", sdk.framework.display(), sdk.origin);
    Ok(())
}

pub(crate) fn run_install(version: Option<&str>, archive: Option<&Path>) -> Result<()> {
    let version = version.unwrap_or(CLI_VERSION);
    let sdk = match archive {
        Some(path) => install_from_archive(path, version)?,
        None => install_from_release(version)?,
    };
    println!("{}", sdk.framework.display());
    Ok(())
}

pub(crate) fn run_clean(all: bool) -> Result<()> {
    let removed = clean(all)?;
    println!("Removed {removed} cached SDK installation(s)");
    Ok(())
}

fn http_agent() -> ureq::Agent {
    let tls = ureq::tls::TlsConfig::builder()
        .unversioned_rustls_crypto_provider(rustls::crypto::aws_lc_rs::default_provider().into())
        .build();
    ureq::Agent::config_builder()
        .tls_config(tls)
        .timeout_global(Some(std::time::Duration::from_secs(300)))
        .build()
        .new_agent()
}

fn download_bytes(agent: &ureq::Agent, url: &str) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    agent
        .get(url)
        .call()
        .with_context(|| format!("GET {url}"))?
        .into_body()
        .into_reader()
        .read_to_end(&mut bytes)
        .with_context(|| format!("Read response body from {url}"))?;
    Ok(bytes)
}

fn parse_sha256(text: &str) -> Result<String> {
    let token = text
        .split_whitespace()
        .next()
        .context("Checksum file is empty")?;
    if token.len() != 64 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
        bail!("Invalid SHA-256 checksum token: {token}");
    }
    Ok(token.to_ascii_lowercase())
}

fn verify_sha256(data: &[u8], expected_hex: &str) -> Result<()> {
    let digest = Sha256::digest(data);
    let mut actual = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(actual, "{byte:02x}");
    }
    if actual != expected_hex {
        bail!("SDK SHA-256 mismatch: expected {expected_hex}, got {actual}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_fake_sdk_tarball() -> Vec<u8> {
        let mut tar_bytes = Vec::new();
        {
            let gz = flate2::write::GzEncoder::new(&mut tar_bytes, flate2::Compression::fast());
            let mut builder = tar::Builder::new(gz);
            for (path, body) in [
                ("impasto-tools/framework/Cargo.toml", "[workspace]\n"),
                (
                    "impasto-tools/framework/crates/engine/Cargo.toml",
                    "[package]\nname = \"impasto-engine\"\n",
                ),
            ] {
                let mut header = tar::Header::new_gnu();
                header.set_size(body.len() as u64);
                header.set_mode(0o644);
                header.set_cksum();
                builder
                    .append_data(&mut header, path, body.as_bytes())
                    .unwrap_or_else(|err| panic!("{err}"));
            }
            let gz = builder.into_inner().unwrap_or_else(|err| panic!("{err}"));
            gz.finish().unwrap_or_else(|err| panic!("{err}"));
        }
        tar_bytes
    }

    #[test]
    fn parses_and_verifies_sha256_checksums() {
        let payload = b"impasto-sdk-test-payload";
        let digest = Sha256::digest(payload);
        let mut hex = String::new();
        for byte in digest {
            use std::fmt::Write as _;
            let _ = write!(hex, "{byte:02x}");
        }
        let parsed = parse_sha256(&format!("{hex}  impasto-sdk-v0.1.0.tar.gz\n"))
            .unwrap_or_else(|err| panic!("{err}"));
        assert_eq!(parsed, hex);
        assert!(verify_sha256(payload, &parsed).is_ok());
        assert!(verify_sha256(b"tampered", &parsed).is_err());
        assert!(parse_sha256("not-a-hash").is_err());
    }

    #[test]
    fn inspects_supported_sdk_directory_layouts() {
        let dir = tempfile::tempdir().unwrap_or_else(|err| panic!("{err}"));
        let root = dir.path();

        // Direct framework root
        let direct = root.join("checkout");
        fs::create_dir_all(direct.join("crates/engine")).unwrap_or_else(|err| panic!("{err}"));
        fs::write(direct.join("Cargo.toml"), "[workspace]\n").unwrap_or_else(|err| panic!("{err}"));
        fs::write(direct.join("crates/engine/Cargo.toml"), "[package]\n")
            .unwrap_or_else(|err| panic!("{err}"));
        let resolved = inspect_candidate(&direct, SdkOrigin::Env)
            .unwrap_or_else(|| panic!("expected direct checkout"));
        assert_eq!(resolved.framework, direct);
        assert_eq!(resolved.tools, None);

        // Portable impasto-tools layout
        let portable = root.join("portable");
        let tools = portable.join("impasto-tools");
        fs::create_dir_all(tools.join("framework/crates/engine"))
            .unwrap_or_else(|err| panic!("{err}"));
        fs::write(tools.join("framework/Cargo.toml"), "[workspace]\n")
            .unwrap_or_else(|err| panic!("{err}"));
        fs::write(
            tools.join("framework/crates/engine/Cargo.toml"),
            "[package]\n",
        )
        .unwrap_or_else(|err| panic!("{err}"));
        let resolved = inspect_candidate(&portable, SdkOrigin::Portable)
            .unwrap_or_else(|| panic!("expected portable sdk"));
        assert_eq!(resolved.framework, tools.join("framework"));
        assert_eq!(resolved.tools, Some(tools));
    }

    #[test]
    fn installs_sdk_from_tarball_atomically() {
        let dir = tempfile::tempdir().unwrap_or_else(|err| panic!("{err}"));
        let target = dir.path().join("sdk/v0.1.0");
        let bytes = make_fake_sdk_tarball();

        let installed =
            install_tarball_bytes(&bytes, &target).unwrap_or_else(|err| panic!("{err}"));
        assert_eq!(installed.origin, SdkOrigin::Cache);
        assert_eq!(installed.framework, target.join("impasto-tools/framework"));
        assert!(installed.framework.join("Cargo.toml").is_file());

        // Re-installing over an existing directory succeeds atomically.
        let reinstalled =
            install_tarball_bytes(&bytes, &target).unwrap_or_else(|err| panic!("{err}"));
        assert_eq!(reinstalled.framework, installed.framework);
    }
}
