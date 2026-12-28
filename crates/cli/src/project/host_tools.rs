//! Unified host tool discovery shared by doctor and build workflows.
#![allow(dead_code, reason = "staged for subsequent toolchain PRs")]

use std::cmp::Ordering;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};

use super::compat::CompatibilityManifest;
use super::sdk;
use crate::plugins::graph::TargetPlatform;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CheckStatus {
    Ok,
    Warning,
    Missing,
    Incompatible,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCheck {
    pub name: String,
    pub status: CheckStatus,
    pub detail: Option<String>,
    pub fix: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JdkInfo {
    pub home: PathBuf,
    pub major_version: u32,
    pub raw_version: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct XcodeInfo {
    pub version: String,
    pub major_minor: (u32, u32),
    pub developer_dir: Option<PathBuf>,
}

/// Locate the Android SDK directory from environment variables or standard locations.
pub fn locate_android_sdk() -> Option<PathBuf> {
    env::var_os("ANDROID_HOME")
        .or_else(|| env::var_os("ANDROID_SDK_ROOT"))
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(default_android_sdk)
        .filter(|path| path.is_dir())
}

fn default_android_sdk() -> Option<PathBuf> {
    if cfg!(target_os = "windows") {
        let local = env::var_os("LOCALAPPDATA")?;
        return Some(PathBuf::from(local).join("Android/Sdk"));
    }
    let home = PathBuf::from(env::var_os("HOME")?);
    Some(home.join(if cfg!(target_os = "macos") {
        "Library/Android/sdk"
    } else {
        "Android/Sdk"
    }))
}

/// Locate the Android NDK matching `compat.android.ndk`, falling back to any valid
/// NDK found via environment variables or `<sdk>/ndk/`.
pub fn locate_android_ndk(sdk: &Path, compat: &CompatibilityManifest) -> Option<PathBuf> {
    let env_candidates = ["ANDROID_NDK_HOME", "ANDROID_NDK_ROOT"]
        .into_iter()
        .filter_map(|var| {
            env::var_os(var)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        });
    locate_android_ndk_with_env(sdk, compat, env_candidates)
}

fn locate_android_ndk_with_env(
    sdk: &Path,
    compat: &CompatibilityManifest,
    env_candidates: impl IntoIterator<Item = PathBuf>,
) -> Option<PathBuf> {
    let pinned = sdk.join("ndk").join(&compat.android.ndk);
    if is_valid_ndk(&pinned) {
        return Some(pinned);
    }

    for candidate in env_candidates {
        if is_valid_ndk(&candidate) {
            return Some(candidate);
        }
    }

    let ndk_root = sdk.join("ndk");
    let mut installed = fs::read_dir(ndk_root)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| is_valid_ndk(path))
        .collect::<Vec<_>>();
    installed.sort();
    installed.pop()
}

fn is_valid_ndk(path: &Path) -> bool {
    path.join("source.properties").is_file()
}

/// Locate a JDK installation and verify its major version.
pub fn locate_jdk(_compat: &CompatibilityManifest) -> Option<JdkInfo> {
    if let Some(home) = env::var_os("JAVA_HOME").filter(|v| !v.is_empty()) {
        let home = PathBuf::from(home);
        let java_bin = home
            .join("bin")
            .join(if cfg!(windows) { "java.exe" } else { "java" });
        if let Some(raw) = run_version_output(&java_bin, &["-version"])
            && let Some(major_version) = parse_java_major_version(&raw)
        {
            return Some(JdkInfo {
                home,
                major_version,
                raw_version: raw,
            });
        }
    }

    let raw = run_version_output(Path::new("java"), &["-version"])?;
    let major_version = parse_java_major_version(&raw)?;
    let home = discover_java_home().unwrap_or_default();
    Some(JdkInfo {
        home,
        major_version,
        raw_version: raw,
    })
}

fn discover_java_home() -> Option<PathBuf> {
    let output = Command::new("java")
        .args(["-XshowSettings:properties", "-version"])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stderr);
    for line in text.lines() {
        if let Some(value) = line.trim().strip_prefix("java.home = ") {
            let path = PathBuf::from(value.trim());
            if path.is_dir() {
                return Some(path);
            }
        }
    }
    None
}

/// Locate Xcode on macOS via `xcodebuild -version` and `xcode-select -p`.
pub fn locate_xcode(_compat: &CompatibilityManifest) -> Option<XcodeInfo> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let output = Command::new("xcodebuild").arg("-version").output().ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let (version, major_minor) = parse_xcode_version(&stdout)?;
    let developer_dir = Command::new("xcode-select")
        .arg("-p")
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| PathBuf::from(String::from_utf8_lossy(&out.stdout).trim()));
    Some(XcodeInfo {
        version,
        major_minor,
        developer_dir,
    })
}

/// Inspect the local environment against `compat`, optionally scoped to `platform`.
pub fn check_environment(
    platform: Option<TargetPlatform>,
    compat: &CompatibilityManifest,
) -> Vec<ToolCheck> {
    let mut checks = Vec::new();

    checks.push(ToolCheck {
        name: "Impasto CLI".to_owned(),
        status: CheckStatus::Ok,
        detail: Some(sdk::CLI_VERSION.to_owned()),
        fix: None,
    });

    match sdk::locate_existing() {
        Some(resolved) => checks.push(ToolCheck {
            name: "Impasto SDK".to_owned(),
            status: CheckStatus::Ok,
            detail: Some(format!(
                "{} ({})",
                resolved.framework.display(),
                resolved.origin
            )),
            fix: None,
        }),
        None => checks.push(ToolCheck {
            name: "Impasto SDK".to_owned(),
            status: CheckStatus::Missing,
            detail: None,
            fix: Some("Run `cargo impasto sdk install` or set IMPASTO_SDK".to_owned()),
        }),
    }

    checks.push(check_rust(compat));

    let check_android = matches!(platform, None | Some(TargetPlatform::Android));
    let check_apple = matches!(
        platform,
        None | Some(TargetPlatform::Ios | TargetPlatform::Macos)
    );
    let check_ohos = matches!(platform, None | Some(TargetPlatform::Ohos));

    if check_android {
        checks.extend(check_android_tools(compat));
    }

    if check_apple && cfg!(target_os = "macos") {
        checks.push(check_xcode(compat));
    }

    if check_ohos {
        checks.extend(check_ohos_tools());
    }

    checks
}

fn check_ohos_tools() -> Vec<ToolCheck> {
    let mut checks = Vec::new();
    match crate::platforms::ohos::cargo::locate_ohos_sdk(None) {
        Ok(sdk) => checks.push(ToolCheck {
            name: "OHOS SDK / NDK".to_owned(),
            status: CheckStatus::Ok,
            detail: Some(sdk.display().to_string()),
            fix: None,
        }),
        Err(_) => checks.push(ToolCheck {
            name: "OHOS SDK / NDK".to_owned(),
            status: CheckStatus::Missing,
            detail: None,
            fix: Some("Install DevEco Studio or set OHOS_NDK_HOME / DEVECO_SDK_HOME".to_owned()),
        }),
    }
    match crate::platforms::ohos::hvigor::locate_hvigorw() {
        Some(path) => checks.push(ToolCheck {
            name: "hvigorw".to_owned(),
            status: CheckStatus::Ok,
            detail: Some(path.display().to_string()),
            fix: None,
        }),
        None => checks.push(ToolCheck {
            name: "hvigorw".to_owned(),
            status: CheckStatus::Missing,
            detail: None,
            fix: Some("Install DevEco Studio or set HVIGORW_PATH".to_owned()),
        }),
    }
    match crate::platforms::ohos::hdc::locate_hdc() {
        Some(path) => checks.push(ToolCheck {
            name: "hdc".to_owned(),
            status: CheckStatus::Ok,
            detail: Some(path.display().to_string()),
            fix: None,
        }),
        None => checks.push(ToolCheck {
            name: "hdc".to_owned(),
            status: CheckStatus::Missing,
            detail: None,
            fix: Some("Install OpenHarmony toolchains or set HDC_PATH".to_owned()),
        }),
    }
    checks
}

fn check_rust(compat: &CompatibilityManifest) -> ToolCheck {
    let Some(raw) = run_stdout(Path::new("rustc"), &["--version"]) else {
        return ToolCheck {
            name: "Rust".to_owned(),
            status: CheckStatus::Missing,
            detail: None,
            fix: Some("Install Rust from https://rustup.rs".to_owned()),
        };
    };
    let installed = raw.split_whitespace().nth(1);
    let status = installed.map_or(CheckStatus::Warning, |version| {
        if compare_versions(version, &compat.rust_msrv) == Some(Ordering::Less) {
            CheckStatus::Incompatible
        } else {
            CheckStatus::Ok
        }
    });
    let fix = (status == CheckStatus::Incompatible).then(|| {
        format!(
            "Upgrade Rust to {} or later with `rustup update`",
            compat.rust_msrv
        )
    });
    ToolCheck {
        name: "Rust".to_owned(),
        status,
        detail: Some(raw),
        fix,
    }
}

fn check_android_tools(compat: &CompatibilityManifest) -> Vec<ToolCheck> {
    let mut checks = Vec::new();
    match locate_jdk(compat) {
        Some(jdk) if jdk.major_version >= compat.java.min => checks.push(ToolCheck {
            name: "JDK".to_owned(),
            status: CheckStatus::Ok,
            detail: Some(format!(
                "Java {} ({})",
                jdk.major_version,
                jdk.home.display()
            )),
            fix: None,
        }),
        Some(jdk) => checks.push(ToolCheck {
            name: "JDK".to_owned(),
            status: CheckStatus::Incompatible,
            detail: Some(format!(
                "Java {} (minimum {})",
                jdk.major_version, compat.java.min
            )),
            fix: Some(format!(
                "Install JDK {} and set JAVA_HOME",
                compat.java.recommended
            )),
        }),
        None => checks.push(ToolCheck {
            name: "JDK".to_owned(),
            status: CheckStatus::Missing,
            detail: None,
            fix: Some(format!(
                "Install JDK {} and set JAVA_HOME",
                compat.java.recommended
            )),
        }),
    }

    match locate_android_sdk() {
        Some(sdk_path) => {
            checks.push(ToolCheck {
                name: "Android SDK".to_owned(),
                status: CheckStatus::Ok,
                detail: Some(sdk_path.display().to_string()),
                fix: None,
            });
            match locate_android_ndk(&sdk_path, compat) {
                Some(ndk_path) => {
                    let version = ndk_path
                        .file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or_default();
                    let status = if version == compat.android.ndk {
                        CheckStatus::Ok
                    } else {
                        CheckStatus::Incompatible
                    };
                    let fix = (status == CheckStatus::Incompatible).then(|| {
                        format!(
                            "Install Android NDK {} (found {version}) in Android Studio SDK Manager",
                            compat.android.ndk
                        )
                    });
                    checks.push(ToolCheck {
                        name: "Android NDK".to_owned(),
                        status,
                        detail: Some(ndk_path.display().to_string()),
                        fix,
                    });
                }
                None => checks.push(ToolCheck {
                    name: "Android NDK".to_owned(),
                    status: CheckStatus::Missing,
                    detail: None,
                    fix: Some(format!(
                        "Install Android NDK {} in Android Studio SDK Manager",
                        compat.android.ndk
                    )),
                }),
            }
        }
        None => {
            checks.push(ToolCheck {
                name: "Android SDK".to_owned(),
                status: CheckStatus::Missing,
                detail: None,
                fix: Some("Set ANDROID_HOME".to_owned()),
            });
            checks.push(ToolCheck {
                name: "Android NDK".to_owned(),
                status: CheckStatus::Missing,
                detail: None,
                fix: Some(format!(
                    "Install Android SDK and NDK {}",
                    compat.android.ndk
                )),
            });
        }
    }

    match run_stdout(Path::new("adb"), &["version"]) {
        Some(version) => checks.push(ToolCheck {
            name: "adb".to_owned(),
            status: CheckStatus::Ok,
            detail: Some(version),
            fix: None,
        }),
        None => checks.push(ToolCheck {
            name: "adb".to_owned(),
            status: CheckStatus::Missing,
            detail: None,
            fix: Some("Install Android SDK Platform-Tools and add them to PATH".to_owned()),
        }),
    }

    checks
}

fn check_xcode(compat: &CompatibilityManifest) -> ToolCheck {
    match locate_xcode(compat) {
        Some(info) => {
            let status = if compare_versions(&info.version, &compat.apple.xcode_min)
                == Some(Ordering::Less)
            {
                CheckStatus::Incompatible
            } else {
                CheckStatus::Ok
            };
            let fix = (status == CheckStatus::Incompatible)
                .then(|| format!("Upgrade Xcode to {} or later", compat.apple.xcode_min));
            ToolCheck {
                name: "Xcode".to_owned(),
                status,
                detail: Some(format!("Xcode {}", info.version)),
                fix,
            }
        }
        None => ToolCheck {
            name: "Xcode".to_owned(),
            status: CheckStatus::Missing,
            detail: None,
            fix: Some("Install Xcode and select it with xcode-select".to_owned()),
        },
    }
}

fn run_version_output(program: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new(program).args(args).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let text = if stderr.trim().is_empty() {
        String::from_utf8_lossy(&output.stdout)
    } else {
        stderr
    };
    text.lines().next().map(|line| line.trim().to_owned())
}

fn run_stdout(program: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new(program).args(args).output().ok()?;
    output.status.success().then(|| {
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect::<Vec<_>>()
            .join(" · ")
    })
}

fn parse_java_major_version(raw: &str) -> Option<u32> {
    let start = raw.find('"')? + 1;
    let rest = &raw[start..];
    let end = rest.find('"')?;
    let version = &rest[..end];
    let mut parts = version.split(['.', '-', '_']);
    let first: u32 = parts.next()?.parse().ok()?;
    if first == 1 {
        parts.next()?.parse().ok()
    } else {
        Some(first)
    }
}

fn parse_xcode_version(stdout: &str) -> Option<(String, (u32, u32))> {
    let line = stdout.lines().next()?.trim();
    let version = line.strip_prefix("Xcode ")?.trim();
    let mut parts = version
        .split('.')
        .filter_map(|part| part.parse::<u32>().ok());
    let major = parts.next()?;
    let minor = parts.next().unwrap_or(0);
    Some((version.to_owned(), (major, minor)))
}

fn compare_versions(a: &str, b: &str) -> Option<Ordering> {
    let parse = |raw: &str| -> Option<Vec<u32>> {
        let core = raw.split(['-', '+']).next()?;
        let parts = core
            .split('.')
            .map(str::parse::<u32>)
            .collect::<Result<Vec<_>, _>>()
            .ok()?;
        (!parts.is_empty()).then_some(parts)
    };
    let mut lhs = parse(a)?;
    let mut rhs = parse(b)?;
    let len = lhs.len().max(rhs.len());
    lhs.resize(len, 0);
    rhs.resize(len, 0);
    Some(lhs.cmp(&rhs))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_java_and_xcode_versions() {
        assert_eq!(
            parse_java_major_version(r#"openjdk version "17.0.12" 2024-07-16"#),
            Some(17)
        );
        assert_eq!(
            parse_java_major_version(r#"java version "1.8.0_401""#),
            Some(8)
        );
        assert_eq!(
            parse_java_major_version(r#"openjdk version "21""#),
            Some(21)
        );

        assert_eq!(
            parse_xcode_version("Xcode 16.2\nBuild version 16C5032a\n"),
            Some(("16.2".to_owned(), (16, 2)))
        );
        assert_eq!(
            parse_xcode_version("Xcode 15\n"),
            Some(("15".to_owned(), (15, 0)))
        );
        assert_eq!(
            compare_versions("1.85.0", "1.84.1"),
            Some(Ordering::Greater)
        );
        assert_eq!(compare_versions("15.0", "15.0.0"), Some(Ordering::Equal));
        assert_eq!(compare_versions("14.3", "15.0"), Some(Ordering::Less));
    }

    #[test]
    fn locate_android_ndk_prefers_pinned_version() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let sdk = dir.path();
        let compat = CompatibilityManifest::embedded()?;
        let other = sdk.join("ndk/27.0.0");
        fs::create_dir_all(&other)?;
        fs::write(other.join("source.properties"), "Pkg.Revision = 27.0.0\n")?;
        assert_eq!(locate_android_ndk_with_env(sdk, &compat, []), Some(other));

        let env_ndk = dir.path().join("env-ndk/27.3.0");
        fs::create_dir_all(&env_ndk)?;
        fs::write(env_ndk.join("source.properties"), "Pkg.Revision = 27.3.0\n")?;
        assert_eq!(
            locate_android_ndk_with_env(sdk, &compat, [env_ndk.clone()]),
            Some(env_ndk.clone())
        );

        let pinned = sdk.join("ndk").join(&compat.android.ndk);
        fs::create_dir_all(&pinned)?;
        fs::write(
            pinned.join("source.properties"),
            format!("Pkg.Revision = {}\n", compat.android.ndk),
        )?;
        assert_eq!(
            locate_android_ndk_with_env(sdk, &compat, [env_ndk]),
            Some(pinned.clone())
        );
        assert_eq!(locate_android_ndk(sdk, &compat), Some(pinned));
        Ok(())
    }
}
