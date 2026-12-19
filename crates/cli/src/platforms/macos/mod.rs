//! macOS application build orchestration on the shared Darwin backend.

use anyhow::{Result, bail};

use crate::platforms::darwin::info_plist::prepare_macos_info_plist;
use crate::platforms::darwin::xcconfig::ToolchainPaths;
use crate::platforms::darwin::xcode::{
    XcodeBuildOptions, build_darwin_receipt, darwin_build_project, run_xcodebuild,
};
use crate::platforms::darwin::{DarwinPlatform, DarwinTarget};
use crate::project::app::App;
use crate::workflow::build::{BuildOptions, PlatformArtifact};
use crate::workflow::plan::{BuildMode, ConfigurationPlan, PlanRef};
use crate::workflow::request::{ArtifactReceipt, ArtifactSpec, MacosArtifactKind};

pub(crate) fn build(app: &App, options: &BuildOptions) -> Result<PlatformArtifact> {
    let (artifact, _receipt) = build_with_receipt(app, options)?;
    println!("{}", artifact.path.display());
    Ok(artifact)
}

pub(crate) fn build_with_receipt(
    app: &App,
    options: &BuildOptions,
) -> Result<(PlatformArtifact, ArtifactReceipt)> {
    app.require("macos")?;
    if !cfg!(target_os = "macos") {
        bail!("Building for macos requires macOS");
    }
    crate::project::create::scaffold(app)?;

    let mode = if options.debug {
        BuildMode::Debug
    } else {
        BuildMode::Release
    };
    let (plan_ref, plan) = publish_macos_plan(app, mode, options)?;
    let target = DarwinTarget::for_host_macos()?;
    let configuration = if options.debug { "Debug" } else { "Release" };
    let flavor_slug = app.flavor.as_deref().unwrap_or("default");
    let build_out = app
        .root
        .join("build/darwin/macos")
        .join(flavor_slug)
        .join(format!("{configuration}-macosx"));
    let resources = build_out.join("resources");
    let project_dir = darwin_build_project(app, DarwinPlatform::Macos, &build_out)?;

    let toolchain = ToolchainPaths::detect()?;
    let pbx_path = project_dir.join("Runner.xcodeproj/project.pbxproj");
    let uses_backend = std::fs::read_to_string(&pbx_path)
        .is_ok_and(|text| text.contains("xcode-backend assemble"));

    if !uses_backend {
        let output = crate::workflow::assemble::assemble_darwin_direct(
            &plan_ref,
            DarwinPlatform::Macos,
            mode,
            options.script_mode,
            &target,
            &build_out,
            &options.defines,
            options.trace,
            options.verbose,
        )?;
        sync_build_out_link_files(&build_out, &output.linker_flags)?;
        crate::platforms::darwin::backend::write_owned_resources_manifest(&resources)?;
    }

    let info_plist = prepare_macos_info_plist(
        app,
        &resources,
        &build_out.join("Info.plist"),
        &plan.selection.usage_description_keys,
        &plan.selection.required_entitlements,
    )?;

    let application = build_out
        .join("xcode/Build/Products")
        .join(configuration)
        .join(format!("{}.app", app.name));
    crate::project::branding::clean_product(&application.join("Contents/Resources"))?;

    let mut extra_args = vec![
        format!("IMPASTO_APP_ROOT={}", app.root.display()).into(),
        "IMPASTO_PLATFORM=macos".into(),
        format!("IMPASTO_FLAVOR={flavor_slug}").into(),
        format!("IMPASTO_PLAN_VIEW={}", plan_ref.view_path.display()).into(),
        format!("IMPASTO_BUILD_OUT={}", build_out.display()).into(),
        format!("IMPASTO_RESOURCES={}", resources.display()).into(),
        format!("IMPASTO_CLI={}", toolchain.impasto_cli.display()).into(),
        format!("IMPASTO_CARGO={}", toolchain.cargo.display()).into(),
        format!("IMPASTO_RUSTUP={}", toolchain.rustup.display()).into(),
        format!("IMPASTO_TOOLCHAIN_PATH={}", toolchain.toolchain_path).into(),
    ];
    if options.trace {
        extra_args.push("IMPASTO_TRACE=1".into());
    }
    if options.verbose {
        extra_args.push("IMPASTO_VERBOSE=1".into());
    }

    let arch = target.archs.first().map(String::as_str).unwrap_or("arm64");
    run_xcodebuild(
        &XcodeBuildOptions {
            project_dir,
            configuration: configuration.to_owned(),
            sdk: target.sdk,
            destination: target.sdk.destination(arch),
            derived_data: build_out.join("xcode"),
            archs: target.archs.clone(),
            info_plist,
            code_signing_allowed: None,
            archive_path: None,
            action: "build".to_owned(),
            verbose: options.verbose,
            extra_env: Vec::new(),
            extra_args,
        },
        &format!("Building macOS app with Xcode ({configuration})"),
    )?;

    if !application.join("Contents/MacOS/impasto").is_file() {
        bail!("Incomplete macOS app at {}", application.display());
    }
    crate::project::branding::verify_bundle_id(
        app,
        &application.join("Contents/Info.plist"),
        &app.macos_id(),
    )?;

    let script_name = if options.debug { "app.js" } else { "app.bin" };
    let packaged_script = application.join("Contents/Resources").join(script_name);
    let installed_contract = application
        .join("Contents/Resources")
        .join("plugins-manifest.json");
    let receipt = build_darwin_receipt(
        &plan.plan_id,
        DarwinPlatform::Macos,
        ArtifactSpec::Macos(MacosArtifactKind::App),
        options.script_mode,
        &app.macos_id(),
        app.flavor.as_deref(),
        target.archs,
        false,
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

fn publish_macos_plan(
    app: &App,
    mode: BuildMode,
    options: &BuildOptions,
) -> Result<(PlanRef, ConfigurationPlan)> {
    let sdk = crate::project::sdk::locate_existing().unwrap_or_else(|| {
        crate::project::sdk::ResolvedSdk {
            framework: crate::project::toolchain::framework().unwrap_or_else(|_| app.root.clone()),
            tools: None,
            origin: crate::project::sdk::SdkOrigin::Checkout,
        }
    });
    let fingerprint = crate::workflow::plan::sdk_fingerprint(&sdk);
    let native = crate::plugins::prepare(app, "macos", options.verbose)?;
    let graph = crate::plugins::graph::resolve_graph(
        app,
        &fingerprint,
        crate::plugins::graph::TargetPlatform::Macos,
    )?;
    let descriptors = native.descriptor_snapshot(&graph, graph.graph_digest.clone())?;
    let selection = match mode {
        BuildMode::Debug => crate::plugins::select::select(
            &graph,
            &descriptors,
            &app.android.permissions,
            crate::plugins::select::SelectionInput::Debug,
        )?,
        BuildMode::Release => {
            let entry = app.entry_for(Some("macos"));
            let bundle_options = bundler::BundleOptions {
                root: app.root.clone(),
                assets_dir: Some(app.assets().to_path_buf()),
                entry,
                framework: sdk.framework.clone(),
                release: true,
                split: true,
                hot: false,
                plugins: Some(native.linker_manifest()),
                defines: app.defines(&options.defines),
                declared_packages: app.enforce_dependencies.then(|| app.dependencies.clone()),
                ..Default::default()
            };
            let linked = bundler::bundle(bundle_options)?;
            let usage = crate::plugins::select::NativeUsage::from_bundle(&linked);
            crate::plugins::select::select(
                &graph,
                &descriptors,
                &app.android.permissions,
                crate::plugins::select::SelectionInput::Release(&usage),
            )?
        }
    };
    let plan = crate::workflow::plan::build_configuration_plan(
        app,
        &sdk,
        &graph,
        &descriptors,
        selection,
        app.flavor.as_deref(),
        mode,
        &options.defines,
    )?;
    // Publish and release `publication.lock` and `plugins.lock` BEFORE xcodebuild runs.
    let plan_ref = crate::workflow::plan::publish_plan(app, &sdk, &graph, &descriptors, &plan)?;
    drop(native);
    Ok((plan_ref, plan))
}

fn sync_build_out_link_files(build_out: &std::path::Path, flags: &[String]) -> Result<()> {
    let link_lib = build_out.join("link/libimpasto_app.a");
    let dst_lib = build_out.join("libimpasto_app.a");
    if link_lib.is_file() && link_lib != dst_lib {
        std::fs::copy(&link_lib, &dst_lib)?;
    }
    let link_rsp = build_out.join("link/linker.rsp");
    let dst_rsp = build_out.join("linker.rsp");
    if link_rsp.is_file() && link_rsp != dst_rsp {
        std::fs::copy(&link_rsp, &dst_rsp)?;
    } else if !dst_rsp.is_file() {
        crate::platforms::darwin::cargo::write_linker_response_file(&dst_rsp, flags)?;
    }
    Ok(())
}
