//! Framework SDK discovery, versioned caching, and verified release downloads.

use std::env;
use std::fmt;
use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use super::compat::CompatibilityManifest;
use crate::workflow::request::NetworkPolicy;

/// Version of this CLI executable, matched against cached and released SDKs.
pub const CLI_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Schema version for `impasto-tools/sdk-manifest.json`.
pub const SDK_MANIFEST_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SdkManifest {
    pub schema_version: u32,
    pub sdk_version: String,
    pub plan_schema_version: u32,
    pub template_version: u32,
    pub compat_sha256: String,
    pub gradle_included: bool,
}

impl SdkManifest {
    /// Build a manifest from `compat.json` bytes and whether `crates/cli/gradle/` is staged.
    pub fn from_compat_bytes(compat_bytes: &[u8], gradle_included: bool) -> Result<Self> {
        let compat_text = std::str::from_utf8(compat_bytes)
            .context("crates/cli/compat.json is not valid UTF-8")?;
        let compat: CompatibilityManifest =
            serde_json::from_str(compat_text).context("Parse crates/cli/compat.json")?;
        let compat_sha256 = sha256_hex(compat_bytes);
        Ok(Self {
            schema_version: SDK_MANIFEST_SCHEMA_VERSION,
            sdk_version: compat.cli_version,
            plan_schema_version: compat.plan_schema_version,
            template_version: compat.template_version,
            compat_sha256,
            gradle_included,
        })
    }
}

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
    resolve_with_policy(NetworkPolicy::Online)
}

/// Resolve the Framework SDK under the given [`NetworkPolicy`].
///
/// Under [`NetworkPolicy::Offline`], only already-present local SDKs are inspected
/// and no network download is ever attempted.
pub fn resolve_with_policy(network: NetworkPolicy) -> Result<ResolvedSdk> {
    let env_sdk = env::var_os("IMPASTO_SDK")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    resolve_with_policy_from(env_sdk.as_deref(), locate_existing(), network, || {
        install_from_release(CLI_VERSION)
    })
}

fn resolve_with_policy_from(
    env_sdk: Option<&Path>,
    existing: Option<ResolvedSdk>,
    network: NetworkPolicy,
    download: impl FnOnce() -> Result<ResolvedSdk>,
) -> Result<ResolvedSdk> {
    if let Some(candidate) = env_sdk {
        return inspect_candidate(candidate, SdkOrigin::Env).with_context(|| {
            format!(
                "IMPASTO_SDK ({}) does not contain a valid Impasto framework (missing Cargo.toml)",
                candidate.display()
            )
        });
    }

    if let Some(resolved) = existing {
        return Ok(resolved);
    }

    if network == NetworkPolicy::Offline {
        bail!(
            "No local Impasto Framework SDK found while running in --offline mode. \
             Set IMPASTO_SDK=/path/to/Impasto or install the SDK archive while online with \
             `impasto sdk install --archive <path>`"
        );
    }

    download()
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

/// Allows only `https://...` or loopback `http://127.0.0.1(:port)...`,
/// `http://[::1](:port)...`, `http://localhost(:port)...`.
pub(crate) fn validate_sdk_base_url(raw: &str) -> Result<&str> {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("https://") {
        let authority = rest.split('/').next().unwrap_or("");
        anyhow::ensure!(
            !authority.is_empty() && !authority.contains('@'),
            "Invalid IMPASTO_SDK_BASE_URL: {raw:?}"
        );
        return Ok(trimmed);
    }
    if let Some(rest) = trimmed.strip_prefix("http://") {
        let authority = rest.split('/').next().unwrap_or("");
        anyhow::ensure!(
            !authority.is_empty() && !authority.contains('@'),
            "Invalid IMPASTO_SDK_BASE_URL authority: {raw:?}"
        );
        let is_loopback = ["127.0.0.1", "[::1]", "localhost"].iter().any(|host| {
            authority.strip_prefix(host).is_some_and(|after| {
                after.is_empty()
                    || after.strip_prefix(':').is_some_and(|port| {
                        !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit())
                    })
            })
        });
        if is_loopback {
            return Ok(trimmed);
        }
        bail!(
            "Insecure IMPASTO_SDK_BASE_URL {raw:?}: only https:// or loopback http:// (127.0.0.1, [::1], localhost) is permitted"
        );
    }
    bail!("Unsupported IMPASTO_SDK_BASE_URL scheme: {raw:?} (expected https://)")
}

/// Acquires `SdkInstallGuard` BEFORE checking cache, re-checks `inspect_candidate` under lock,
/// and streams download + SHA-256 verification into a staging dir before atomic rename.
pub fn install_from_release(version: &str) -> Result<ResolvedSdk> {
    let version = version.trim_start_matches('v');
    let target_dir = cache_dir(version)?;
    let base = env::var("IMPASTO_SDK_BASE_URL")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_RELEASE_BASE.to_owned());
    install_from_release_to(version, &base, &target_dir)
}

fn install_from_release_to(
    version: &str,
    base_url: &str,
    target_dir: &Path,
) -> Result<ResolvedSdk> {
    let version = version.trim_start_matches('v');
    let base = validate_sdk_base_url(base_url)?.trim_end_matches('/');

    let parent = target_dir
        .parent()
        .context("Invalid Impasto SDK cache path")?;
    fs::create_dir_all(parent)?;
    let _guard = crate::project::locks::SdkInstallGuard::acquire(parent)?;

    if let Some(existing) = inspect_candidate(target_dir, SdkOrigin::Cache) {
        return Ok(existing);
    }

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

    let response = agent.get(&archive_url).call().with_context(|| {
        format!(
            "Failed to download SDK archive from {archive_url}. \
             Set IMPASTO_SDK=/path/to/Impasto or run `cargo impasto sdk install --archive <path>` for offline use"
        )
    })?;
    let reader = response.into_body().into_reader();
    install_tarball_reader_locked(reader, target_dir, Some(&expected_hex), Some(version))
}

/// Streams `File::open(archive)` under `SdkInstallGuard` without buffering the whole archive in RAM;
/// verifies `expected_sha256` when provided (or `<archive>.sha256` sidecar if present) and validates
/// `sdk-manifest.json` version.
pub fn install_from_archive(
    archive: &Path,
    version: &str,
    expected_sha256: Option<&str>,
) -> Result<ResolvedSdk> {
    let version = version.trim_start_matches('v');
    let target_dir = cache_dir(version)?;
    install_from_archive_to(archive, version, expected_sha256, &target_dir)
}

fn install_from_archive_to(
    archive: &Path,
    version: &str,
    expected_sha256: Option<&str>,
    target_dir: &Path,
) -> Result<ResolvedSdk> {
    let version = version.trim_start_matches('v');
    let sidecar_hex = if expected_sha256.is_none() {
        let mut sidecar_os = archive.as_os_str().to_os_string();
        sidecar_os.push(".sha256");
        let sidecar = PathBuf::from(sidecar_os);
        if sidecar.is_file() {
            let text = fs::read_to_string(&sidecar)
                .with_context(|| format!("Read SDK checksum sidecar {}", sidecar.display()))?;
            Some(parse_sha256(&text)?)
        } else {
            None
        }
    } else {
        None
    };
    let effective_sha256 = expected_sha256.or(sidecar_hex.as_deref());
    let file = fs::File::open(archive)
        .with_context(|| format!("Open SDK archive {}", archive.display()))?;
    let parent = target_dir
        .parent()
        .context("Invalid Impasto SDK cache path")?;
    fs::create_dir_all(parent)?;
    let _guard = crate::project::locks::SdkInstallGuard::acquire(parent)?;
    install_tarball_reader_locked(file, target_dir, effective_sha256, Some(version))
}

struct HashingReader<R> {
    inner: R,
    hasher: Sha256,
}

impl<R: std::io::Read> std::io::Read for HashingReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let count = self.inner.read(buf)?;
        if count > 0 {
            self.hasher.update(&buf[..count]);
        }
        Ok(count)
    }
}

#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "public streaming tarball entry point used by archive callers and tests"
    )
)]
pub fn install_tarball_reader(
    reader: impl std::io::Read,
    target_dir: &Path,
    expected_sha256: Option<&str>,
) -> Result<ResolvedSdk> {
    let parent = target_dir
        .parent()
        .context("Invalid Impasto SDK cache path")?;
    fs::create_dir_all(parent)?;
    let _guard = crate::project::locks::SdkInstallGuard::acquire(parent)?;
    install_tarball_reader_locked(reader, target_dir, expected_sha256, None)
}

fn install_tarball_reader_locked(
    reader: impl std::io::Read,
    target_dir: &Path,
    expected_sha256: Option<&str>,
    expected_version: Option<&str>,
) -> Result<ResolvedSdk> {
    let parent = target_dir
        .parent()
        .context("Invalid Impasto SDK cache path")?;
    let expected_hex = expected_sha256.map(parse_sha256).transpose()?;

    let staging = tempfile::tempdir_in(parent)?;
    let mut decoder = flate2::read::GzDecoder::new(HashingReader {
        inner: reader,
        hasher: Sha256::new(),
    });
    tar::Archive::new(&mut decoder)
        .unpack(staging.path())
        .context("Unpack Impasto Framework SDK archive")?;
    let mut hashing = decoder.into_inner();
    std::io::copy(&mut hashing, &mut std::io::sink())
        .context("Finish reading Impasto Framework SDK archive stream")?;

    if let Some(expected_hex) = expected_hex {
        let actual = digest_to_hex(hashing.hasher.finalize());
        if actual != expected_hex {
            bail!("SDK SHA-256 mismatch: expected {expected_hex}, got {actual}");
        }
    }

    let staged_root = find_unpacked_sdk_root(staging.path())
        .context("Impasto SDK archive is missing `impasto-tools/framework/Cargo.toml`")?;

    if let Some(expected_ver) = expected_version {
        let manifest_path = [
            staged_root.join("impasto-tools/sdk-manifest.json"),
            staged_root.join("sdk-manifest.json"),
        ]
        .into_iter()
        .find(|p| p.is_file());
        if let Some(manifest_path) = manifest_path {
            let manifest: SdkManifest = serde_json::from_slice(&fs::read(&manifest_path)?)
                .with_context(|| format!("Parse {}", manifest_path.display()))?;
            let actual_ver = manifest.sdk_version.trim_start_matches('v');
            anyhow::ensure!(
                actual_ver == expected_ver,
                "SDK archive version mismatch: expected {expected_ver}, archive contains {actual_ver}"
            );
        }
    }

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

#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "public tarball bytes helper retained for callers and tests"
    )
)]
pub fn install_tarball_bytes(bytes: &[u8], target_dir: &Path) -> Result<ResolvedSdk> {
    install_tarball_reader(bytes, target_dir, None)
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

pub(crate) fn run_install(
    version: Option<&str>,
    archive: Option<&Path>,
    sha256: Option<&str>,
) -> Result<()> {
    let version = version.unwrap_or(CLI_VERSION);
    let sdk = match archive {
        Some(path) => install_from_archive(path, version, sha256)?,
        None => {
            anyhow::ensure!(
                sha256.is_none(),
                "--sha256 can only be used together with --archive"
            );
            install_from_release(version)?
        }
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

fn digest_to_hex(digest: impl AsRef<[u8]>) -> String {
    let bytes = digest.as_ref();
    let mut actual = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(actual, "{byte:02x}");
    }
    actual
}

pub(crate) fn sha256_hex(data: &[u8]) -> String {
    digest_to_hex(Sha256::digest(data))
}

#[cfg(test)]
fn verify_sha256(data: &[u8], expected_hex: &str) -> Result<()> {
    let actual = sha256_hex(data);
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

    #[test]
    fn resolve_with_policy_offline_never_downloads() {
        let mut downloaded = false;
        let err = resolve_with_policy_from(None, None, NetworkPolicy::Offline, || {
            downloaded = true;
            bail!("unexpected download")
        });
        assert!(!downloaded);
        let message = err.expect_err("offline missing sdk must fail").to_string();
        assert!(message.contains("--offline"));
        assert!(message.contains("IMPASTO_SDK"));

        let local = ResolvedSdk {
            framework: PathBuf::from("/tmp/fake-sdk"),
            tools: None,
            origin: SdkOrigin::Cache,
        };
        let resolved =
            resolve_with_policy_from(None, Some(local.clone()), NetworkPolicy::Offline, || {
                downloaded = true;
                bail!("unexpected download")
            })
            .unwrap_or_else(|err| panic!("{err}"));
        assert!(!downloaded);
        assert_eq!(resolved, local);
    }

    #[test]
    fn validate_sdk_base_url_rejects_non_loopback_http_and_allows_https_or_loopback() {
        assert!(validate_sdk_base_url("https://github.com/org/repo/releases/download").is_ok());
        assert!(validate_sdk_base_url("http://127.0.0.1:8080/releases").is_ok());
        assert!(validate_sdk_base_url("http://[::1]:9000/releases").is_ok());
        assert!(validate_sdk_base_url("http://localhost:8080").is_ok());
        assert!(validate_sdk_base_url("http://localhost").is_ok());

        for bad in [
            "http://example.com/releases",
            "http://127.0.0.1.evil.com/releases",
            "http://localhost.evil.com/releases",
            "http://localhost:80@evil.com/releases",
            "ftp://github.com/releases",
            "file:///tmp/sdk",
        ] {
            assert!(
                validate_sdk_base_url(bad).is_err(),
                "expected base URL {bad:?} to be rejected"
            );
        }
    }

    #[test]
    fn install_tarball_reader_rejects_bad_sha256_without_polluting_target() {
        let dir = tempfile::tempdir().expect("tempdir");
        let target = dir.path().join("sdk/v0.1.0");
        let bytes = make_fake_sdk_tarball();
        let good_sha = sha256_hex(&bytes);
        let bad_sha = "0".repeat(64);
        assert_ne!(good_sha, bad_sha);

        let err = install_tarball_reader(bytes.as_slice(), &target, Some(&bad_sha));
        assert!(err.is_err());
        assert!(
            !target.exists(),
            "failed SHA-256 verification must not create or pollute target_dir"
        );

        let ok = install_tarball_reader(bytes.as_slice(), &target, Some(&good_sha))
            .expect("matching sha256 succeeds");
        assert!(ok.framework.join("Cargo.toml").is_file());
    }

    #[test]
    fn concurrent_install_from_release_downloads_only_once() {
        use std::io::{BufRead as _, BufReader, Write as _};
        use std::net::TcpListener;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::sync::{Arc, Barrier};

        let archive_bytes = Arc::new(make_fake_sdk_tarball());
        let sha_body = Arc::new(format!(
            "{}  impasto-sdk-v9.9.9.tar.gz\n",
            sha256_hex(&archive_bytes)
        ));
        let archive_hits = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));

        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind loopback");
        let port = listener.local_addr().expect("local addr").port();
        listener.set_nonblocking(true).expect("nonblocking");

        let server_archive = Arc::clone(&archive_bytes);
        let server_sha = Arc::clone(&sha_body);
        let server_hits = Arc::clone(&archive_hits);
        let server_stop = Arc::clone(&stop);
        let server = std::thread::spawn(move || {
            while !server_stop.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let mut reader = BufReader::new(&stream);
                        let mut req_line = String::new();
                        if reader.read_line(&mut req_line).is_err() {
                            continue;
                        }
                        loop {
                            let mut hdr = String::new();
                            if reader.read_line(&mut hdr).is_err() || hdr.trim().is_empty() {
                                break;
                            }
                        }
                        let path = req_line.split_whitespace().nth(1).unwrap_or("");
                        let body: &[u8] = if path.ends_with(".sha256") {
                            server_sha.as_bytes()
                        } else {
                            server_hits.fetch_add(1, Ordering::AcqRel);
                            std::thread::sleep(std::time::Duration::from_millis(25));
                            server_archive.as_slice()
                        };
                        let header = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = stream.write_all(header.as_bytes());
                        let _ = stream.write_all(body);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(2));
                    }
                    Err(_) => break,
                }
            }
        });

        let dir = tempfile::tempdir().expect("tempdir");
        let target = Arc::new(dir.path().join("sdk/v9.9.9"));
        let base_url = Arc::new(format!("http://127.0.0.1:{port}"));
        let barrier = Arc::new(Barrier::new(4));

        let mut handles = Vec::new();
        for _ in 0..4 {
            let target = Arc::clone(&target);
            let base_url = Arc::clone(&base_url);
            let barrier = Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                install_from_release_to("9.9.9", &base_url, &target)
            }));
        }
        for handle in handles {
            let resolved = handle
                .join()
                .expect("worker thread")
                .expect("install succeeds");
            assert!(resolved.framework.join("Cargo.toml").is_file());
        }

        stop.store(true, Ordering::Release);
        let _ = server.join();
        assert_eq!(
            archive_hits.load(Ordering::Acquire),
            1,
            "4 concurrent installs must trigger exactly 1 download"
        );
    }
}
