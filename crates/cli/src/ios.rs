use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde_json::{Value, json};

#[path = "ios_delivery.rs"]
mod delivery;
#[path = "ios_watch.rs"]
mod watch;
pub(crate) use delivery::{archive, export_ipa, xcframework};

use crate::{
    app::App,
    build::{BuildOptions, PlatformArtifact, bundle_for_host, escape_xml, manifest_snapshot},
    plugins::{self, NativeBuild},
    toolchain,
};

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct IosConfig {
    pub(crate) bundle_id: Option<String>,
    pub(crate) build_number: Option<u32>,
    pub(crate) development_team: Option<String>,
    provisioning_profile: Option<String>,
    signing_certificate: Option<String>,
    #[serde(default)]
    url_schemes: Vec<String>,
    #[serde(default)]
    associated_domains: Vec<String>,
    #[serde(default)]
    pub(crate) usage_descriptions: BTreeMap<String, String>,
    #[serde(default)]
    pub(crate) entitlements: BTreeMap<String, bool>,
    #[serde(default)]
    device_families: Vec<u8>,
    pub(crate) privacy_manifest: Option<PathBuf>,
    pub(crate) launch_storyboard: Option<PathBuf>,
    #[serde(default)]
    share_window_state: bool,
    #[serde(default)]
    present_on_external_display: bool,
}

impl IosConfig {
    pub(crate) fn device_families(&self) -> impl Iterator<Item = &'static str> + '_ {
        let families: &[u8] = if self.device_families.is_empty() {
            &[1, 2]
        } else {
            &self.device_families
        };
        families
            .iter()
            .map(|family| if *family == 1 { "iphone" } else { "ipad" })
    }

    pub(crate) fn validate(&self) -> Result<()> {
        crate::app::validate_entitlements("ios", &self.entitlements)?;
        validate_bundle_id(self.bundle_id.as_deref()).context("Validate ios.bundle_id")?;
        if self.build_number == Some(0) {
            bail!("ios.build_number must be greater than zero");
        }
        if let Some(team) = &self.development_team
            && (team.len() != 10
                || !team
                    .bytes()
                    .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit()))
        {
            bail!("ios.development_team must contain 10 uppercase letters or digits");
        }
        if self.signing_certificate.is_some() && self.provisioning_profile.is_none() {
            bail!("ios.signing_certificate requires ios.provisioning_profile");
        }
        for (key, value) in [
            ("provisioning_profile", &self.provisioning_profile),
            ("signing_certificate", &self.signing_certificate),
        ] {
            if let Some(value) = value
                && (value.trim().is_empty()
                    || value.contains("//")
                    || value
                        .chars()
                        .any(|ch| ch.is_control() || matches!(ch, '$' | '"' | '\\')))
            {
                bail!("ios.{key} contains an invalid Xcode setting");
            }
        }
        for scheme in &self.url_schemes {
            if !scheme.starts_with(|c: char| c.is_ascii_alphabetic())
                || !scheme
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.'))
            {
                bail!("ios.url_schemes requires valid URL schemes");
            }
        }
        for domain in &self.associated_domains {
            if !associated_domain(domain) {
                bail!("ios.associated_domains contains an invalid entry: {domain}");
            }
        }
        for (key, text) in &self.usage_descriptions {
            if !key.starts_with("NS")
                || !key.ends_with("UsageDescription")
                || !key.bytes().all(|byte| byte.is_ascii_alphanumeric())
                || text.trim().is_empty()
                || text
                    .chars()
                    .any(|ch| ch.is_control() && !matches!(ch, '\t' | '\n' | '\r'))
            {
                bail!(
                    "ios.usage_descriptions entry {key} requires a valid UsageDescription key and a nonempty description"
                );
            }
        }
        if self
            .device_families
            .iter()
            .any(|family| !matches!(family, 1 | 2))
            || self.device_families.len() > 2
            || self
                .device_families
                .windows(2)
                .any(|pair| pair[0] == pair[1])
        {
            bail!("ios.device_families accepts 1 for iPhone and 2 for iPad, each at most once");
        }
        for (path, suffix, field) in [
            (&self.privacy_manifest, "xcprivacy", "privacy_manifest"),
            (&self.launch_storyboard, "storyboard", "launch_storyboard"),
        ] {
            if let Some(path) = path
                && path.extension() != Some(suffix.as_ref())
            {
                bail!("ios.{field} requires a .{suffix} file");
            }
        }
        Ok(())
    }
}

pub(crate) fn validate_bundle_id(id: Option<&str>) -> Result<()> {
    if let Some(id) = id
        && (!id.contains('.')
            || !id.split('.').all(|part| {
                !part.is_empty()
                    && part
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            }))
    {
        bail!("bundle_id must be dot-separated and use only ASCII letters, digits, and hyphens");
    }
    Ok(())
}

fn associated_domain(domain: &str) -> bool {
    let Some((service, host)) = domain.split_once(':') else {
        return false;
    };
    let host = match host.split_once("?mode=") {
        Some((host, "developer" | "managed" | "developer+managed")) => host,
        Some(_) => return false,
        None => host,
    };
    let host = host.strip_prefix("*.").unwrap_or(host);
    matches!(
        service,
        "applinks" | "webcredentials" | "activitycontinuation" | "appclips"
    ) && host.contains('.')
        && host.split('.').all(|part| {
            !part.is_empty()
                && !part.starts_with('-')
                && !part.ends_with('-')
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum IosPlatform {
    Device,
    Simulator,
}

impl IosPlatform {
    fn sdk(self) -> &'static str {
        match self {
            Self::Device => "iphoneos",
            Self::Simulator => "iphonesimulator",
        }
    }

    fn target(self) -> Result<(&'static str, &'static str)> {
        match (self, std::env::consts::ARCH) {
            (Self::Device, _) => Ok(("aarch64-apple-ios", "arm64")),
            (Self::Simulator, "aarch64") => Ok(("aarch64-apple-ios-sim", "arm64")),
            (Self::Simulator, "x86_64") => Ok(("x86_64-apple-ios", "x86_64")),
            (Self::Simulator, arch) => {
                bail!("iOS simulator builds do not support host architecture {arch}")
            }
        }
    }
}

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
    crate::branding::clean_product(&application)?;
    let mut command = prepared.xcodebuild();
    command.arg("build");
    toolchain::run(command, "Build iOS application")?;
    verify_application(&application, !options.debug)?;
    crate::branding::verify_bundle_id(app, &application.join("Info.plist"), &bundle_id(app))?;
    if platform == IosPlatform::Device {
        verify_signature(&application)?;
    }
    Ok(PlatformArtifact {
        path: application,
        plugin_manifest: prepared.plugin_manifest,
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
    crate::create::scaffold(app)?;
    let (target, architecture) = platform.target()?;
    let profile = if options.debug { "debug" } else { "release" };
    let configuration = if options.debug { "Debug" } else { "Release" };
    let base = app.build_dir().join("ios");
    let path = base.join(platform.sdk()).join(profile);
    let lock = lock_directory(&path)?;
    let mut native = plugins::prepare(app, "ios", options.verbose)?;
    let minimum = "15.0";
    let bundle = bundle_for_host(app, options, "ios", &path.join("bundle"), &mut native)?;
    let rust_target_dir = toolchain::target_dir(&app.root.join("build/ios/target"))?;
    let archive_lock = lock_directory(&rust_target_dir.join(".impasto-ios"))?;
    let flags = build_rust(
        &native.workspace,
        &rust_target_dir,
        target,
        options,
        &native.package,
        minimum,
        native.native_exports(),
    )?;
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
    crate::build::stage_assets(app, &framework, &resources, &bundle, "ios", options.trace)?;
    let glue = app.generated_dir().join("darwin/ios");
    let sdk = platform.sdk();
    let settings = crate::build::darwin_settings(&library, &resources, &flags)?;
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
    let brand = crate::branding::ios(app, sdk, &resources)?;
    crate::branding::record_product_files(&resources)?;
    let info_plist =
        crate::branding::write_info(&source, &path.join("Info.plist"), app, brand, updates)?;
    verify_runner_privacy(
        info_plist.as_deref().unwrap_or(&source),
        &native.inputs().usage_description_keys,
    )?;
    let plugin_manifest = manifest_snapshot(Some(&native))?;
    let project = crate::sync::darwin_build_project(app, "ios", &path)?;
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
    let output = command.output().context("Start the iOS host Cargo build")?;
    let diagnostics = String::from_utf8_lossy(&output.stderr);
    if !output.status.success() {
        bail!(
            "Building the iOS Rust host failed ({})\n{diagnostics}",
            output.status
        );
    }
    if options.verbose {
        eprint!("{diagnostics}");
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

pub(crate) fn bundle_id(app: &App) -> String {
    app.ios
        .bundle_id
        .clone()
        .unwrap_or_else(|| format!("dev.impasto.{}", app.name.replace('_', "-")))
}

fn swift_sources(directory: &Path) -> Result<Vec<PathBuf>> {
    let mut files = fs::read_dir(directory)?
        .map(|result| result.map(|entry| entry.path()))
        .collect::<std::io::Result<Vec<_>>>()?;
    files.retain(|path| path.extension().and_then(|part| part.to_str()) == Some("swift"));
    files.sort();
    Ok(files)
}

pub(crate) fn verify_runner_privacy(
    plist: &Path,
    keys: &std::collections::BTreeSet<String>,
) -> Result<()> {
    if !keys.is_empty() {
        let document = plist_json(plist)?;
        for key in keys {
            if !document[key]
                .as_str()
                .is_some_and(|value| !value.trim().is_empty())
            {
                bail!(
                    "{} is missing usage description {key}, which a plugin requires",
                    plist.display()
                );
            }
        }
    }
    Ok(())
}

pub(crate) fn verify_runner_entitlements(
    plist: &Path,
    keys: &std::collections::BTreeSet<String>,
) -> Result<()> {
    if !keys.is_empty() {
        let document = plist_json(plist)?;
        for key in keys {
            if document[key].as_bool() != Some(true) {
                bail!(
                    "{} is missing entitlement {key}, which a plugin requires",
                    plist.display()
                );
            }
        }
    }
    Ok(())
}

fn plist_json(path: &Path) -> Result<Value> {
    let output = Command::new("plutil")
        .args(["-convert", "json", "-o", "-", "--"])
        .arg(path)
        .output()?;
    let data = require_output(output, &format!("Read {}", path.display()))?;
    serde_json::from_str(&data).with_context(|| format!("Parse {}", path.display()))
}

pub(crate) fn write_privacy_manifest(
    template: &Path,
    custom: Option<&Path>,
    output: &Path,
) -> Result<()> {
    let Some(custom) = custom else {
        fs::copy(template, output)?;
        return Ok(());
    };
    let base = plist_json(template)?;
    let mut manifest = plist_json(custom)?;
    let manifest = manifest
        .as_object_mut()
        .context("The iOS privacy manifest must be a plist dictionary")?;
    for key in ["NSPrivacyTracking", "NSPrivacyCollectedDataTypes"] {
        manifest.entry(key).or_insert_with(|| base[key].clone());
    }
    let entries = manifest
        .entry("NSPrivacyAccessedAPITypes")
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .context("NSPrivacyAccessedAPITypes must be an array")?;
    let category_key = "NSPrivacyAccessedAPIType";
    let reason_key = "NSPrivacyAccessedAPITypeReasons";
    for required in base["NSPrivacyAccessedAPITypes"]
        .as_array()
        .context("The builtin iOS privacy manifest is incomplete")?
    {
        if let Some(entry) = entries
            .iter_mut()
            .find(|entry| entry[category_key] == required[category_key])
        {
            let reasons = entry
                .get_mut(reason_key)
                .and_then(Value::as_array_mut)
                .context(
                    "The iOS privacy manifest is missing the NSPrivacyAccessedAPITypeReasons array",
                )?;
            for reason in required[reason_key]
                .as_array()
                .context("The builtin iOS privacy manifest is incomplete")?
            {
                if !reasons.contains(reason) {
                    reasons.push(reason.clone());
                }
            }
        } else {
            entries.push(required.clone());
        }
    }
    let path = output.with_extension("json");
    fs::write(&path, serde_json::to_vec(manifest)?)?;
    let mut convert = Command::new("plutil");
    convert
        .args(["-convert", "xml1", "-o"])
        .arg(output)
        .arg("--")
        .arg(&path);
    let result = toolchain::run(convert, "Generate the iOS privacy manifest");
    let cleanup = fs::remove_file(path);
    result?;
    cleanup?;
    Ok(())
}

fn write_entitlements(project: &Path, config: &IosConfig) -> Result<String> {
    if config.associated_domains.is_empty() && config.entitlements.is_empty() {
        return Ok(String::new());
    }
    let domains = config
        .associated_domains
        .iter()
        .map(|domain| format!("<string>{}</string>", escape_xml(domain)))
        .collect::<String>();
    let mut entries = String::new();
    if !domains.is_empty() {
        entries.push_str(&format!(
            "<key>com.apple.developer.associated-domains</key><array>{domains}</array>"
        ));
    }
    for (key, enabled) in &config.entitlements {
        entries.push_str(&format!("<key>{key}</key><{enabled}/>"));
    }
    fs::write(project.join("Impasto.entitlements"), plist_xml(&entries))?;
    Ok(format!(
        "CODE_SIGN_ENTITLEMENTS = \"{}\"\n",
        project.join("Impasto.entitlements").display()
    ))
}

pub(crate) fn plist_xml(entries: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\"><dict>{entries}</dict></plist>\n"
    )
}

fn configured_url_types(source: &Path, schemes: &[String]) -> Result<Option<Vec<plist::Value>>> {
    use plist::Value as P;
    if schemes.is_empty() {
        return Ok(None);
    }
    let document: plist::Dictionary = plist::from_file(source)?;
    let mut types = match document.get("CFBundleURLTypes") {
        Some(P::Array(existing)) => existing.clone(),
        Some(_) => bail!("CFBundleURLTypes must be an array of dictionaries"),
        None => Vec::new(),
    };
    let mut existing = std::collections::BTreeSet::new();
    for entry in &types {
        let entry = entry
            .as_dictionary()
            .context("CFBundleURLTypes must be an array of dictionaries")?;
        if let Some(schemes) = entry.get("CFBundleURLSchemes") {
            let schemes = schemes
                .as_array()
                .context("CFBundleURLSchemes must be an array of strings")?;
            for scheme in schemes {
                existing.insert(
                    scheme
                        .as_string()
                        .context("CFBundleURLSchemes must be an array of strings")?
                        .to_ascii_lowercase(),
                );
            }
        }
    }
    let missing = schemes
        .iter()
        .filter(|scheme| existing.insert(scheme.to_ascii_lowercase()))
        .map(|scheme| P::String(scheme.clone()))
        .collect::<Vec<_>>();
    if missing.is_empty() {
        return Ok(None);
    }
    let mut entry = plist::Dictionary::new();
    entry.insert("CFBundleURLSchemes".to_owned(), P::Array(missing));
    types.push(P::Dictionary(entry));
    Ok(Some(types))
}

pub(crate) fn app_plist(app: &App, host: &Path) -> Result<String> {
    let mut plist = fs::read_to_string(host.join("template/Info.plist"))?;
    plist = plist.replace("@DISPLAY_NAME@", &escape_xml(&app.name));
    plist = plist.replace("<!-- @URL_TYPES@ -->", "");
    plist = plist.replace("<!-- @USAGE_DESCRIPTIONS@ -->", "");
    if app.ios.share_window_state {
        plist = plist.replace(
            "<!-- @SHARED_WINDOW_STATE@ -->",
            "<key>ImpastoSharedWindowState</key><true/>",
        );
    }
    if app.ios.present_on_external_display {
        plist = plist.replace(
            "<!-- @EXTERNAL_DISPLAY@ -->",
            "<key>ImpastoPresentOnExternalDisplay</key><true/>",
        );
    }
    Ok(plist)
}

#[derive(Deserialize)]
struct SimulatorList {
    devices: BTreeMap<String, Vec<Simulator>>,
}

#[derive(Deserialize)]
pub(crate) struct Simulator {
    pub(crate) udid: String,
    pub(crate) state: String,
    #[cfg(target_os = "macos")]
    pub(crate) name: String,
}

enum RunDevice {
    Physical(String),
    Simulator(Simulator),
}

pub(crate) fn simulators() -> Result<Vec<Simulator>> {
    let output = Command::new("xcrun")
        .args(["simctl", "list", "devices", "available", "--json"])
        .output()
        .context("Start simctl")?;
    let list: SimulatorList =
        serde_json::from_str(&require_output(output, "List available iOS simulators")?)?;
    Ok(list
        .devices
        .into_iter()
        .rev()
        .filter(|(runtime, _)| runtime.starts_with("com.apple.CoreSimulator.SimRuntime.iOS-"))
        .flat_map(|(_, devices)| devices)
        .collect())
}

#[cfg(target_os = "macos")]
#[derive(Debug)]
pub(crate) struct PhysicalDevice {
    pub(crate) identifier: String,
    pub(crate) udid: String,
    pub(crate) name: String,
}

#[cfg(target_os = "macos")]
pub(crate) fn physical_devices() -> Result<Vec<PhysicalDevice>> {
    let scratch = tempfile::tempdir()?;
    let path = scratch.path().join("devices.json");
    let output = Command::new("xcrun")
        .args([
            "devicectl",
            "list",
            "devices",
            "--timeout",
            "3",
            "--json-output",
        ])
        .arg(&path)
        .output()
        .context("Start devicectl")?;
    require_output(output, "List iOS devices")?;
    let data: Value = serde_json::from_slice(&fs::read(path)?)?;
    let devices = data["result"]["devices"]
        .as_array()
        .context("Missing devicectl device list")?;
    Ok(devices
        .iter()
        .filter_map(|device| {
            let platform = device
                .pointer("/hardwareProperties/platform")
                .and_then(Value::as_str);
            if platform.is_some_and(|platform| !matches!(platform, "iOS" | "iPadOS")) {
                return None;
            }
            let identifier = device["identifier"].as_str()?.to_owned();
            Some(PhysicalDevice {
                udid: device
                    .pointer("/hardwareProperties/udid")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                name: device
                    .pointer("/deviceProperties/name")
                    .and_then(Value::as_str)
                    .unwrap_or(&identifier)
                    .to_owned(),
                identifier,
            })
        })
        .collect())
}

fn choose_device(requested: Option<&str>) -> Result<RunDevice> {
    if let Some(id) = requested
        && (id.is_empty()
            || !id
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() || byte == b'-')
            || id.starts_with('-'))
    {
        bail!("Use -d ios:<UDID> to select an available iOS device");
    }
    let mut simulators = simulators()?.into_iter();
    if let Some(id) = requested {
        if let Some(device) = simulators.find(|device| device.udid.eq_ignore_ascii_case(id)) {
            return Ok(RunDevice::Simulator(device));
        }
        let probe = Command::new("xcrun")
            .args(["devicectl", "device", "info", "details", "--device", id])
            .output()
            .context("Start devicectl")?;
        require_output(probe, "Check iOS device availability")?;
        return Ok(RunDevice::Physical(id.to_owned()));
    }
    let devices: Vec<_> = simulators.collect();
    let mut booted = devices.iter().filter(|device| device.state == "Booted");
    let preferred = booted.next().map(|device| device.udid.as_str());
    if booted.next().is_some() {
        bail!("Multiple iOS simulators are running. Select one with -d ios:<UDID>");
    }
    let preferred = preferred.map(str::to_owned);
    let selected = devices
        .into_iter()
        .find(|device| preferred.as_ref().is_none_or(|id| *id == device.udid))
        .context("No iOS simulator found. Install an iOS runtime in Xcode or select a device with -d ios:<UDID>")?;
    Ok(RunDevice::Simulator(selected))
}

impl RunDevice {
    fn platform(&self) -> IosPlatform {
        match self {
            Self::Simulator(_) => IosPlatform::Simulator,
            Self::Physical(_) => IosPlatform::Device,
        }
    }

    fn ready(&self) -> Result<()> {
        if let Self::Simulator(device) = self {
            let mut command = Command::new("xcrun");
            command.args(["simctl", "bootstatus", &device.udid, "-b"]);
            toolchain::run(command, "Wait for the iOS simulator to boot")?;
        }
        Ok(())
    }

    fn install_and_launch(
        &self,
        application: &Path,
        app: &App,
        options: &BuildOptions,
        development: Option<&watch::Launch<'_>>,
        attach: bool,
    ) -> Result<()> {
        let package = bundle_id(app);
        let mut install = Command::new("xcrun");
        let mut launch = Command::new("xcrun");
        let mut device_config = None;
        if options.debug {
            let (prefix, config) = match self {
                Self::Simulator(_) => {
                    let root = crate::devtools::discovery_root();
                    crate::devtools::private_dir(&root)?;
                    launch.env("SIMCTL_CHILD_IMPASTO_DEVTOOLS_DISCOVERY_DIR", root);
                    launch.env(
                        "SIMCTL_CHILD_IMPASTO_DEVTOOLS_SOURCE_MAP",
                        application.join("app.js.map"),
                    );
                    ("SIMCTL_CHILD", crate::devtools::config()?)
                }
                Self::Physical(_) => ("DEVICECTL_CHILD", crate::devtools::device_config()?),
            };
            if std::env::var("IMPASTO_DEVTOOLS").as_deref() == Ok("0") {
                launch.env(format!("{prefix}_IMPASTO_DEVTOOLS"), "0");
            }
            launch.env(format!("{prefix}_IMPASTO_DEVTOOLS_APP_NAME"), &app.name);
            launch.env(format!("{prefix}_IMPASTO_DEVTOOLS_PROJECT"), &app.root);
            launch.env(
                format!("{prefix}_IMPASTO_DEVTOOLS_FRAMEWORK"),
                toolchain::framework()?,
            );
            if let Some((port, token)) = config {
                launch.env(format!("{prefix}_IMPASTO_DEVTOOLS_PORT"), port.to_string());
                launch.env(format!("{prefix}_IMPASTO_DEVTOOLS_TOKEN"), &token);
                device_config = Some((port, token));
            }
        }
        match self {
            Self::Simulator(device) => {
                install.args(["simctl", "install", &device.udid]);
                launch.args(["simctl", "launch", "--terminate-running-process"]);
                if let Some(session) = development {
                    launch.env("SIMCTL_CHILD_IMPASTO_DEV_SESSION", session.token);
                    if let Some(address) = session.address {
                        launch.env("SIMCTL_CHILD_IMPASTO_DEV_ADDR", address.to_string());
                    }
                    launch.env("SIMCTL_CHILD_IMPASTO_DEV_APP_ID", &package);
                    if session.verbose {
                        launch.env("SIMCTL_CHILD_IMPASTO_DEV_VERBOSE", "1");
                    }
                }
                launch.args([&device.udid, &package]);
            }
            Self::Physical(udid) => {
                install.args(["devicectl", "device", "install", "app", "--device", udid]);
                launch = configure_physical(launch, udid, &package, development, true);
            }
        }
        install.arg(application);
        toolchain::run(install, "Install the iOS application")?;
        let needs_output = attach && matches!(self, Self::Simulator(_));
        let output = if needs_output {
            Some(require_output(
                launch.output()?,
                "Launch the iOS application",
            )?)
        } else {
            toolchain::run(launch, "Launch the iOS application")?;
            None
        };
        let target = match self {
            Self::Physical(udid) => device_config
                .map(|config| {
                    crate::devtools::register_device(
                        devtools_protocol::DeviceKind::Ios,
                        udid,
                        &package,
                        config,
                        &app.root,
                        application,
                    )
                })
                .transpose()?,
            Self::Simulator(_) => output.as_deref().and_then(|text| {
                text.lines()
                    .find_map(|line| {
                        let (name, pid) = line.split_once(':')?;
                        (name.trim() == package)
                            .then_some(pid.trim())
                            .filter(|pid| pid.parse::<u32>().is_ok())
                    })
                    .map(str::to_owned)
            }),
        };
        if attach {
            crate::devtools::launch_native(Some(
                target
                    .as_deref()
                    .context("iOS DevTools session unavailable")?,
            ))?;
        }
        Ok(())
    }
}

#[cfg(target_os = "macos")]
fn launch_physical(udid: &str, package: &str, development: &watch::Launch<'_>) -> Command {
    configure_physical(
        Command::new("xcrun"),
        udid,
        package,
        Some(development),
        false,
    )
}

fn configure_physical(
    mut launch: Command,
    udid: &str,
    package: &str,
    development: Option<&watch::Launch<'_>>,
    terminate: bool,
) -> Command {
    launch.args(["devicectl", "device", "process", "launch", "--device", udid]);
    if terminate {
        launch.arg("--terminate-existing");
    }
    if let Some(session) = development {
        launch.env("DEVICECTL_CHILD_IMPASTO_DEV_SESSION", session.token);
        launch.env("DEVICECTL_CHILD_IMPASTO_DEV_APP_ID", package);
        if let Some(port) = session.port {
            launch.env("DEVICECTL_CHILD_IMPASTO_DEV_PORT", port.to_string());
        }
        if session.verbose {
            launch.env("DEVICECTL_CHILD_IMPASTO_DEV_VERBOSE", "1");
        }
        if session.files {
            launch.env("DEVICECTL_CHILD_IMPASTO_DEV_FILES", "1");
        }
    }
    launch.arg(package);
    launch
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
        return crate::dev::run(&device, app, options, attach);
    }
    let path = build(&app, options, device.platform())?;
    device.install_and_launch(&path, &app, options, None, attach)
}

fn require_output(output: Output, action: &str) -> Result<String> {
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
