use crate::{
    plugins::{self, NativeBuild},
    project::app::App,
    project::toolchain,
};
use anyhow::{Context, Result, bail};
use std::{
    fs,
    path::{Path, PathBuf},
};

pub struct BuildOptions {
    pub debug: bool,
    pub script_mode: crate::workflow::request::ScriptMode,
    pub hot: Option<std::cell::RefCell<javascript::bundler::WatchLinker>>,
    pub verbose: bool,
    pub trace: bool,
    pub defines: std::collections::BTreeMap<String, String>,
}

pub(crate) struct PlatformArtifact {
    pub path: PathBuf,
    pub plugin_manifest: Option<Vec<u8>>,
    #[allow(dead_code, reason = "recorded in ArtifactReceipt in PR 6/8")]
    pub script_mode: crate::workflow::request::ScriptMode,
    pub packaged_script: Option<PathBuf>,
}

/// Maximum automatic replan retries when `assemble` reports `PlanStaleError`.
#[allow(
    dead_code,
    reason = "wired into Android/Darwin callers in PR 6 and PR 8"
)]
pub(crate) const MAX_REPLAN_ATTEMPTS: usize = 1;

/// Execute `operation`, retrying up to `MAX_REPLAN_ATTEMPTS` times after running
/// `replan` whenever `PlanStaleError` is returned.
#[allow(
    dead_code,
    reason = "wired into Android/Darwin callers in PR 6 and PR 8"
)]
pub(crate) fn with_auto_replan<T>(
    mut operation: impl FnMut() -> Result<T>,
    mut replan: impl FnMut(&crate::workflow::assemble::PlanStaleError) -> Result<()>,
) -> Result<T> {
    let mut attempts = 0;
    loop {
        match operation() {
            Ok(value) => return Ok(value),
            Err(error) => {
                if attempts < MAX_REPLAN_ATTEMPTS
                    && let Some(stale) =
                        error.downcast_ref::<crate::workflow::assemble::PlanStaleError>()
                {
                    attempts += 1;
                    replan(stale)?;
                    continue;
                }
                return Err(error);
            }
        }
    }
}

pub(crate) struct BuildTarget<'a> {
    pub name: &'a str,
    pub platform: Option<&'a str>,
    pub ios_simulator: bool,
    pub export_options: Option<&'a Path>,
    pub installed_manifest: Option<&'a Path>,
    pub maven_repo: Option<&'a Path>,
    pub size_request: crate::quality::size::Request<'a>,
    pub resolution: crate::workflow::request::ResolutionPolicy,
}

fn profile(options: &BuildOptions) -> &'static str {
    if options.debug { "debug" } else { "release" }
}
pub fn build(app: &App, options: BuildOptions, target: BuildTarget<'_>) -> Result<()> {
    crate::workflow::assemble::ensure_not_in_assemble("build")?;
    let network = target.resolution.network;
    toolchain::with_network_policy(network, || build_inner(app, options, target))
}

fn build_inner(app: &App, options: BuildOptions, target: BuildTarget<'_>) -> Result<()> {
    let BuildTarget {
        name: target,
        platform,
        ios_simulator,
        export_options,
        installed_manifest,
        maven_repo,
        size_request,
        resolution,
    } = target;
    let _ = crate::project::sdk::resolve_with_policy(resolution.network)?;
    if size_request.enabled() && target != "bundle" {
        bail!("--analyze-size applies only to build bundle");
    }
    if platform.is_some() && target != "bundle" {
        bail!("--platform applies only to build bundle");
    }
    if ios_simulator && target != "ios" {
        bail!("--ios-simulator applies only to build ios");
    }
    if export_options.is_some() && target != "ipa" {
        bail!("--export-options applies only to build ipa");
    }
    if installed_manifest.is_some() && target != "bundle" {
        bail!("--installed-manifest applies only to build bundle");
    }
    if maven_repo.is_some() && target != "aar" {
        bail!("--maven-repo applies only to build aar");
    }
    if options.debug && matches!(target, "ios-archive" | "ipa" | "ios-xcframework") {
        bail!("{target} supports release builds only");
    }
    match target {
        "bundle" => {
            let platform = plugins::standalone(app, platform)?;
            let descriptor_target = platform.or_else(|| app.targets.first().map(String::as_str));
            let native = descriptor_target
                .map(|target| {
                    let step = toolchain::Step::start(format!("Preparing {target} plugins"));
                    let native = plugins::prepare(app, target, options.verbose)?;
                    step.finish();
                    Ok::<_, anyhow::Error>(native)
                })
                .transpose()?;
            let step =
                toolchain::Step::start(format!("Bundling application ({})", profile(&options)));
            let mut directory = app.build_dir();
            if let Some(platform) = platform {
                directory = directory
                    .join(platform)
                    .join("bundle")
                    .join(profile(&options));
            }
            let manifest = native.as_ref().map(NativeBuild::linker_manifest);
            let linked = link_source(
                app,
                &app.entry_for(descriptor_target),
                &options,
                manifest.clone(),
            )?;
            if let Some(installed) = installed_manifest {
                native
                    .as_ref()
                    .context("Missing native contract for the current target")?
                    .validate_update(&fs::read(installed)?, &linked)?;
            }
            let contract = native
                .as_ref()
                .map(|native| native.snapshot_for(&linked))
                .transpose()?;
            let exports = manifest.map_or_else(Vec::new, owned_exports);
            let output_platform = if installed_manifest.is_some() {
                descriptor_target
            } else {
                platform
            };
            write_bundle(
                &options,
                output_platform,
                &directory,
                exports,
                linked,
                size_request
                    .enabled()
                    .then_some(crate::quality::size::Output {
                        request: size_request,
                        app: &app.root,
                        assets: app.assets(),
                    }),
            )?;
            if let Some(contract) = contract {
                fs::write(directory.join("plugins-manifest.json"), contract)?;
            }
            step.finish();
        }
        "apk" => {
            android(
                app,
                &options,
                crate::workflow::request::AndroidArtifactKind::Apk,
                false,
                None,
            )?;
        }
        "aab" | "appbundle" => {
            android(
                app,
                &options,
                crate::workflow::request::AndroidArtifactKind::Appbundle,
                false,
                None,
            )?;
        }
        "aar" => {
            android(
                app,
                &options,
                crate::workflow::request::AndroidArtifactKind::Aar,
                false,
                maven_repo,
            )?;
        }
        "macos" => {
            macos(app, &options)?;
        }
        "ios" => {
            let platform = if ios_simulator {
                crate::platforms::ios::IosPlatform::Simulator
            } else {
                crate::platforms::ios::IosPlatform::Device
            };
            let application = crate::platforms::ios::build(app, &options, platform)?;
            println!("{}", application.display());
        }
        "ios-archive" => {
            let archive = crate::platforms::ios::archive(app, &options)?;
            println!("{}", archive.display());
        }
        "ipa" => {
            let export = export_options.context("build ipa requires --export-options <plist>")?;
            let ipa = crate::platforms::ios::export_ipa(app, &options, export)?;
            println!("{}", ipa.display());
        }
        "ios-xcframework" => {
            let sdk = crate::platforms::ios::xcframework(app, &options)?;
            println!("{}", sdk.display());
        }
        "hap" => {
            let artifact = crate::platforms::ohos::hvigor::build(
                app,
                &options,
                crate::platforms::ohos::hvigor::OhosArtifactKind::Hap,
            )?;
            println!("{}", artifact.path.display());
        }
        "ohos-app" => {
            let artifact = crate::platforms::ohos::hvigor::build(
                app,
                &options,
                crate::platforms::ohos::hvigor::OhosArtifactKind::App,
            )?;
            println!("{}", artifact.path.display());
        }
        "har" => {
            let artifact = crate::platforms::ohos::hvigor::build(
                app,
                &options,
                crate::platforms::ohos::hvigor::OhosArtifactKind::Har,
            )?;
            println!("{}", artifact.path.display());
        }
        _ => bail!(
            "Unknown build target {target}. Choose bundle, apk, appbundle, aar, macos, ios, ios-archive, ipa, ios-xcframework, hap, ohos-app, or har"
        ),
    }
    Ok(())
}
pub(crate) fn bundle_update(
    app: &App,
    options: &BuildOptions,
    target: &str,
    installed: Option<&[u8]>,
) -> Result<String> {
    let installed = installed.context(
        "The installed shell is missing its native contract. Rebuild and reinstall the app",
    )?;
    let native = plugins::watch_manifest(app, target, options.verbose)?;
    let linked = link_source(
        app,
        &app.entry_for(Some(target)),
        options,
        Some(native.linker_manifest()),
    )?;
    native.validate_update(installed, &linked)?;
    Ok(linked.code)
}

pub(crate) fn owned_exports(
    manifest: javascript::bundler::PluginManifest,
) -> Vec<(String, Vec<String>)> {
    manifest
        .exports()
        .map(|(module, names)| {
            (
                module.to_owned(),
                names.into_iter().map(str::to_owned).collect(),
            )
        })
        .collect()
}

fn compile_bundle_bytecode(
    linked: &javascript::bundler::Bundle,
    exports: &[(String, Vec<String>)],
) -> Result<javascript::session::CompiledBytecode> {
    let registry = impasto::session::ModuleRegistry::new(Vec::new());
    let names = exports
        .iter()
        .filter_map(|(module, names)| {
            let used = linked.native_use.get(module)?;
            let required = names
                .iter()
                .filter(|name| used.as_ref().is_none_or(|used| used.contains(*name)))
                .map(String::as_str)
                .collect::<Vec<_>>();
            Some((module.as_str(), required))
        })
        .collect::<Vec<_>>();
    let exports = names
        .iter()
        .map(|(module, names)| (*module, names.as_slice()))
        .collect::<Vec<_>>();
    if linked.chunks.is_empty() {
        Ok(javascript::session::compile_with_native_exports(
            &linked.code,
            "app.js",
            true,
            registry,
            &exports,
        )?)
    } else {
        let sources = std::iter::once(("app.js".to_owned(), linked.code.clone()))
            .chain(
                linked
                    .chunks
                    .iter()
                    .map(|(name, chunk)| (name.clone(), chunk.code.clone())),
            )
            .collect();
        Ok(javascript::session::compile_archive(
            "app.js", sources, registry, &exports,
        )?)
    }
}

pub(crate) fn write_bundle(
    options: &BuildOptions,
    target: Option<&str>,
    directory: &Path,
    exports: Vec<(String, Vec<String>)>,
    linked: javascript::bundler::Bundle,
    report: Option<crate::quality::size::Output<'_>>,
) -> Result<PathBuf> {
    fs::create_dir_all(directory)?;
    let esm = directory.join("app.js");
    let bytecode = directory.join("app.bin");
    let map = directory.join("app.js.map");
    let mut sizes = std::collections::BTreeMap::new();
    let output = if options.debug {
        fs::write(&esm, &linked.code)?;
        remove_file_if_exists(&bytecode)?;
        esm
    } else {
        let bytes = compile_bundle_bytecode(&linked, &exports)?;
        if report.is_some() {
            sizes.clone_from(bytes.module_sizes());
        }
        fs::write(&bytecode, &bytes)?;
        remove_file_if_exists(&esm)?;
        bytecode
    };
    if !options.debug
        && let Some(source_map) = &linked.source_map
    {
        crate::diagnostics::symbols::write(&directory.join("app.sym"), source_map, &linked.chunks)?;
    } else {
        remove_file_if_exists(&directory.join("app.sym"))?;
    }
    if let Some(source_map) = linked
        .source_map
        .as_ref()
        .filter(|_| options.debug || matches!(target, Some("android" | "ios")))
    {
        fs::write(map, source_map)?;
    } else {
        remove_file_if_exists(&map)?;
    }
    if let Some(report) = report {
        crate::quality::size::write(report, &output, &linked, &sizes)?;
    }
    Ok(output)
}

fn remove_file_if_exists(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn link_source(
    app: &App,
    entry: &Path,
    options: &BuildOptions,
    plugins: Option<javascript::bundler::PluginManifest>,
) -> Result<javascript::bundler::Bundle> {
    link_source_mode(
        &app.root,
        Some(app),
        entry,
        options,
        plugins,
        !options.debug,
    )
}

fn link_source_mode(
    root: &Path,
    app: Option<&App>,
    entry: &Path,
    options: &BuildOptions,
    plugins: Option<javascript::bundler::PluginManifest>,
    split: bool,
) -> Result<javascript::bundler::Bundle> {
    let framework = toolchain::framework()?;
    if options.verbose {
        eprintln!("impasto: Oxc + Rolldown {}", entry.display());
    }
    let link = javascript::bundler::BundleOptions {
        root: root.to_path_buf(),
        assets_dir: app.map(|app| app.assets().to_path_buf()),
        entry: entry.to_path_buf(),
        framework,
        release: !options.debug,
        split,
        hot: options.hot.is_some(),
        plugins,
        defines: app.map_or_else(
            || options.defines.clone(),
            |app| app.defines(&options.defines),
        ),
        declared_packages: app
            .filter(|app| app.enforce_dependencies)
            .map(|app| app.dependencies.clone()),
        ..Default::default()
    };
    let linked = match &options.hot {
        Some(watch) => watch.borrow_mut().bundle(link)?,
        None => javascript::bundler::bundle(link)?,
    };
    for warning in &linked.warnings {
        eprintln!("{warning}");
    }
    Ok(linked)
}

pub(crate) fn pack_defines(
    overrides: &[String],
) -> Result<std::collections::BTreeMap<String, String>> {
    let mut defines = std::collections::BTreeMap::new();
    for define in overrides {
        let (key, expression) = define
            .split_once('=')
            .context("--define expects KEY=JS_EXPR")?;
        crate::project::app::validate_define(key, expression)?;
        if defines
            .insert(key.to_owned(), expression.to_owned())
            .is_some()
        {
            bail!("Duplicate --define key {}", key);
        }
    }
    Ok(defines)
}

pub(crate) fn pack(
    project_root: &Path,
    entry: &Path,
    output: &Path,
    options: &BuildOptions,
    flavor: Option<&str>,
) -> Result<()> {
    let entry = project_root.join(entry);
    let output = project_root.join(output);
    let app = project_root
        .join("app.toml")
        .is_file()
        .then(|| App::load_flavor(project_root, flavor))
        .transpose()?;
    anyhow::ensure!(
        flavor.is_none() || app.is_some(),
        "--flavor requires app.toml"
    );
    let is_bytecode = output.extension().and_then(|ext| ext.to_str()) == Some("bin");
    let manifest = if is_bytecode {
        app.as_ref()
            .and_then(|app| app.targets.first().map(|target| (app, target.as_str())))
            .map(|(app, target)| plugins::watch_manifest(app, target, options.verbose))
            .transpose()?
            .map(|native| native.linker_manifest())
    } else {
        None
    };
    let linked = link_source_mode(
        project_root,
        app.as_ref(),
        &entry,
        options,
        manifest.clone(),
        false,
    )?;
    if let Some(parent) = output.parent().filter(|path| !path.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    if is_bytecode {
        let exports = manifest.map_or_else(Vec::new, owned_exports);
        let bytes = compile_bundle_bytecode(&linked, &exports)?;
        fs::write(&output, &bytes)?;
    } else {
        fs::write(&output, linked.code)?;
        if let Some(map) = linked.source_map {
            let mut name = output.as_os_str().to_os_string();
            name.push(".map");
            fs::write(name, map)?;
        }
    }
    Ok(())
}

pub fn apk(app: &App, options: &BuildOptions) -> Result<PlatformArtifact> {
    android(
        app,
        options,
        crate::workflow::request::AndroidArtifactKind::Apk,
        true,
        None,
    )
}

fn android(
    app: &App,
    options: &BuildOptions,
    artifact: crate::workflow::request::AndroidArtifactKind,
    local_install: bool,
    maven_repo: Option<&Path>,
) -> Result<PlatformArtifact> {
    crate::platforms::android::gradle::build_android(
        app,
        options,
        artifact,
        local_install,
        maven_repo,
    )
}

pub(crate) fn escape_xml(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('"', "&quot;")
}
pub fn macos(app: &App, options: &BuildOptions) -> Result<PlatformArtifact> {
    crate::platforms::macos::build(app, options)
}

pub fn copy_tree(from: &Path, to: &Path, skip: &[&str]) -> Result<()> {
    let root = from
        .canonicalize()
        .with_context(|| format!("Resolve {}", from.display()))?;
    copy_tree_inside(&root, &root, to, skip)
}

fn copy_tree_inside(root: &Path, from: &Path, to: &Path, skip: &[&str]) -> Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from).with_context(|| format!("Read {}", from.display()))? {
        let entry = entry?;
        if skip.iter().any(|name| entry.file_name() == *name) {
            continue;
        }
        let path = entry.path();
        let target = to.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy_tree_inside(root, &path, &target, skip)?;
            continue;
        }
        let source = if kind.is_symlink() {
            let link = fs::read_link(&path)?;
            let resolved = path
                .canonicalize()
                .with_context(|| format!("Resolve {}", path.display()))?;
            anyhow::ensure!(
                !link.is_absolute() && resolved.starts_with(root),
                "Source link must stay inside {}: {}",
                root.display(),
                path.display()
            );
            resolved
        } else {
            path
        };
        fs::copy(&source, target).with_context(|| format!("Copy {}", source.display()))?;
    }
    Ok(())
}
