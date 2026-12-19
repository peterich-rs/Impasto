//! Deterministic `sync`-time xcconfig generation for iOS and macOS Runner projects.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

use super::DarwinPlatform;
use crate::plugins::write;
use crate::project::app::App;

/// Discovered host toolchain executables and `PATH` directories for Xcode GUI builds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ToolchainPaths {
    pub(crate) impasto_cli: PathBuf,
    pub(crate) cargo: PathBuf,
    pub(crate) rustup: PathBuf,
    pub(crate) toolchain_path: String,
}

impl ToolchainPaths {
    /// Discover `impasto`, `cargo`, `rustup`, `rustc`, and `clang` paths from the current environment.
    pub(crate) fn detect() -> Result<Self> {
        let impasto_cli = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("impasto"));
        let cargo = find_executable("cargo").unwrap_or_else(|| PathBuf::from("cargo"));
        let rustup = find_executable("rustup").unwrap_or_else(|| PathBuf::from("rustup"));

        let mut dirs = BTreeSet::new();
        let mut ordered = Vec::new();
        for tool in [
            Some(impasto_cli.clone()),
            Some(cargo.clone()),
            Some(rustup.clone()),
            find_executable("rustc"),
            find_executable("clang"),
        ]
        .into_iter()
        .flatten()
        {
            if tool.is_absolute()
                && let Some(parent) = tool.parent()
            {
                let text = parent.to_string_lossy().into_owned();
                if dirs.insert(text.clone()) {
                    ordered.push(text);
                }
            }
        }
        if ordered.is_empty() {
            ordered.push("/usr/bin".to_owned());
            ordered.push("/bin".to_owned());
        }
        Ok(Self {
            impasto_cli,
            cargo,
            rustup,
            toolchain_path: ordered.join(if cfg!(windows) { ";" } else { ":" }),
        })
    }
}

fn find_executable(name: &str) -> Option<PathBuf> {
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    if matches!(name, "cargo" | "rustup" | "rustc")
        && let Some(home) = std::env::var_os("HOME")
    {
        let cargo_bin = PathBuf::from(home).join(".cargo/bin").join(name);
        if cargo_bin.is_file() {
            return Some(cargo_bin);
        }
    }
    let output = Command::new("which").arg(name).output().ok()?;
    if output.status.success() {
        let line = String::from_utf8(output.stdout).ok()?;
        let trimmed = line.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    None
}

/// Inputs for deterministic `sync`-time xcconfig emission.
pub(crate) struct SyncXcconfigOptions<'a> {
    pub(crate) app: &'a App,
    pub(crate) platform: DarwinPlatform,
    pub(crate) sdk_root: &'a Path,
    pub(crate) plan_view_path: &'a Path,
    pub(crate) toolchain: &'a ToolchainPaths,
    pub(crate) entitlements_path: Option<&'a Path>,
}

/// Write `Generated.xcconfig`, `Debug.xcconfig`, and `Release.xcconfig` into `dir`.
///
/// Build phases NEVER mutate these files; all per-configuration and per-SDK paths use
/// Xcode build setting expansions (`$(CONFIGURATION)-$(PLATFORM_NAME)`) and
/// `$(IMPASTO_FLAVOR)` so simultaneous flavors and SDKs never collide.
pub(crate) fn write_sync_xcconfigs(opts: &SyncXcconfigOptions<'_>, dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    let generated = format_generated_xcconfig(opts)?;
    write(&dir.join("Generated.xcconfig"), &generated)?;
    for configuration in ["Debug", "Release"] {
        let config_text = format_configuration_xcconfig(opts, configuration)?;
        write(&dir.join(format!("{configuration}.xcconfig")), &config_text)?;
    }
    Ok(())
}

pub(crate) fn format_generated_xcconfig(opts: &SyncXcconfigOptions<'_>) -> Result<String> {
    let (bundle_id, build_number, signing) = match opts.platform {
        DarwinPlatform::Ios => {
            let team = opts.app.ios.development_team.as_deref().unwrap_or_default();
            let families = match opts.app.ios.device_families.as_slice() {
                [] => "1,2".to_owned(),
                values => values
                    .iter()
                    .map(u8::to_string)
                    .collect::<Vec<_>>()
                    .join(","),
            };
            let signing_style = opts.app.ios.provisioning_profile.as_ref().map_or_else(
                || "CODE_SIGN_STYLE = Automatic\n".to_owned(),
                |profile| {
                    let cert = opts
                        .app
                        .ios
                        .signing_certificate
                        .as_deref()
                        .unwrap_or("Apple Development");
                    format!(
                        "CODE_SIGN_STYLE = Manual\nPROVISIONING_PROFILE_SPECIFIER = {profile}\nCODE_SIGN_IDENTITY = {cert}\n"
                    )
                },
            );
            let entitlements = match opts.entitlements_path {
                Some(path) => format!("CODE_SIGN_ENTITLEMENTS = \"{}\"\n", xcconfig_path(path)?),
                None => String::new(),
            };
            (
                super::info_plist::ios_bundle_id(opts.app),
                opts.app.ios.build_number.unwrap_or(1),
                format!(
                    "DEVELOPMENT_TEAM = {team}\nTARGETED_DEVICE_FAMILY = {families}\n{signing_style}{entitlements}"
                ),
            )
        }
        DarwinPlatform::Macos => (
            opts.app.macos_id(),
            1,
            "CODE_SIGN_IDENTITY = -\n".to_owned(),
        ),
    };

    let flavor = opts.app.flavor.as_deref().unwrap_or("default");
    let app_root = xcconfig_path(&opts.app.root)?;
    let sdk_root = xcconfig_path(opts.sdk_root)?;
    let cli = xcconfig_path(&opts.toolchain.impasto_cli)?;
    let cargo = xcconfig_path(&opts.toolchain.cargo)?;
    let rustup = xcconfig_path(&opts.toolchain.rustup)?;
    let toolchain_path = xcconfig_value(&opts.toolchain.toolchain_path)?;
    let plan_view = xcconfig_path(opts.plan_view_path)?;

    Ok(format!(
        "PRODUCT_BUNDLE_IDENTIFIER = {bundle_id}\n\
MARKETING_VERSION = {version}\n\
CURRENT_PROJECT_VERSION = {build_number}\n\
{signing}\
IMPASTO_APP_ROOT = {app_root}\n\
IMPASTO_SDK = {sdk_root}\n\
IMPASTO_CLI = {cli}\n\
IMPASTO_CARGO = {cargo}\n\
IMPASTO_RUSTUP = {rustup}\n\
IMPASTO_TOOLCHAIN_PATH = {toolchain_path}\n\
IMPASTO_PLATFORM = {platform}\n\
IMPASTO_FLAVOR = {flavor}\n\
IMPASTO_PLAN_VIEW = {plan_view}\n\
IMPASTO_BUILD_OUT = $(IMPASTO_APP_ROOT)/build/darwin/$(IMPASTO_PLATFORM)/$(IMPASTO_FLAVOR)/$(CONFIGURATION)-$(PLATFORM_NAME)\n\
IMPASTO_RESOURCES = $(IMPASTO_BUILD_OUT)/resources\n",
        version = opts.app.version,
        platform = opts.platform.as_str(),
    ))
}

pub(crate) fn format_configuration_xcconfig(
    opts: &SyncXcconfigOptions<'_>,
    configuration: &str,
) -> Result<String> {
    let swift_debug = if configuration == "Debug" && opts.platform == DarwinPlatform::Ios {
        "SWIFT_ACTIVE_COMPILATION_CONDITIONS = $(inherited) DEBUG\n"
    } else {
        ""
    };
    Ok(format!(
        "{swift_debug}\
IMPASTO_BUILD_OUT = $(IMPASTO_APP_ROOT)/build/darwin/$(IMPASTO_PLATFORM)/$(IMPASTO_FLAVOR)/$(CONFIGURATION)-$(PLATFORM_NAME)\n\
IMPASTO_RESOURCES = $(IMPASTO_BUILD_OUT)/resources\n\
OTHER_LDFLAGS = $(inherited) \"$(IMPASTO_BUILD_OUT)/libimpasto_app.a\" @\"$(IMPASTO_BUILD_OUT)/linker.rsp\"\n"
    ))
}

fn xcconfig_path(path: &Path) -> Result<String> {
    let text = path.to_str().context("Xcode build paths must be UTF-8")?;
    xcconfig_value(text)
}

fn xcconfig_value(value: &str) -> Result<String> {
    if value.contains(['\n', '\r', '"']) {
        bail!("Xcode xcconfig value contains unsupported characters: {value:?}");
    }
    Ok(value.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xcconfig_isolates_flavors_and_exposes_toolchain_keys() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        std::fs::create_dir_all(root.join("src"))?;
        std::fs::write(root.join("src/main.tsx"), "export default () => null;\n")?;
        std::fs::write(
            root.join("app.toml"),
            r#"
name = "xc-fixture"
version = "1.2.3"
targets = ["ios", "macos"]

[flavors.staging]
bundle_id = "dev.impasto.xc.staging"
"#,
        )?;
        let app_default = App::load(root)?;
        let app_staging = App::load_flavor(root, Some("staging"))?;
        let toolchain = ToolchainPaths {
            impasto_cli: PathBuf::from("/opt/impasto/bin/impasto"),
            cargo: PathBuf::from("/Users/dev/.cargo/bin/cargo"),
            rustup: PathBuf::from("/Users/dev/.cargo/bin/rustup"),
            toolchain_path: "/opt/impasto/bin:/Users/dev/.cargo/bin:/usr/bin".to_owned(),
        };

        let out_default = root.join("gen-default");
        let out_staging = root.join("gen-staging");
        write_sync_xcconfigs(
            &SyncXcconfigOptions {
                app: &app_default,
                platform: DarwinPlatform::Ios,
                sdk_root: Path::new("/opt/impasto/sdk"),
                plan_view_path: Path::new("/tmp/views/default/debug.json"),
                toolchain: &toolchain,
                entitlements_path: None,
            },
            &out_default,
        )?;
        write_sync_xcconfigs(
            &SyncXcconfigOptions {
                app: &app_staging,
                platform: DarwinPlatform::Ios,
                sdk_root: Path::new("/opt/impasto/sdk"),
                plan_view_path: Path::new("/tmp/views/staging/debug.json"),
                toolchain: &toolchain,
                entitlements_path: None,
            },
            &out_staging,
        )?;

        let def_gen = std::fs::read_to_string(out_default.join("Generated.xcconfig"))?;
        let stg_gen = std::fs::read_to_string(out_staging.join("Generated.xcconfig"))?;
        let def_dbg = std::fs::read_to_string(out_default.join("Debug.xcconfig"))?;

        for key in [
            "IMPASTO_APP_ROOT",
            "IMPASTO_SDK",
            "IMPASTO_CLI",
            "IMPASTO_CARGO",
            "IMPASTO_RUSTUP",
            "IMPASTO_TOOLCHAIN_PATH",
            "IMPASTO_PLATFORM = ios",
            "IMPASTO_FLAVOR = default",
            "IMPASTO_PLAN_VIEW",
            "IMPASTO_BUILD_OUT = $(IMPASTO_APP_ROOT)/build/darwin/$(IMPASTO_PLATFORM)/$(IMPASTO_FLAVOR)/$(CONFIGURATION)-$(PLATFORM_NAME)",
            "IMPASTO_RESOURCES = $(IMPASTO_BUILD_OUT)/resources",
        ] {
            assert!(def_gen.contains(key), "missing {key:?} in:\n{def_gen}");
        }
        assert!(stg_gen.contains("IMPASTO_FLAVOR = staging"));
        assert!(stg_gen.contains("PRODUCT_BUNDLE_IDENTIFIER = dev.impasto.xc.staging"));
        assert!(def_dbg.contains(
            "OTHER_LDFLAGS = $(inherited) \"$(IMPASTO_BUILD_OUT)/libimpasto_app.a\" @\"$(IMPASTO_BUILD_OUT)/linker.rsp\""
        ));
        Ok(())
    }
}
