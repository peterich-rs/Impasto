//! iOS archive, IPA export, and XCFramework packaging on the shared Darwin backend.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use serde_json::json;

use super::{
    IosPlatform, lock_directory, plist_json, plist_xml, prepare_application, require_output,
    require_platform, swift_sources, verify_application, verify_signature,
};
use crate::platforms::darwin::DarwinPlatform;
use crate::platforms::darwin::cargo::{
    compile_single_triple_locked, dedupe_linker_flags, write_linker_response_file,
};
use crate::platforms::darwin::swiftpm::{
    PluginsPackageOptions, SwiftHostMode, generate_plugins_package,
};
use crate::platforms::darwin::xcode::{
    build_darwin_receipt, plan_darwin_projects, publish_darwin_plan, run_xcodebuild,
};
use crate::project::app::App;
use crate::project::locks::CargoArtifactGuard;
use crate::project::toolchain;
use crate::workflow::build::{BuildOptions, copy_tree};
use crate::workflow::plan::{BuildMode, open_plan};
use crate::workflow::request::{ArtifactReceipt, ArtifactSpec, IosArtifactKind};

pub(crate) fn archive(app: &App, options: &BuildOptions) -> Result<PathBuf> {
    archive_with_receipt(app, options).map(|(path, _receipt)| path)
}

pub(crate) fn archive_with_receipt(
    app: &App,
    options: &BuildOptions,
) -> Result<(PathBuf, ArtifactReceipt)> {
    let prepared = prepare_application(app, options, IosPlatform::Device)?;
    let output = unique_directory(&prepared.build_out.join("archives"))?;
    let archive = output.join("Impasto.xcarchive");
    run_xcodebuild(
        &prepared.xcodebuild_options("archive", Some(archive.clone())),
        "Archiving iOS application with Xcode",
    )?;
    let application = archive.join("Products/Applications/Impasto.app");
    let expected_bundle_id = super::bundle_id(app);
    crate::project::branding::verify_bundle_id(
        app,
        &application.join("Info.plist"),
        &expected_bundle_id,
    )?;
    verify_application(&application, true)?;
    verify_signature(&application)?;

    let binary = application.join("Impasto");
    let dsym = archive.join("dSYMs/Impasto.app.dSYM");
    let uuids = mach_uuids(&binary)?;
    if mach_uuids(&dsym)? != uuids {
        bail!("The iOS archive and dSYM have different Mach-O UUIDs");
    }
    let map = prepared.build_out.join("resources/app.js.map");
    let copied_map = output.join("app.js.map");
    if map.is_file() {
        fs::copy(&map, &copied_map)
            .with_context(|| format!("Copy iOS JavaScript source map {}", map.display()))?;
    }
    let plist = plist_json(&application.join("Info.plist"))?;
    let packaged_script = application.join("app.bin");
    let installed_contract = application.join("plugins-manifest.json");
    let receipt = build_darwin_receipt(
        &prepared.plan.plan_id,
        DarwinPlatform::Ios,
        ArtifactSpec::Ios(IosArtifactKind::Archive),
        options.script_mode,
        &expected_bundle_id,
        app.flavor.as_deref(),
        prepared.target.archs.clone(),
        true,
        packaged_script.clone(),
        installed_contract.clone(),
        Some(dsym),
        &[
            (packaged_script, "script"),
            (installed_contract, "installed-contract"),
            (copied_map, "source-map"),
        ],
    )?;
    fs::write(
        output.join("build.json"),
        serde_json::to_vec_pretty(&json!({
            "planId": receipt.plan_id,
            "archive": "Impasto.xcarchive",
            "bundleId": plist["CFBundleIdentifier"],
            "version": plist["CFBundleShortVersionString"],
            "buildNumber": plist["CFBundleVersion"],
            "machUuids": uuids,
            "symbols": "Impasto.xcarchive/dSYMs/Impasto.app.dSYM",
            "sourceMap": "app.js.map",
            "receipt": receipt,
        }))?,
    )?;
    Ok((archive, receipt))
}

pub(crate) fn export_ipa(
    app: &App,
    options: &BuildOptions,
    export_options: &Path,
) -> Result<PathBuf> {
    let export_options = export_options
        .canonicalize()
        .context("Read the iOS export options")?;
    let settings = plist_json(&export_options)?;
    if !settings.is_object()
        || settings
            .get("destination")
            .is_some_and(|value| value.as_str() != Some("export"))
    {
        bail!(
            "IPA export options must be a plist dictionary for a local export. You can set destination to export"
        );
    }
    let archive = archive(app, options)?;
    let destination = archive
        .parent()
        .context("The iOS archive has no parent directory")?
        .join("export");
    let mut command = Command::new("xcodebuild");
    command
        .arg("-exportArchive")
        .arg("-archivePath")
        .arg(&archive)
        .arg("-exportOptionsPlist")
        .arg(export_options)
        .arg("-exportPath")
        .arg(&destination);
    if !options.verbose {
        command.arg("-quiet");
    }
    let step = toolchain::Step::start("Exporting iOS IPA with Xcode");
    toolchain::run_verbose(command, "Export iOS IPA", options.verbose)?;
    step.finish();
    let mut ipas = fs::read_dir(&destination)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<std::io::Result<Vec<_>>>()?;
    ipas.retain(|path| path.is_file() && path.extension().is_some_and(|ext| ext == "ipa"));
    if ipas.len() != 1 {
        bail!(
            "Expected one IPA in {}, found {}",
            destination.display(),
            ipas.len()
        );
    }
    let ipa = ipas.pop().context("No IPA was generated")?;
    let contents = require_output(
        Command::new("unzip").arg("-Z1").arg(&ipa).output()?,
        "Read the IPA contents",
    )?;
    for file in [
        "Impasto",
        "Info.plist",
        "app.bin",
        "PrivacyInfo.xcprivacy",
        "_CodeSignature/CodeResources",
    ] {
        if !contents
            .lines()
            .any(|line| line == format!("Payload/Impasto.app/{file}"))
        {
            bail!("The IPA is missing signed app content {file}");
        }
    }
    Ok(ipa)
}

fn mach_uuids(path: &Path) -> Result<Vec<String>> {
    let command = Command::new("xcrun")
        .args(["dwarfdump", "--uuid"])
        .arg(path)
        .output()
        .context("Start dwarfdump")?;
    let output = require_output(command, "Read Mach-O UUID")?;
    let mut uuids = output
        .lines()
        .filter_map(|line| line.strip_prefix("UUID: "))
        .filter_map(|row| row.split_ascii_whitespace().next())
        .map(str::to_ascii_uppercase)
        .collect::<Vec<_>>();
    if uuids.is_empty() {
        bail!("{} is missing its Mach-O UUID", path.display());
    }
    uuids.sort();
    Ok(uuids)
}

pub(super) fn session_id() -> Result<String> {
    let output = require_output(
        Command::new("uuidgen").output()?,
        "Generate the iOS build ID",
    )?;
    let id = output.trim();
    if id.len() != 36
        || !id
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'A'..=b'F' | b'a'..=b'f' | b'-'))
    {
        bail!("uuidgen returned an invalid iOS session ID");
    }
    Ok(id.to_ascii_lowercase())
}

fn unique_directory(base: &Path) -> Result<PathBuf> {
    fs::create_dir_all(base)?;
    let path = base.join(session_id()?);
    fs::create_dir(&path)?;
    Ok(path)
}

#[derive(Clone, Copy)]
struct Slice {
    rust: &'static str,
    swift: &'static str,
    swift_module: &'static str,
    simulator: bool,
}

const DEVICE: Slice = Slice {
    rust: "aarch64-apple-ios",
    swift: "arm64-apple-ios15.0",
    swift_module: "arm64-apple-ios",
    simulator: false,
};
const SIM_ARM: Slice = Slice {
    rust: "aarch64-apple-ios-sim",
    swift: "arm64-apple-ios15.0-simulator",
    swift_module: "arm64-apple-ios-simulator",
    simulator: true,
};
const SIM_INTEL: Slice = Slice {
    rust: "x86_64-apple-ios",
    swift: "x86_64-apple-ios15.0-simulator",
    swift_module: "x86_64-apple-ios-simulator",
    simulator: true,
};

const FRAMEWORK: &str = "ImpastoHost";

struct FrameworkSources {
    swift: Vec<PathBuf>,
    header: PathBuf,
    privacy: PathBuf,
    notices: String,
}

impl FrameworkSources {
    fn stage(framework: &Path, directory: &Path) -> Result<Self> {
        let host = framework.join("crates/embedder/ios");
        let swift = directory.join("swift");
        copy_tree(
            &host.join("host"),
            &swift,
            &["App.swift", "LaunchScreen.storyboard"],
        )?;
        fs::write(
            swift.join("ImpastoRustPlugins.swift"),
            r#"
@_silgen_name("impasto_install_app_plugins")
private func installAppPlugins() -> Bool

public enum ImpastoRustPlugins {
    public static func install() -> Bool { installAppPlugins() }
}
"#,
        )?;
        let header = directory.join("impasto_ios.h");
        fs::copy(host.join("include/impasto_ios.h"), &header)?;
        let privacy = directory.join("PrivacyInfo.xcprivacy");
        fs::copy(host.join("template/PrivacyInfo.xcprivacy"), &privacy)?;
        let font = fs::read_to_string(framework.join("crates/raster/assets/fonts/NOTICE"))?;
        let license = fs::read_to_string(framework.join("LICENSE"))?;
        Ok(Self {
            swift: swift_sources(&swift)?,
            header,
            privacy,
            notices: format!(
                "{}\n{font}\n{license}",
                fs::read_to_string(framework.join("NOTICE"))?
            ),
        })
    }
}

pub(crate) fn xcframework(app: &App, options: &BuildOptions) -> Result<PathBuf> {
    require_platform(app)?;
    let (plan_ref, plan, framework) =
        publish_darwin_plan(app, DarwinPlatform::Ios, BuildMode::Release, options)?;
    let lease = open_plan(&plan_ref.view_path)?;
    let rust_target_dir = toolchain::target_dir(&app.root.join("build/ios/target"))?;
    let output = app.build_dir().join("ios/sdk");
    let _lock = lock_directory(&output)?;
    let staging = unique_directory(&output)?;

    let assemble_out = staging.join("assemble");
    let device_target =
        crate::platforms::darwin::DarwinTarget::from_ios_platform(IosPlatform::Device)?;
    let _assembled = crate::workflow::assemble::assemble(
        &crate::workflow::request::NativeInvocation {
            plan: plan_ref.to_contract(),
            script_mode: options.script_mode,
            target: crate::workflow::request::NativeTarget::Ios(
                crate::workflow::request::IosInvocation {
                    configuration: "Release".to_owned(),
                    sdk_name: "iphoneos".to_owned(),
                    archs: device_target.archs,
                    min_ios: device_target.min_os,
                },
            ),
            output: crate::workflow::request::OutputLayout {
                assets_dir: staging.join("AppResources"),
                jni_libs_dir: None,
                link_dir: Some(assemble_out.join("link")),
                contract_path: assemble_out.join("framework-outputs.json"),
                depfile_path: None,
                symbols_dir: Some(assemble_out.join("symbols")),
            },
            trace: options.trace,
            verbose: options.verbose,
        },
        &options.defines,
        true,
    )?;

    let exports_json_path = lease.plan_dir().join("config-exports.json");
    let native_exports_env = crate::plugins::select::format_native_exports_env(
        &plan.selection.selectable_export_filters,
    );
    let workspace = lease.plan_dir().join("cargo");
    let temporary = tempfile::tempdir_in(&staging)?;
    let sources = FrameworkSources::stage(&framework, &temporary.path().join("sources"))?;

    let _artifact_guard = CargoArtifactGuard::acquire(&rust_target_dir)?;
    let (device, mut raw_flags) = build_framework(
        &workspace,
        &exports_json_path,
        &native_exports_env,
        &sources,
        &rust_target_dir,
        &temporary.path().join("device"),
        &[DEVICE],
        options,
    )?;
    let (simulator, simulator_flags) = build_framework(
        &workspace,
        &exports_json_path,
        &native_exports_env,
        &sources,
        &rust_target_dir,
        &temporary.path().join("simulator"),
        &[SIM_ARM, SIM_INTEL],
        options,
    )?;
    raw_flags.extend(simulator_flags);
    drop(_artifact_guard);

    let linker_flags = dedupe_linker_flags(&raw_flags);
    write_linker_response_file(&staging.join("linker.rsp"), &linker_flags)?;

    let result = staging.join("ImpastoHost.xcframework");
    let mut command = Command::new("xcodebuild");
    command
        .arg("-create-xcframework")
        .arg("-framework")
        .arg(&device)
        .arg("-framework")
        .arg(&simulator)
        .arg("-output")
        .arg(&result);
    let step = toolchain::Step::start("Assembling ImpastoHost.xcframework");
    toolchain::run_verbose(command, "Assemble ImpastoHost.xcframework", options.verbose)?;
    step.finish();
    verify_xcframework(&result)?;

    let projects = plan_darwin_projects(&plan, lease.plan_dir());
    let summary = generate_plugins_package(
        DarwinPlatform::Ios,
        &projects,
        &staging,
        &PluginsPackageOptions {
            host_mode: SwiftHostMode::BinaryXcframework {
                xcframework_path: result.clone(),
            },
            linker_flags: linker_flags.clone(),
            copy_plugin_sources: true,
            package_at_root: true,
            framework_root: Some(framework),
        },
    )?;

    let usage_keys = &plan.selection.usage_description_keys;
    let info_plist: BTreeMap<_, _> = app
        .ios
        .usage_descriptions
        .iter()
        .filter(|(key, _)| usage_keys.contains(*key))
        .collect();
    fs::write(
        staging.join("integration.json"),
        serde_json::to_vec_pretty(&json!({
            "planId": plan.plan_id,
            "resources": "AppResources",
            "package": summary.package_dir.join("Package.swift").strip_prefix(&staging).unwrap_or(Path::new("Package.swift")),
            "host": "ImpastoHost.xcframework",
            "linkerRsp": "linker.rsp",
            "nativeLinkFlags": linker_flags,
            "backgroundModes": summary.background_modes,
            "usageDescriptionKeys": usage_keys,
            "infoPlist": info_plist,
        }))?,
    )?;
    Ok(result)
}

#[allow(
    clippy::too_many_arguments,
    reason = "explicit inputs keep xcframework slice builds auditable"
)]
fn build_framework(
    workspace: &Path,
    exports_json_path: &Path,
    native_exports: &str,
    sources: &FrameworkSources,
    rust_target_dir: &Path,
    output: &Path,
    slices: &[Slice],
    options: &BuildOptions,
) -> Result<(PathBuf, Vec<String>)> {
    let bundle = output.join("ImpastoHost.framework");
    let modules = bundle.join("Modules/ImpastoHost.swiftmodule");
    let headers = bundle.join("Headers");
    fs::create_dir_all(&modules)?;
    fs::create_dir_all(&headers)?;
    let header = headers.join("impasto_ios.h");
    fs::copy(&sources.header, &header)?;
    fs::write(
        bundle.join("Modules/module.modulemap"),
        "framework module ImpastoHost {\n  umbrella header \"impasto_ios.h\"\n  export *\n}\n",
    )?;
    fs::copy(&sources.privacy, bundle.join("PrivacyInfo.xcprivacy"))?;
    fs::write(bundle.join("ThirdParty-NOTICE"), &sources.notices)?;
    fs::write(
        bundle.join("Info.plist"),
        plist_xml(
            "<key>CFBundlePackageType</key><string>FMWK</string>\
         <key>CFBundleIdentifier</key><string>dev.impasto.ImpastoHost</string>\
         <key>CFBundleName</key><string>ImpastoHost</string>\
         <key>CFBundleExecutable</key><string>ImpastoHost</string>\
         <key>CFBundleShortVersionString</key><string>0.1.0</string>\
         <key>CFBundleVersion</key><string>1</string>\
         <key>MinimumOSVersion</key><string>15.0</string>",
        ),
    )?;
    let mut binaries = Vec::new();
    let mut flags = Vec::new();
    let pkg = DarwinPlatform::Ios.app_package_name();
    for slice in slices {
        let (library, linker_tokens) = compile_single_triple_locked(
            workspace,
            rust_target_dir,
            slice.rust,
            false,
            options.verbose,
            pkg,
            DarwinPlatform::Ios.min_os_default(),
            native_exports,
            Some(exports_json_path),
        )?;
        let platform = if slice.simulator {
            "iphonesimulator"
        } else {
            "iphoneos"
        };
        let binary = output.join(slice.swift_module);
        let swift_archive = output.join(format!("{}.a", slice.swift_module));
        let mut command = Command::new("xcrun");
        command
            .args([
                "--sdk",
                platform,
                "swiftc",
                "-target",
                slice.swift,
                "-swift-version",
                "5",
            ])
            .args([
                "-O",
                "-emit-module",
                "-emit-library",
                "-static",
                "-enable-library-evolution",
            ])
            .args(["-module-name", FRAMEWORK, "-emit-module-interface-path"])
            .arg(modules.join(format!("{}.swiftinterface", slice.swift_module)))
            .arg("-emit-module-path")
            .arg(modules.join(format!("{}.swiftmodule", slice.swift_module)))
            .arg("-internal-import-bridging-header")
            .arg(&header)
            .args(&sources.swift)
            .arg("-o")
            .arg(&swift_archive);
        toolchain::run(command, "Link the Swift iOS SDK")?;
        let mut combine = Command::new("xcrun");
        combine
            .args(["libtool", "-static", "-o"])
            .arg(&binary)
            .arg(&swift_archive)
            .arg(&library);
        toolchain::run(combine, "Merge the Swift and Rust static libraries")?;
        flags.extend(linker_tokens);
        binaries.push(binary);
    }
    let binary = bundle.join(FRAMEWORK);
    if let [source] = binaries.as_slice() {
        fs::rename(source, &binary)?;
    } else {
        let mut command = Command::new("xcrun");
        command
            .args(["lipo", "-create"])
            .args(&binaries)
            .arg("-output")
            .arg(&binary);
        toolchain::run(command, "Merge iOS simulator architectures")?;
    }
    Ok((bundle, flags))
}

fn verify_xcframework(framework: &Path) -> Result<()> {
    let plist = plist_json(&framework.join("Info.plist"))?;
    let libraries = plist["AvailableLibraries"]
        .as_array()
        .context("The XCFramework is missing AvailableLibraries")?;
    for (variant, architectures) in [
        (None, &["arm64"][..]),
        (Some("simulator"), &["arm64", "x86_64"][..]),
    ] {
        let slice = libraries
            .iter()
            .find(|value| {
                value["SupportedPlatform"] == "ios"
                    && value["SupportedPlatformVariant"].as_str() == variant
            })
            .context("The XCFramework is missing a required iOS platform slice")?;
        let actual = slice["SupportedArchitectures"]
            .as_array()
            .context("The XCFramework is missing its architecture list")?;
        if actual.len() != architectures.len()
            || !architectures
                .iter()
                .all(|arch| actual.contains(&json!(arch)))
        {
            bail!("The XCFramework slice has incomplete architectures: {actual:?}");
        }
        let id = slice["LibraryIdentifier"]
            .as_str()
            .context("The XCFramework is missing a slice ID")?;
        let bundle = framework.join(id).join("ImpastoHost.framework");
        if !bundle.join(FRAMEWORK).is_file() || !bundle.join("Headers/impasto_ios.h").is_file() {
            bail!("XCFramework slice {id} is missing its binary or public headers");
        }
        let modules = bundle.join("Modules/ImpastoHost.swiftmodule");
        for arch in architectures {
            let suffix = if variant.is_some() { "-simulator" } else { "" };
            if !modules
                .join(format!("{arch}-apple-ios{suffix}.swiftinterface"))
                .is_file()
            {
                bail!("XCFramework slice {id} is missing the {arch} Swift module interface");
            }
        }
    }
    Ok(())
}
