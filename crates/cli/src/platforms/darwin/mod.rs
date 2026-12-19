//! Shared Apple (iOS and macOS) toolchain helpers and backend modules.

pub(crate) mod backend;
pub(crate) mod cargo;
pub(crate) mod info_plist;
pub(crate) mod swiftpm;
pub(crate) mod xcconfig;
pub(crate) mod xcode;

use std::fs;
use std::path::Path;
use std::process::Output;

use anyhow::{Context, Result, bail};

use crate::plugins::graph::TargetPlatform;
use crate::project::ios_config::IosPlatform;

/// Supported Apple target platforms.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum DarwinPlatform {
    Ios,
    Macos,
}

impl DarwinPlatform {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Ios => "ios",
            Self::Macos => "macos",
        }
    }

    pub(crate) fn parse(raw: &str) -> Result<Self> {
        match raw {
            "ios" => Ok(Self::Ios),
            "macos" => Ok(Self::Macos),
            _ => bail!("Unknown Darwin platform {raw:?}; expected ios or macos"),
        }
    }

    pub(crate) fn target_platform(self) -> TargetPlatform {
        match self {
            Self::Ios => TargetPlatform::Ios,
            Self::Macos => TargetPlatform::Macos,
        }
    }

    pub(crate) fn swift_platform_decl(self) -> &'static str {
        match self {
            Self::Ios => ".iOS(.v15)",
            Self::Macos => ".macOS(.v13)",
        }
    }

    pub(crate) fn min_os_default(self) -> &'static str {
        match self {
            Self::Ios => "15.0",
            Self::Macos => "13.0",
        }
    }

    pub(crate) fn deployment_target_env(self) -> &'static str {
        match self {
            Self::Ios => "IPHONEOS_DEPLOYMENT_TARGET",
            Self::Macos => "MACOSX_DEPLOYMENT_TARGET",
        }
    }

    #[allow(dead_code, reason = "wired in PR 9 ios unification")]
    pub(crate) fn app_package_name(self) -> &'static str {
        match self {
            Self::Ios => "impasto-app-ios",
            Self::Macos => "impasto-app-macos",
        }
    }

    #[allow(dead_code, reason = "wired in PR 9 ios unification")]
    pub(crate) fn host_label(self) -> &'static str {
        match self {
            Self::Ios => "iOS",
            Self::Macos => "macOS",
        }
    }

    pub(crate) fn default_sdk(self) -> DarwinSdk {
        match self {
            Self::Ios => DarwinSdk::IphoneOs,
            Self::Macos => DarwinSdk::MacOs,
        }
    }
}

/// Apple SDK identifier matching Xcode's `PLATFORM_NAME` / `-sdk`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum DarwinSdk {
    IphoneOs,
    IphoneSimulator,
    MacOs,
}

impl DarwinSdk {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::IphoneOs => "iphoneos",
            Self::IphoneSimulator => "iphonesimulator",
            Self::MacOs => "macosx",
        }
    }

    pub(crate) fn parse(raw: &str) -> Result<Self> {
        let normalized = raw.trim().to_ascii_lowercase();
        if normalized == "iphoneos" || normalized.starts_with("iphoneos") {
            return Ok(Self::IphoneOs);
        }
        if normalized == "iphonesimulator" || normalized.starts_with("iphonesimulator") {
            return Ok(Self::IphoneSimulator);
        }
        if normalized == "macosx" || normalized.starts_with("macosx") {
            return Ok(Self::MacOs);
        }
        bail!("Unsupported Darwin SDK {raw:?}; expected iphoneos, iphonesimulator, or macosx")
    }

    #[allow(dead_code, reason = "wired in PR 9 ios unification")]
    pub(crate) fn platform(self) -> DarwinPlatform {
        match self {
            Self::IphoneOs | Self::IphoneSimulator => DarwinPlatform::Ios,
            Self::MacOs => DarwinPlatform::Macos,
        }
    }

    pub(crate) fn destination(self, arch: &str) -> String {
        match self {
            Self::IphoneOs => "generic/platform=iOS".to_owned(),
            Self::IphoneSimulator => "generic/platform=iOS Simulator".to_owned(),
            Self::MacOs => format!("platform=macOS,arch={arch}"),
        }
    }

    #[allow(dead_code, reason = "wired in PR 9 ios unification")]
    pub(crate) fn from_ios_platform(platform: IosPlatform) -> Self {
        match platform {
            IosPlatform::Device => Self::IphoneOs,
            IosPlatform::Simulator => Self::IphoneSimulator,
        }
    }
}

/// Concrete SDK, architectures, and minimum OS deployment target for a Darwin build.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DarwinTarget {
    pub(crate) sdk: DarwinSdk,
    pub(crate) archs: Vec<String>,
    pub(crate) min_os: String,
}

impl DarwinTarget {
    #[allow(dead_code, reason = "wired in PR 9 ios unification")]
    pub(crate) fn from_ios_platform(platform: IosPlatform) -> Result<Self> {
        let (_triple, arch) = platform.target()?;
        let sdk = DarwinSdk::from_ios_platform(platform);
        Ok(Self {
            sdk,
            archs: vec![arch.to_owned()],
            min_os: DarwinPlatform::Ios.min_os_default().to_owned(),
        })
    }

    pub(crate) fn for_host_macos() -> Result<Self> {
        let arch = host_macos_arch()?;
        Ok(Self {
            sdk: DarwinSdk::MacOs,
            archs: vec![arch.to_owned()],
            min_os: DarwinPlatform::Macos.min_os_default().to_owned(),
        })
    }

    pub(crate) fn rust_triples(&self) -> Result<Vec<&'static str>> {
        if self.archs.is_empty() {
            bail!(
                "No target architectures specified for Darwin SDK {}",
                self.sdk.as_str()
            );
        }
        let mut triples = Vec::with_capacity(self.archs.len());
        for arch in &self.archs {
            let triple = rust_triple_for(self.sdk, arch)?;
            if !triples.contains(&triple) {
                triples.push(triple);
            }
        }
        Ok(triples)
    }
}

pub(crate) fn host_macos_arch() -> Result<&'static str> {
    match std::env::consts::ARCH {
        "aarch64" => Ok("arm64"),
        "x86_64" => Ok("x86_64"),
        arch => bail!("Unsupported macOS host architecture {arch}"),
    }
}

pub(crate) fn host_macos_triple() -> Result<&'static str> {
    match std::env::consts::ARCH {
        "aarch64" => Ok("aarch64-apple-darwin"),
        "x86_64" => Ok("x86_64-apple-darwin"),
        arch => bail!("Unsupported macOS host architecture {arch}"),
    }
}

pub(crate) fn rust_triple_for(sdk: DarwinSdk, arch: &str) -> Result<&'static str> {
    match (sdk, arch) {
        (DarwinSdk::IphoneOs, "arm64") => Ok("aarch64-apple-ios"),
        (DarwinSdk::IphoneSimulator, "arm64") => Ok("aarch64-apple-ios-sim"),
        (DarwinSdk::IphoneSimulator, "x86_64") => Ok("x86_64-apple-ios"),
        (DarwinSdk::MacOs, "arm64") => Ok("aarch64-apple-darwin"),
        (DarwinSdk::MacOs, "x86_64") => Ok("x86_64-apple-darwin"),
        _ => bail!(
            "Unsupported architecture {arch:?} for Darwin SDK {}",
            sdk.as_str()
        ),
    }
}

#[allow(dead_code, reason = "wired in PR 9 ios unification")]
pub(crate) fn lock_directory(path: &Path) -> Result<fs::File> {
    fs::create_dir_all(path)?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path.join(".build.lock"))?;
    lock.lock().context("Lock Darwin build artifacts")?;
    Ok(lock)
}

pub(crate) fn require_output(output: Output, action: &str) -> Result<String> {
    if !output.status.success() {
        bail!(
            "{action} failed ({})\n{}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
    }
    String::from_utf8(output.stdout).with_context(|| format!("{action} returned invalid UTF-8"))
}

pub(crate) fn swift_string(value: &str) -> String {
    let escaped = value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r");
    format!("\"{escaped}\"")
}

#[cfg(unix)]
pub(crate) fn symlink(source: &Path, alias: &Path) -> Result<()> {
    if fs::read_link(alias)
        .as_deref()
        .is_ok_and(|current| current == source)
    {
        return Ok(());
    }
    if let Ok(meta) = fs::symlink_metadata(alias) {
        if meta.file_type().is_dir() {
            fs::remove_dir_all(alias)?;
        } else {
            fs::remove_file(alias)?;
        }
    }
    std::os::unix::fs::symlink(source, alias)?;
    Ok(())
}

#[cfg(windows)]
pub(crate) fn symlink(source: &Path, alias: &Path) -> Result<()> {
    if fs::read_link(alias)
        .as_deref()
        .is_ok_and(|current| current == source)
    {
        return Ok(());
    }
    if fs::symlink_metadata(alias).is_ok() {
        fs::remove_dir(alias)?;
    }
    std::os::windows::fs::symlink_dir(source, alias)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_supported_darwin_triples_and_rejects_unknown_archs() -> Result<()> {
        assert_eq!(
            rust_triple_for(DarwinSdk::IphoneOs, "arm64")?,
            "aarch64-apple-ios"
        );
        assert_eq!(
            rust_triple_for(DarwinSdk::IphoneSimulator, "arm64")?,
            "aarch64-apple-ios-sim"
        );
        assert_eq!(
            rust_triple_for(DarwinSdk::IphoneSimulator, "x86_64")?,
            "x86_64-apple-ios"
        );
        assert_eq!(
            rust_triple_for(DarwinSdk::MacOs, "arm64")?,
            "aarch64-apple-darwin"
        );
        assert_eq!(
            rust_triple_for(DarwinSdk::MacOs, "x86_64")?,
            "x86_64-apple-darwin"
        );
        assert!(rust_triple_for(DarwinSdk::IphoneOs, "x86_64").is_err());
        assert!(rust_triple_for(DarwinSdk::MacOs, "riscv64").is_err());
        Ok(())
    }
}
