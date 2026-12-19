use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

use anyhow::{Context, Result, bail};
use serde_json::Value;

mod delivery;
mod devices;
mod manifest;
#[cfg(target_os = "macos")]
pub(crate) mod usbmuxd;
mod watch;

pub(crate) use crate::project::ios_config::IosPlatform;
pub(crate) use delivery::{archive, export_ipa, xcframework};
#[cfg(target_os = "macos")]
use devices::launch_physical;
use devices::{RunDevice, choose_device};
#[cfg(target_os = "macos")]
pub(crate) use devices::{physical_devices, simulators};
pub(crate) use manifest::{
    app_plist, bundle_id, plist_xml, verify_runner_entitlements, verify_runner_privacy,
    write_privacy_manifest,
};
use manifest::{configured_url_types, plist_json, swift_sources, write_entitlements};

use crate::{
    plugins::{self, NativeBuild},
    project::{app::App, toolchain},
    workflow::build::{BuildOptions, PlatformArtifact, bundle_for_host, manifest_snapshot},
};

fn require_platform(app: &App) -> Result<()> {
    app.require("ios")?;
    if !cfg!(target_os = "macos") {
        bail!("Building and running iOS apps requires macOS and Xcode");
    }
    Ok(())
}

pub(crate) fn build(app: &App, options: &BuildOptions, platform: IosPlatform) -> Result<PathBuf> {
    build_artifact(app, options, platform).map(|built| built.path)
}

fn build_artifact(
    app: &App,
    options: &BuildOptions,
    platform: IosPlatform,
) -> Result<PlatformArtifact> {
    let prepared = prepare_application(app, options, platform)?;
    let application = prepared.path.join(format!(
        "xcode/Build/Products/{}-{}/Impasto.app",
        prepared.configuration,
        platform.sdk()
    ));
    crate::project::branding::clean_product(&application)?;
    let mut command = prepared.xcodebuild();
    command.arg("build");
    let step = toolchain::Step::start(format!(
        "Building iOS app with Xcode ({}, {})",
        platform.sdk(),
        prepared.configuration
    ));
    toolchain::run_verbose(command, "Build iOS application", prepared.verbose)?;
    step.finish();
    verify_application(&application, !options.debug)?;
    crate::project::branding::verify_bundle_id(
        app,
        &application.join("Info.plist"),
        &bundle_id(app),
    )?;
    if platform == IosPlatform::Device {
        verify_signature(&application)?;
    }
    Ok(PlatformArtifact {
        path: application.clone(),
        plugin_manifest: prepared.plugin_manifest,
        script_mode: options.script_mode,
        packaged_script: Some(application.join(if options.debug { "app.js" } else { "app.bin" })),
    })
}

struct PreparedApplication {
    path: PathBuf,
    project: PathBuf,
    framework: PathBuf,
    configuration: &'static str,
    platform: IosPlatform,
    architecture: &'static str,
    verbose: bool,
    info_plist: Option<PathBuf>,
    plugin_manifest: Option<Vec<u8>>,
    _lock: fs::File,
    _native: NativeBuild,
}

impl PreparedApplication {
    fn xcodebuild(&self) -> Command {
        let mut command = Command::new("xcodebuild");
        command
            .current_dir(&self.project)
            .env("IMPASTO_ROOT", &self.framework)
            .args(["-project", "Runner.xcodeproj", "-scheme", "Runner"])
            .args(["-configuration", self.configuration])
            .args(["-sdk", self.platform.sdk(), "-destination"])
            .arg(match self.platform {
                IosPlatform::Device => "generic/platform=iOS",
                IosPlatform::Simulator => "generic/platform=iOS Simulator",
            })
            .arg("-derivedDataPath")
            .arg(self.path.join("xcode"))
            .arg(format!("ARCHS={}", self.architecture));
        if let Some(plist) = &self.info_plist {
            let mut argument = std::ffi::OsString::from("INFOPLIST_FILE=");
            argument.push(plist);
            command.arg(argument);
        }
        if !self.verbose {
            command.arg("-quiet");
        }
        if self.platform == IosPlatform::Simulator {
            command.arg("CODE_SIGNING_ALLOWED=NO");
        }
        command
    }
}

fn prepare_application(
    app: &App,
    options: &BuildOptions,
    platform: IosPlatform,
) -> Result<PreparedApplication> {
    require_platform(app)?;
    if platform == IosPlatform::Device && app.ios.development_team.is_none() {
        bail!(
            "Set ios.development_team in app.toml to build for an iOS device. Use --ios-simulator to build for a simulator"
        );
    }
    let framework = toolchain::framework()?;
    crate::project::create::scaffold(app)?;
    let (target, architecture) = platform.target()?;
    let profile = if options.debug { "debug" } else { "release" };
    let configuration = if options.debug { "Debug" } else { "Release" };
    let base = app.build_dir().join("ios");
    let path = base.join(platform.sdk()).join(profile);
    let lock = lock_directory(&path)?;
    let step = toolchain::Step::start("Preparing iOS plugins");
    let mut native = plugins::prepare(app, "ios", options.verbose)?;
    step.finish();
    let minimum = "15.0";
    let step = toolchain::Step::start(format!("Bundling iOS application ({profile})"));
    let bundle = bundle_for_host(app, options, "ios", &path.join("bundle"), &mut native)?;
    step.finish();
    let rust_target_dir = toolchain::target_dir(&app.root.join("build/ios/target"))?;
    let archive_lock = lock_directory(&rust_target_dir.join(".impasto-ios"))?;
    let step = toolchain::Step::start(format!("Compiling iOS Rust host ({target}, {profile})"));
    let flags = build_rust(
        &native.workspace,
        &rust_target_dir,
        target,
        options,
        &native.package,
        minimum,
        native.native_exports(),
    )?;
    step.finish();
    let library = path.join("libimpasto_app.a");
    fs::copy(
        rust_target_dir
            .join(target)
            .join(profile)
            .join("libimpasto_app.a"),
        &library,
    )?;
    drop(archive_lock);
    let resources = path.join("resources");
    crate::workflow::build::stage_assets(
        app,
        &framework,
        &resources,
        &bundle,
        "ios",
        options.trace,
    )?;
    let glue = app.generated_dir().join("darwin/ios");
    let sdk = platform.sdk();
    let settings = crate::workflow::build::darwin_settings(&library, &resources, &flags)?;
    let signing = app.ios.provisioning_profile.as_ref().map_or_else(
        || "CODE_SIGN_STYLE = Automatic\n".to_owned(),
        |profile| {
            let certificate = app.ios.signing_certificate.as_deref().unwrap_or("Apple Development");
            format!("CODE_SIGN_STYLE = Manual\nPROVISIONING_PROFILE_SPECIFIER = {profile}\nCODE_SIGN_IDENTITY = {certificate}\n")
        }
    );
    let families = match app.ios.device_families.as_slice() {
        [] => "1,2".to_owned(),
        values => values
            .iter()
            .map(u8::to_string)
            .collect::<Vec<_>>()
            .join(","),
    };
    let domains = write_entitlements(&glue, &app.ios)?;
    let team = app.ios.development_team.as_deref().unwrap_or_default();
    let sdk_settings = settings
        .lines()
        .map(|line| line.replacen(" = ", &format!("[sdk={sdk}*] = "), 1) + "\n")
        .collect::<String>();
    plugins::write(
        &glue.join(format!("{configuration}.{sdk}.xcconfig")),
        &sdk_settings,
    )?;
    let swift_debug = if options.debug {
        "SWIFT_ACTIVE_COMPILATION_CONDITIONS = $(inherited) DEBUG\n"
    } else {
        ""
    };
    plugins::write(
        &glue.join(format!("{configuration}.xcconfig")),
        &format!(
            "DEVELOPMENT_TEAM = {team}\nTARGETED_DEVICE_FAMILY = {families}\n{signing}{domains}{swift_debug}#include? \"{configuration}.iphoneos.xcconfig\"\n#include? \"{configuration}.iphonesimulator.xcconfig\"\n",
        ),
    )?;
    let background_modes = native
        .inputs()
        .projects
        .iter()
        .flat_map(|project| project.background_modes.iter().cloned())
        .collect::<std::collections::BTreeSet<_>>();
    let source = app.root.join("ios/Runner/Info.plist");
    let mut updates = plist::Dictionary::new();
    updates.extend(
        app.ios
            .usage_descriptions
            .iter()
            .map(|(key, text)| (key.clone(), plist::Value::String(text.clone()))),
    );
    if let Some(urls) = configured_url_types(&source, &app.ios.url_schemes)? {
        updates.insert("CFBundleURLTypes".to_owned(), plist::Value::Array(urls));
    }
    if !background_modes.is_empty() {
        let document = plist_json(&source)?;
        let configured = document.get("UIBackgroundModes");
        let mut modes = configured
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if configured.is_some_and(|value| !value.is_array()) {
            bail!("UIBackgroundModes must be an array of strings");
        }
        for mode in background_modes {
            if !modes
                .iter()
                .any(|existing| existing.as_str() == Some(&mode))
            {
                modes.push(Value::String(mode));
            }
        }
        updates.insert(
            "UIBackgroundModes".to_owned(),
            plist::Value::Array(
                modes
                    .into_iter()
                    .map(|mode| {
                        mode.as_str()
                            .map(|mode| plist::Value::String(mode.to_owned()))
                            .context("UIBackgroundModes must be an array of strings")
                    })
                    .collect::<Result<_>>()?,
            ),
        );
    }
    let brand = crate::project::branding::ios(app, sdk, &resources)?;
    crate::project::branding::record_product_files(&resources)?;
    let info_plist = crate::project::branding::write_info(
        &source,
        &path.join("Info.plist"),
        app,
        brand,
        updates,
    )?;
    verify_runner_privacy(
        info_plist.as_deref().unwrap_or(&source),
        &native.inputs().usage_description_keys,
    )?;
    let plugin_manifest = manifest_snapshot(Some(&native))?;
    let project = crate::project::sync::darwin_build_project(app, "ios", &path)?;
    Ok(PreparedApplication {
        path,
        project,
        framework,
        configuration,
        platform,
        architecture,
        verbose: options.verbose,
        info_plist,
        plugin_manifest,
        _lock: lock,
        _native: native,
    })
}

pub(crate) fn lock_directory(path: &Path) -> Result<fs::File> {
    fs::create_dir_all(path)?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path.join(".build.lock"))?;
    lock.lock().context("Lock iOS build artifacts")?;
    Ok(lock)
}

fn verify_application(application: &Path, release: bool) -> Result<()> {
    let script = if release { "app.bin" } else { "app.js" };
    if [
        "Info.plist",
        "Impasto",
        "PrivacyInfo.xcprivacy",
        "app.modules",
        script,
    ]
    .iter()
    .any(|name| !application.join(name).is_file())
    {
        bail!("Incomplete iOS app at {}", application.display());
    }
    if release && application.join("app.js").exists() {
        bail!("The iOS release app contains a debug script");
    }
    Ok(())
}

fn verify_signature(application: &Path) -> Result<()> {
    let mut command = Command::new("codesign");
    command.args(["--verify", "--strict"]).arg(application);
    toolchain::run(command, "Verify the iOS app signature")
}

pub(crate) fn build_rust(
    framework: &Path,
    target_dir: &Path,
    target: &str,
    options: &BuildOptions,
    package: &str,
    minimum: &str,
    native_exports: &str,
) -> Result<String> {
    build_rust_with_exports(
        framework,
        target_dir,
        target,
        options,
        package,
        minimum,
        native_exports,
        None,
    )
}

#[allow(
    clippy::too_many_arguments,
    reason = "explicit inputs keep Darwin Rust host invocation auditable"
)]
pub(crate) fn build_rust_with_exports(
    framework: &Path,
    target_dir: &Path,
    target: &str,
    options: &BuildOptions,
    package: &str,
    minimum: &str,
    native_exports: &str,
    exports_json_path: Option<&Path>,
) -> Result<String> {
    // rustc bundles the native static archives into libembedder_ios.a. The
    // Swift application's link step still needs the system frameworks/libraries.
    // Read plain diagnostics even when the caller forces Cargo colors in CI.
    let mut command = Command::new("cargo");
    command
        .current_dir(framework)
        .args(["rustc", "--color", "never", "--locked", "-p", package])
        .arg("--target-dir")
        .arg(target_dir)
        .env_remove("SDKROOT")
        .env("IMPASTO_NATIVE_EXPORTS", native_exports)
        .env(
            if target.ends_with("apple-darwin") {
                "MACOSX_DEPLOYMENT_TARGET"
            } else {
                "IPHONEOS_DEPLOYMENT_TARGET"
            },
            minimum,
        );
    if let Some(exports_path) = exports_json_path {
        command.env("IMPASTO_EXPORTS_JSON_PATH", exports_path);
    }
    if !target.ends_with("apple-darwin") {
        command.args(["--target", target]);
    }
    if !options.debug {
        // Xcode 27's strip can leave host proc-macro dylibs unloadable by dyld.
        command.args([
            "--release",
            "--config",
            "profile.release.build-override.strip = \"none\"",
        ]);
    }
    command.args(["--", "--print", "native-static-libs"]);
    let host_label = if target.ends_with("apple-darwin") {
        "macOS"
    } else {
        "iOS"
    };
    let output = toolchain::run_capture(
        command,
        &format!("Build the {host_label} Rust host"),
        options.verbose,
    )?;
    let diagnostics = String::from_utf8_lossy(&output.stderr);
    if !output.status.success() {
        if options.verbose {
            bail!(
                "Building the {host_label} Rust host failed ({})",
                output.status
            );
        }
        bail!(
            "Building the {host_label} Rust host failed ({})\n{diagnostics}",
            output.status
        );
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let flags = diagnostics
        .lines()
        .chain(stdout.lines())
        .find_map(|line| {
            line.split_once("native-static-libs:")
                .map(|(_, flags)| flags.trim())
        })
        .context("Cargo did not report the system linker flags required by the static iOS host")?;
    if !flags.bytes().all(|byte| {
        byte.is_ascii_alphanumeric() || matches!(byte, b' ' | b'-' | b'_' | b'+' | b'.')
    }) {
        bail!("Cargo returned invalid iOS static linker flags");
    }
    // This is diagnostic output from our Cargo invocation. Xcode accepts the
    // space-separated -l flags and -framework NAME pairs reported by rustc, while
    // Xcode's own clang driver already supplies libclang_rt.<platform>.a without -L.
    Ok(filter_darwin_static_libs(flags))
}

fn filter_darwin_static_libs(flags: &str) -> String {
    let mut kept = Vec::new();
    let mut tokens = flags.split_whitespace();
    while let Some(token) = tokens.next() {
        if token.starts_with("-lclang_rt.") {
            continue;
        }
        if token == "-l" {
            if let Some(next) = tokens.next()
                && !next.starts_with("clang_rt.")
            {
                kept.push(token);
                kept.push(next);
            }
            continue;
        }
        kept.push(token);
    }
    kept.join(" ")
}

pub(crate) fn run(
    app: App,
    options: &BuildOptions,
    requested: Option<&str>,
    watch: bool,
    attach: bool,
) -> Result<()> {
    require_platform(&app)?;
    let device = choose_device(requested)?;
    device.ready()?;
    if watch {
        return crate::workflow::dev::run(&device, app, options, attach);
    }
    let path = build(&app, options, device.platform())?;
    device.install_and_launch(&path, &app, options, None, attach)
}

pub(super) fn require_output(output: Output, action: &str) -> Result<String> {
    if !output.status.success() {
        bail!(
            "{action} failed ({})\n{}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
    }
    String::from_utf8(output.stdout).with_context(|| format!("{action} returned invalid UTF-8"))
}

#[cfg(test)]
mod tests {
    use super::filter_darwin_static_libs;

    #[test]
    fn filter_darwin_static_libs_strips_clang_rt_entries() {
        let input =
            "-framework Metal -lc++ -lclang_rt.osx -l clang_rt.iossim -lobjc -lclang_rt.ios";
        assert_eq!(
            filter_darwin_static_libs(input),
            "-framework Metal -lc++ -lobjc"
        );
    }
}
