//! iOS application build orchestration on the shared Darwin backend.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Result, bail};

mod delivery;
mod devices;
mod manifest;
#[cfg(target_os = "macos")]
pub(crate) mod usbmuxd;
mod watch;

pub(crate) use crate::platforms::darwin::{lock_directory, require_output};
pub(crate) use crate::project::ios_config::IosPlatform;
pub(crate) use delivery::{archive, export_ipa, xcframework};
#[cfg(target_os = "macos")]
use devices::launch_physical;
use devices::{RunDevice, choose_device};
#[cfg(target_os = "macos")]
pub(crate) use devices::{physical_devices, simulators};
pub(crate) use manifest::{
    app_plist, bundle_id, plist_json, plist_xml, swift_sources, write_privacy_manifest,
};

use crate::platforms::darwin::info_plist::{prepare_ios_info_plist, write_ios_entitlements};
use crate::platforms::darwin::xcconfig::ToolchainPaths;
use crate::platforms::darwin::xcode::{
    XcodeBuildOptions, build_darwin_receipt, darwin_build_project, publish_darwin_plan,
    run_xcodebuild, sync_build_out_link_files,
};
use crate::platforms::darwin::{DarwinPlatform, DarwinSdk, DarwinTarget};
use crate::project::app::App;
use crate::project::toolchain;
use crate::workflow::build::{BuildOptions, PlatformArtifact};
use crate::workflow::plan::{BuildMode, ConfigurationPlan, PlanRef};
use crate::workflow::request::{ArtifactReceipt, ArtifactSpec, IosArtifactKind};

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
    let (artifact, _receipt) = build_with_receipt(app, options, platform)?;
    Ok(artifact)
}

fn build_with_receipt(
    app: &App,
    options: &BuildOptions,
    platform: IosPlatform,
) -> Result<(PlatformArtifact, ArtifactReceipt)> {
    let prepared = prepare_application(app, options, platform)?;
    let application = prepared.build_out.join(format!(
        "xcode/Build/Products/{}-{}/Impasto.app",
        prepared.configuration,
        platform.sdk()
    ));
    crate::project::branding::clean_product(&application)?;
    run_xcodebuild(
        &prepared.xcodebuild_options("build", None),
        &format!(
            "Building iOS app with Xcode ({}, {})",
            platform.sdk(),
            prepared.configuration
        ),
    )?;
    verify_application(&application, !options.debug)?;
    let expected_bundle_id = bundle_id(app);
    crate::project::branding::verify_bundle_id(
        app,
        &application.join("Info.plist"),
        &expected_bundle_id,
    )?;
    if platform == IosPlatform::Device {
        verify_signature(&application)?;
    }

    let script_name = if options.debug { "app.js" } else { "app.bin" };
    let packaged_script = application.join(script_name);
    let installed_contract = application.join("plugins-manifest.json");
    let receipt = build_darwin_receipt(
        &prepared.plan.plan_id,
        DarwinPlatform::Ios,
        ArtifactSpec::Ios(IosArtifactKind::App),
        options.script_mode,
        &expected_bundle_id,
        app.flavor.as_deref(),
        prepared.target.archs.clone(),
        platform == IosPlatform::Device,
        packaged_script.clone(),
        installed_contract.clone(),
        None,
        &[
            (packaged_script.clone(), "script"),
            (installed_contract.clone(), "installed-contract"),
        ],
    )?;
    let plugin_manifest = std::fs::read(&installed_contract).ok();
    Ok((
        PlatformArtifact {
            path: application,
            plugin_manifest,
            script_mode: options.script_mode,
            packaged_script: Some(packaged_script),
        },
        receipt,
    ))
}

struct PreparedApplication {
    build_out: PathBuf,
    project_dir: PathBuf,
    configuration: &'static str,
    platform: IosPlatform,
    target: DarwinTarget,
    flavor_slug: String,
    plan_ref: PlanRef,
    plan: ConfigurationPlan,
    toolchain: ToolchainPaths,
    app_root: PathBuf,
    info_plist: Option<PathBuf>,
    trace: bool,
    verbose: bool,
}

impl PreparedApplication {
    fn xcodebuild_options(&self, action: &str, archive_path: Option<PathBuf>) -> XcodeBuildOptions {
        let arch = self
            .target
            .archs
            .first()
            .map(String::as_str)
            .unwrap_or("arm64");
        let sdk = self.target.sdk;
        let resources = self.build_out.join("resources");
        let mut extra_args = vec![
            format!("IMPASTO_APP_ROOT={}", self.app_root.display()).into(),
            "IMPASTO_PLATFORM=ios".into(),
            format!("IMPASTO_FLAVOR={}", self.flavor_slug).into(),
            format!("IMPASTO_PLAN_VIEW={}", self.plan_ref.view_path.display()).into(),
            format!("IMPASTO_BUILD_OUT={}", self.build_out.display()).into(),
            format!("IMPASTO_RESOURCES={}", resources.display()).into(),
            format!("IMPASTO_CLI={}", self.toolchain.impasto_cli.display()).into(),
            format!("IMPASTO_CARGO={}", self.toolchain.cargo.display()).into(),
            format!("IMPASTO_RUSTUP={}", self.toolchain.rustup.display()).into(),
            format!("IMPASTO_TOOLCHAIN_PATH={}", self.toolchain.toolchain_path).into(),
        ];
        if self.trace {
            extra_args.push("IMPASTO_TRACE=1".into());
        }
        if self.verbose {
            extra_args.push("IMPASTO_VERBOSE=1".into());
        }
        XcodeBuildOptions {
            project_dir: self.project_dir.clone(),
            configuration: self.configuration.to_owned(),
            sdk,
            destination: sdk.destination(arch),
            derived_data: self.build_out.join("xcode"),
            archs: self.target.archs.clone(),
            info_plist: self.info_plist.clone(),
            code_signing_allowed: (self.platform == IosPlatform::Simulator).then_some(false),
            archive_path,
            action: action.to_owned(),
            verbose: self.verbose,
            extra_env: Vec::new(),
            extra_args,
        }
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
    crate::project::create::scaffold(app)?;

    let mode = if options.debug {
        BuildMode::Debug
    } else {
        BuildMode::Release
    };
    let configuration = if options.debug { "Debug" } else { "Release" };
    let target = DarwinTarget::from_ios_platform(platform)?;
    let flavor_slug = app.flavor.as_deref().unwrap_or("default").to_owned();

    // Publish immutable plan and release write locks BEFORE invoking xcodebuild.
    let (plan_ref, plan, _sdk_root) = publish_darwin_plan(app, DarwinPlatform::Ios, mode, options)?;

    let build_out = app
        .root
        .join("build/darwin/ios")
        .join(&flavor_slug)
        .join(format!(
            "{configuration}-{}",
            DarwinSdk::from_ios_platform(platform).as_str()
        ));
    let resources = build_out.join("resources");
    let branding_dir = build_out.join("branding");
    let glue = app.generated_dir().join("darwin/ios");
    let _entitlements = write_ios_entitlements(&glue, &app.ios)?;

    let project_dir = darwin_build_project(app, DarwinPlatform::Ios, &build_out)?;
    let toolchain = ToolchainPaths::detect()?;

    let background_modes = plan
        .darwin_view
        .as_ref()
        .map(|view| &view.background_modes)
        .cloned()
        .unwrap_or_default();
    let info_plist = prepare_ios_info_plist(
        app,
        platform.sdk(),
        &branding_dir,
        &build_out.join("Info.plist"),
        &background_modes,
        &plan.selection.usage_description_keys,
    )?;

    let pbx_path = project_dir.join("Runner.xcodeproj/project.pbxproj");
    let uses_backend = std::fs::read_to_string(&pbx_path)
        .is_ok_and(|text| text.contains("xcode-backend assemble"));
    if !uses_backend {
        let output = crate::workflow::assemble::assemble_darwin_direct(
            &plan_ref,
            DarwinPlatform::Ios,
            mode,
            options.script_mode,
            &target,
            &build_out,
            &options.defines,
            options.trace,
            options.verbose,
        )?;
        sync_build_out_link_files(&build_out, &output.linker_flags)?;
        crate::platforms::darwin::backend::stage_branding_resources(&branding_dir, &resources)?;
        crate::platforms::darwin::backend::write_owned_resources_manifest(&resources)?;
    }

    Ok(PreparedApplication {
        build_out,
        project_dir,
        configuration,
        platform,
        target,
        flavor_slug,
        plan_ref,
        plan,
        toolchain,
        app_root: app.root.clone(),
        info_plist,
        trace: options.trace,
        verbose: options.verbose,
    })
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

pub(crate) fn run(
    app: App,
    options: &BuildOptions,
    requested: Option<&str>,
    watch: bool,
    attach: bool,
    sink: &crate::workflow::ide_protocol::MachineSink,
) -> Result<()> {
    require_platform(&app)?;
    let device = choose_device(requested)?;
    device.ready()?;
    if watch {
        return crate::workflow::dev::run(&device, app, options, attach, sink);
    }
    let path = build(&app, options, device.platform())?;
    device.install_and_launch(&path, &app, options, None, attach)?;
    sink.emit(&crate::workflow::ide_protocol::IdeEvent::AppStarted {
        app_id: app.name,
        platform: "ios".to_owned(),
        artifact: path,
    });
    Ok(())
}
