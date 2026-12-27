//! Shared `xcodebuild` runner, receipt builder, and content-hashed shell mirroring.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result};
use sha2::{Digest as _, Sha256};

use super::{DarwinPlatform, DarwinSdk, symlink};
use crate::plugins::{NativeProject, write};
use crate::project::app::App;
use crate::project::toolchain;
use crate::workflow::build::BuildOptions;
use crate::workflow::plan::{BuildMode, ConfigurationPlan, PlanRef, sha256_hex};
use crate::workflow::request::{
    ArtifactReceipt, ArtifactSpec, CONTRACT_SCHEMA_VERSION, DarwinPlanView, ProducedFile,
    ScriptMode,
};

/// Build and publish an immutable `ConfigurationPlan` for a Darwin build,
/// releasing `plugins.lock` and `publication.lock` BEFORE returning so `xcodebuild`
/// never runs under a write lock.
pub(crate) fn publish_darwin_plan(
    app: &App,
    platform: DarwinPlatform,
    mode: BuildMode,
    options: &BuildOptions,
) -> Result<(PlanRef, ConfigurationPlan, PathBuf)> {
    let sdk = crate::project::sdk::locate_existing().unwrap_or_else(|| {
        crate::project::sdk::ResolvedSdk {
            framework: toolchain::framework().unwrap_or_else(|_| app.root.clone()),
            tools: None,
            origin: crate::project::sdk::SdkOrigin::Checkout,
        }
    });
    let fingerprint = crate::workflow::plan::sdk_fingerprint(&sdk);
    let native = crate::plugins::prepare(app, platform.as_str(), options.verbose)?;
    let graph =
        crate::plugins::graph::resolve_graph(app, &fingerprint, platform.target_platform())?;
    let descriptors = native.descriptor_snapshot(&graph, graph.graph_digest.clone())?;
    let selection = match mode {
        BuildMode::Debug => crate::plugins::select::select(
            &graph,
            &descriptors,
            &app.android.permissions,
            crate::plugins::select::SelectionInput::Debug,
        )?,
        BuildMode::Release => {
            let entry = app.entry_for(Some(platform.as_str()));
            let bundle_options = javascript::bundler::BundleOptions {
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
            let linked = javascript::bundler::bundle(bundle_options)?;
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
    let plan_ref = crate::workflow::plan::publish_plan(app, &sdk, &graph, &descriptors, &plan)?;
    drop(native);
    Ok((plan_ref, plan, sdk.framework))
}

/// Convert a `ConfigurationPlan`'s retained Darwin projects into `NativeProject` entries
/// for `swiftpm::generate_plugins_package`, preserving `prepare`, `features`,
/// `swift_features`, and `background_modes`.
pub(crate) fn plan_darwin_projects(
    plan: &ConfigurationPlan,
    plan_dir: &Path,
) -> Vec<NativeProject> {
    let features_by_pkg = fs::read(plan_dir.join("graph.json"))
        .ok()
        .and_then(|bytes| {
            serde_json::from_slice::<crate::plugins::graph::ResolvedGraph>(&bytes).ok()
        })
        .map(|graph| {
            graph
                .platform_projects
                .into_iter()
                .filter_map(|(pkg_id, project)| match project {
                    crate::plugins::graph::PlatformProjectRef::Darwin(spec) => {
                        let features = graph
                            .packages
                            .get(&pkg_id)
                            .map(|pkg| pkg.features.clone())
                            .filter(|set| !set.is_empty());
                        Some((spec.package, features))
                    }
                    _ => None,
                })
                .collect::<std::collections::BTreeMap<_, _>>()
        })
        .unwrap_or_default();

    plan.selection
        .retained_darwin_projects
        .iter()
        .map(|spec| NativeProject {
            path: spec.path.clone(),
            package: spec.package.clone(),
            gradle_module: String::new(),
            module: spec.module.clone(),
            plugin_class: Some(spec.plugin_class.clone()),
            prepare: spec.prepare.clone(),
            background_modes: spec.background_modes.clone(),
            features: features_by_pkg.get(&spec.package).cloned().flatten(),
            swift_features: spec.swift_features.clone(),
        })
        .collect()
}

/// Copy `link/libimpasto_app.a` and `link/linker.rsp` directly into `build_out`
/// where sync-time xcconfig `OTHER_LDFLAGS` expects them.
pub(crate) fn sync_build_out_link_files(build_out: &Path, flags: &[String]) -> Result<()> {
    let link_lib = build_out.join("link/libimpasto_app.a");
    let dst_lib = build_out.join("libimpasto_app.a");
    if link_lib.is_file() && link_lib != dst_lib {
        fs::copy(&link_lib, &dst_lib)?;
    }
    let link_rsp = build_out.join("link/linker.rsp");
    let dst_rsp = build_out.join("linker.rsp");
    if link_rsp.is_file() && link_rsp != dst_rsp {
        fs::copy(&link_rsp, &dst_rsp)?;
    } else if !dst_rsp.is_file() {
        super::cargo::write_linker_response_file(&dst_rsp, flags)?;
    }
    Ok(())
}

/// Options for invoking `xcodebuild` for iOS or macOS Runner builds and archives.
#[derive(Clone, Debug)]
pub(crate) struct XcodeBuildOptions {
    pub(crate) project_dir: PathBuf,
    pub(crate) configuration: String,
    pub(crate) sdk: DarwinSdk,
    pub(crate) destination: String,
    pub(crate) derived_data: PathBuf,
    pub(crate) archs: Vec<String>,
    pub(crate) info_plist: Option<PathBuf>,
    pub(crate) code_signing_allowed: Option<bool>,
    pub(crate) archive_path: Option<PathBuf>,
    pub(crate) action: String,
    pub(crate) verbose: bool,
    pub(crate) extra_env: Vec<(String, OsString)>,
    pub(crate) extra_args: Vec<OsString>,
}

/// Build an `xcodebuild` `Command` from `XcodeBuildOptions`.
pub(crate) fn xcodebuild_command(opts: &XcodeBuildOptions) -> Command {
    let mut command = Command::new("xcodebuild");
    command
        .current_dir(&opts.project_dir)
        .args(["-project", "Runner.xcodeproj", "-scheme", "Runner"])
        .args(["-configuration", &opts.configuration])
        .args(["-sdk", opts.sdk.as_str(), "-destination", &opts.destination])
        .arg("-derivedDataPath")
        .arg(&opts.derived_data)
        .arg(format!("ARCHS={}", opts.archs.join(" ")));
    if let Some(plist) = &opts.info_plist {
        let mut arg = OsString::from("INFOPLIST_FILE=");
        arg.push(plist);
        command.arg(arg);
    }
    if let Some(allowed) = opts.code_signing_allowed {
        command.arg(format!(
            "CODE_SIGNING_ALLOWED={}",
            if allowed { "YES" } else { "NO" }
        ));
    }
    if let Some(archive) = &opts.archive_path {
        command.arg("-archivePath").arg(archive);
    }
    for (key, value) in &opts.extra_env {
        command.env(key, value);
    }
    for arg in &opts.extra_args {
        command.arg(arg);
    }
    if !opts.verbose {
        command.arg("-quiet");
    }
    command.arg(&opts.action);
    command
}

/// Run `xcodebuild` with progress step output.
pub(crate) fn run_xcodebuild(opts: &XcodeBuildOptions, label: &str) -> Result<()> {
    let command = xcodebuild_command(opts);
    let step = toolchain::Step::start(label.to_owned());
    toolchain::run_verbose(command, label, opts.verbose)?;
    step.finish();
    Ok(())
}

/// Build a validated `ArtifactReceipt` for a finished Darwin build or archive.
#[allow(
    clippy::too_many_arguments,
    reason = "explicit receipt fields keep Darwin artifact verification auditable"
)]
pub(crate) fn build_darwin_receipt(
    plan_id: &str,
    platform: DarwinPlatform,
    artifact: ArtifactSpec,
    script_mode: ScriptMode,
    application_id: &str,
    flavor: Option<&str>,
    archs: Vec<String>,
    signed: bool,
    packaged_script: PathBuf,
    installed_contract: PathBuf,
    symbols_path: Option<PathBuf>,
    output_paths: &[(PathBuf, &'static str)],
) -> Result<ArtifactReceipt> {
    let mut outputs = Vec::with_capacity(output_paths.len());
    for (path, role) in output_paths {
        if path.is_file() {
            let bytes = fs::read(path).with_context(|| format!("Read {}", path.display()))?;
            outputs.push(ProducedFile {
                path: path.clone(),
                role: (*role).to_owned(),
                sha256: sha256_hex(&bytes),
                size_bytes: bytes.len() as u64,
            });
        }
    }
    Ok(ArtifactReceipt {
        schema_version: CONTRACT_SCHEMA_VERSION,
        plan_id: plan_id.to_owned(),
        target: platform.target_platform(),
        artifact,
        script_mode,
        application_id: application_id.to_owned(),
        flavor: flavor.map(str::to_owned),
        archs,
        signed,
        packaged_script,
        installed_contract,
        symbols_path,
        outputs,
    })
}

/// Resolve the Xcode project directory to build.
///
/// Only mirrors the editable Runner shell into `build/shell/` when a flavor actually has
/// a different SwiftPM package graph than the default flavor. Pure bundle-ID, branding,
/// and defines flavors build directly against `app.root/<platform>` via xcconfig/overrides.
///
/// When a mirror shell IS created, it records the SHA-256 hash of `Runner.xcodeproj/project.pbxproj`
/// and `Config/*.xcconfig` so edits to the source project always refresh the mirror.
pub(crate) fn darwin_build_project(
    app: &App,
    platform: DarwinPlatform,
    build: &Path,
) -> Result<PathBuf> {
    let original = app.root.join(platform.as_str());
    let Some(flavor) = app.flavor.as_deref() else {
        return Ok(original);
    };
    if !flavor_has_distinct_swiftpm_graph(app, platform, flavor) {
        return Ok(original);
    }

    let shell = build.join("shell");
    fs::create_dir_all(&shell)?;
    let source_hash = hash_xcode_sources(&original)?;
    let hash_file = shell.join(".impasto-source.hash");
    let up_to_date = fs::read_to_string(&hash_file)
        .is_ok_and(|existing| existing.trim() == source_hash)
        && shell.join("Runner.xcodeproj/project.pbxproj").is_file();
    if up_to_date {
        return Ok(shell);
    }

    let glue = app.generated_dir().join("darwin").join(platform.as_str());
    let relative_to_root: PathBuf = shell
        .strip_prefix(&app.root)?
        .components()
        .map(|_| "..")
        .collect();
    let source_package = format!(
        "../.impasto/darwin/{}/ImpastoGeneratedPlugins",
        platform.as_str()
    );
    let package = relative_to_root
        .join(glue.strip_prefix(&app.root)?)
        .join("ImpastoGeneratedPlugins");
    let package_lit = serde_json::to_string(&package)?;

    for entry in fs::read_dir(&original)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == "Runner.xcodeproj" {
            let project = shell.join(&name);
            crate::workflow::build::copy_tree(&entry.path(), &project, &["xcuserdata"])?;
            let file = project.join("project.pbxproj");
            let text = fs::read_to_string(&file)?
                .replace(&format!("\"{source_package}\""), &package_lit)
                .replace(&source_package, &package_lit);
            write(&file, &text)?;
        } else if name == "Config" {
            let configs = shell.join(&name);
            crate::workflow::build::copy_tree(&entry.path(), &configs, &[])?;
            for entry in fs::read_dir(configs)? {
                let path = entry?.path();
                if path
                    .extension()
                    .is_some_and(|extension| extension == "xcconfig")
                {
                    let text = fs::read_to_string(&path)?.replace(
                        &format!("../../.impasto/darwin/{}/", platform.as_str()),
                        &format!("{}/", glue.display()),
                    );
                    write(&path, &text)?;
                }
            }
        } else if !shell.join(&name).exists() {
            symlink(&entry.path(), &shell.join(&name))?;
        }
    }
    write(&hash_file, &format!("{source_hash}\n"))?;
    Ok(shell)
}

fn flavor_has_distinct_swiftpm_graph(app: &App, platform: DarwinPlatform, flavor: &str) -> bool {
    let impasto_dir = app.shared_generated_dir();
    let default_modules = load_darwin_view_modules(&impasto_dir, platform, None, BuildMode::Debug)
        .or_else(|| load_darwin_view_modules(&impasto_dir, platform, None, BuildMode::Release));
    let flavor_modules =
        load_darwin_view_modules(&impasto_dir, platform, Some(flavor), BuildMode::Debug).or_else(
            || load_darwin_view_modules(&impasto_dir, platform, Some(flavor), BuildMode::Release),
        );
    match (default_modules, flavor_modules) {
        (Some(default), Some(flav)) => default != flav,
        _ => false,
    }
}

fn load_darwin_view_modules(
    impasto_dir: &Path,
    platform: DarwinPlatform,
    flavor: Option<&str>,
    mode: BuildMode,
) -> Option<Vec<String>> {
    let pointer = crate::workflow::plan::view_pointer_path(
        impasto_dir,
        platform.target_platform(),
        flavor,
        mode,
    );
    let lease = crate::workflow::plan::open_plan(&pointer).ok()?;
    let view_path = lease.plan_dir().join("darwin-view.json");
    let bytes = fs::read(view_path).ok()?;
    let view: DarwinPlanView = serde_json::from_slice(&bytes).ok()?;
    Some(view.modules.into_iter().filter_map(|m| m.package).collect())
}

fn hash_xcode_sources(platform_dir: &Path) -> Result<String> {
    let mut hasher = Sha256::new();
    let pbx = platform_dir.join("Runner.xcodeproj/project.pbxproj");
    if pbx.is_file() {
        hasher.update(b"pbxproj\0");
        hasher.update(fs::read(&pbx)?);
    }
    let config_dir = platform_dir.join("Config");
    if config_dir.is_dir() {
        let mut files = fs::read_dir(&config_dir)?
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "xcconfig"))
            .collect::<Vec<_>>();
        files.sort();
        for file in files {
            if let Some(name) = file.file_name() {
                hasher.update(name.to_string_lossy().as_bytes());
                hasher.update(b"\0");
                hasher.update(fs::read(&file)?);
            }
        }
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    Ok(hex)
}
