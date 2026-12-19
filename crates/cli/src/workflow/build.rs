use crate::{
    plugins::{self, NativeBuild},
    project::app::App,
    project::toolchain,
};
use anyhow::{Context, Result, bail};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

pub struct BuildOptions {
    pub debug: bool,
    pub script_mode: crate::workflow::request::ScriptMode,
    pub hot: Option<std::cell::RefCell<bundler::WatchLinker>>,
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
    pub size_request: crate::quality::size::Request<'a>,
}

fn profile(options: &BuildOptions) -> &'static str {
    if options.debug { "debug" } else { "release" }
}
pub fn build(app: &App, options: BuildOptions, target: BuildTarget<'_>) -> Result<()> {
    crate::workflow::assemble::ensure_not_in_assemble("build")?;
    let BuildTarget {
        name: target,
        platform,
        ios_simulator,
        export_options,
        installed_manifest,
        size_request,
    } = target;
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
            android(app, &options, AndroidArtifact::Apk, false)?;
        }
        "aab" | "appbundle" => {
            android(app, &options, AndroidArtifact::Bundle, false)?;
        }
        "aar" => {
            android(app, &options, AndroidArtifact::Library, false)?;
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
        _ => bail!(
            "Unknown build target {target}. Choose bundle, apk, appbundle, aar, macos, ios, ios-archive, ipa, or ios-xcframework"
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

fn owned_exports(manifest: bundler::PluginManifest) -> Vec<(String, Vec<String>)> {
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

pub(crate) fn manifest_snapshot(native: Option<&NativeBuild>) -> Result<Option<Vec<u8>>> {
    native.map(NativeBuild::snapshot).transpose()
}

pub(crate) fn bundle_for_host(
    app: &App,
    options: &BuildOptions,
    target: &str,
    directory: &Path,
    native: &mut NativeBuild,
) -> Result<PathBuf> {
    let linked = link_source(
        app,
        &app.entry_for(Some(target)),
        options,
        Some(native.linker_manifest()),
    )?;
    if !options.debug {
        native.prune(app, &linked)?;
    }
    let exports = owned_exports(native.linker_manifest());
    let contract = native.snapshot_for(&linked)?;
    let output = write_bundle(options, Some(target), directory, exports, linked, None)?;
    fs::write(directory.join("plugins-manifest.json"), contract)?;
    Ok(output)
}

fn write_bundle(
    options: &BuildOptions,
    target: Option<&str>,
    directory: &Path,
    exports: Vec<(String, Vec<String>)>,
    linked: bundler::Bundle,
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
        let registry = engine::session::ModuleRegistry::new(Vec::new());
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
        let bytes = if linked.chunks.is_empty() {
            runtime_js::compile_with_native_exports(
                &linked.code,
                "app.js",
                true,
                registry,
                &exports,
            )?
        } else {
            let sources = std::iter::once(("app.js".to_owned(), linked.code.clone()))
                .chain(
                    linked
                        .chunks
                        .iter()
                        .map(|(name, chunk)| (name.clone(), chunk.code.clone())),
                )
                .collect();
            runtime_js::compile_archive("app.js", sources, registry, &exports)?
        };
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
    plugins: Option<bundler::PluginManifest>,
) -> Result<bundler::Bundle> {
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
    plugins: Option<bundler::PluginManifest>,
    split: bool,
) -> Result<bundler::Bundle> {
    let framework = toolchain::framework()?;
    if options.verbose {
        eprintln!("impasto: Oxc + Rolldown {}", entry.display());
    }
    let link = bundler::BundleOptions {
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
        None => bundler::bundle(link)?,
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
    entry: &Path,
    output: &Path,
    options: &BuildOptions,
    flavor: Option<&str>,
) -> Result<()> {
    let cwd = std::env::current_dir()?;
    let entry = cwd.join(entry);
    let app = cwd
        .join("app.toml")
        .is_file()
        .then(|| App::load_flavor(&cwd, flavor))
        .transpose()?;
    anyhow::ensure!(
        flavor.is_none() || app.is_some(),
        "--flavor requires app.toml"
    );
    let linked = link_source_mode(&cwd, app.as_ref(), &entry, options, None, false)?;
    if let Some(parent) = output.parent().filter(|path| !path.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    fs::write(output, linked.code)?;
    if let Some(map) = linked.source_map {
        let mut name = output.as_os_str().to_os_string();
        name.push(".map");
        fs::write(name, map)?;
    }
    Ok(())
}

enum AndroidArtifact {
    Apk,
    Bundle,
    Library,
}

pub fn apk(app: &App, options: &BuildOptions) -> Result<PlatformArtifact> {
    android(app, options, AndroidArtifact::Apk, true)
}

fn android(
    app: &App,
    options: &BuildOptions,
    artifact: AndroidArtifact,
    local_install: bool,
) -> Result<PlatformArtifact> {
    app.require("android")?;
    let framework = toolchain::framework()?;
    crate::project::create::scaffold(app)?;
    let step = toolchain::Step::start("Preparing Android plugins");
    let mut native = plugins::prepare(app, "android", options.verbose)?;
    step.finish();

    let step = toolchain::Step::start(format!(
        "Bundling Android application ({})",
        profile(options)
    ));
    let bundle = bundle_for_host(
        app,
        options,
        "android",
        &app.build_dir()
            .join("android/bundle")
            .join(profile(options)),
        &mut native,
    )?;
    step.finish();
    let project = app.root.join("android");
    let generated = app.generated_dir().join("android");
    let gradle_output = app.build_dir().join("android/gradle");
    let _lock = crate::platforms::ios::lock_directory(&gradle_output)?;
    let resources = generated.join("assets").join(profile(options));
    stage_assets(
        app,
        &framework,
        &resources,
        &bundle,
        "android",
        options.trace,
    )?;
    let mode = if options.debug { "Debug" } else { "Release" };
    // The wrapper pins the default. Developers can explicitly use an installed
    // Gradle to build offline after dependencies have been cached.
    let gradle = if let Some(home) = std::env::var_os("GRADLE_HOME") {
        let executable = PathBuf::from(home).join("bin/gradle");
        if !executable.is_file() {
            bail!("Missing {} in GRADLE_HOME", executable.display());
        }
        executable
    } else {
        project.join("gradlew")
    };
    let mut command = Command::new(gradle);
    command.env("IMPASTO_NATIVE_EXPORTS", native.native_exports());
    let task = match artifact {
        AndroidArtifact::Apk => ":app:assemble",
        AndroidArtifact::Bundle => ":app:bundle",
        AndroidArtifact::Library => ":impasto-host:assemble",
    };
    command
        .arg("-p")
        .arg(&project)
        .arg(format!("{task}{mode}"))
        .arg(gradle_property("impastoGeneratedDir", &generated))
        .arg(gradle_property("impastoGradleBuildDir", &gradle_output));
    if app.flavor.is_some() {
        command
            .arg(gradle_property(
                "impastoCargoTargetDir",
                &app.build_dir().join("target"),
            ))
            .arg("--project-cache-dir")
            .arg(app.build_dir().join("android/gradle-cache"));
    }
    if local_install {
        command.arg("-PimpastoLocalSigning=true");
    }
    let companion_modules = native
        .inputs()
        .projects
        .iter()
        .map(|plugin| plugin.gradle_module.as_str())
        .chain(
            crate::project::sync::android_has_generated_manifest(app, native.inputs())
                .then_some(crate::project::sync::ANDROID_PERMISSIONS_MODULE),
        )
        .collect::<Vec<_>>();
    if matches!(artifact, AndroidArtifact::Library) {
        command.arg(format!(":app:cargoImpasto{mode}"));
        for module in &companion_modules {
            command.arg(format!(":{module}:assemble{mode}"));
        }
    }
    if options.verbose {
        command.arg("--info");
    }
    let artifact_label = match artifact {
        AndroidArtifact::Apk => "APK",
        AndroidArtifact::Bundle => "App Bundle",
        AndroidArtifact::Library => "AAR",
    };
    let step = toolchain::Step::start(format!(
        "Building Android {artifact_label} with Gradle ({mode})"
    ));
    toolchain::run_verbose(command, "Build Android application", options.verbose)?;
    step.finish();
    let profile = mode.to_lowercase();
    let output = gradle_output;
    let artifacts = app.build_dir().join("android");
    let artifact = match artifact {
        AndroidArtifact::Apk => publish_android(
            &gradle_apk(&output.join("app/outputs/apk").join(&profile))?,
            &artifacts.join("apk").join(&profile),
        )?,
        AndroidArtifact::Bundle => publish_android(
            &output.join(format!("app/outputs/bundle/{profile}/app-{profile}.aab")),
            &artifacts.join("appbundle").join(&profile),
        )?,
        AndroidArtifact::Library => package_aar(
            &artifacts.join("aar"),
            &output,
            &resources,
            mode,
            &companion_modules,
        )?,
    };
    if !artifact.is_file() {
        bail!("Gradle did not produce {}", artifact.display());
    }
    println!("{}", artifact.display());
    Ok(PlatformArtifact {
        path: artifact,
        plugin_manifest: manifest_snapshot(Some(&native))?,
        script_mode: options.script_mode,
        packaged_script: Some(bundle),
    })
}

fn gradle_property(name: &str, path: &Path) -> std::ffi::OsString {
    let mut arg = std::ffi::OsString::from(format!("-P{name}="));
    arg.push(path);
    arg
}

fn publish_android(source: &Path, directory: &Path) -> Result<PathBuf> {
    fs::create_dir_all(directory)?;
    let output = directory.join(
        source
            .file_name()
            .context("The Gradle artifact has no file name")?,
    );
    let mut stage = tempfile::NamedTempFile::new_in(directory)?;
    std::io::copy(&mut fs::File::open(source)?, stage.as_file_mut())?;
    stage.persist(&output)?;
    Ok(output)
}

fn package_aar(
    directory: &Path,
    gradle: &Path,
    assets: &Path,
    mode: &str,
    modules: &[&str],
) -> Result<PathBuf> {
    let profile = mode.to_ascii_lowercase();
    let stage = tempfile::tempdir_in(gradle)?;
    let aar = stage.path().join("app.aar");
    fs::copy(
        gradle.join(format!(
            "impasto-host/outputs/aar/impasto-host-{profile}.aar"
        )),
        &aar,
    )?;
    copy_tree(assets, &stage.path().join("assets"), &[])?;
    copy_tree(
        &gradle.join(format!("app/generated/jniLibs/cargoImpasto{mode}")),
        &stage.path().join("jni"),
        &[],
    )?;
    let mut zip = Command::new("zip");
    zip.current_dir(stage.path())
        .args(["-q", "-r", "app.aar", "assets", "jni"]);
    toolchain::run(zip, "Package the Android host AAR")?;
    fs::create_dir_all(directory)?;
    let mut companions = std::collections::BTreeSet::new();
    for module in modules {
        let filename = format!("{module}-{profile}.aar");
        let source = gradle.join(module).join("outputs/aar").join(&filename);
        let companion = format!("plugin-{filename}");
        fs::copy(&source, stage.path().join(&companion))
            .with_context(|| format!("Read plugin AAR {}", source.display()))?;
        companions.insert(companion);
    }
    for filename in &companions {
        fs::rename(stage.path().join(filename), directory.join(filename))?;
    }
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if name.starts_with("plugin-")
            && name.ends_with(&format!("-{profile}.aar"))
            && !companions.contains(name)
        {
            fs::remove_file(entry.path())?;
        }
    }
    let output = directory.join(format!("app-{profile}.aar"));
    fs::rename(aar, &output)?;
    Ok(output)
}

fn gradle_apk(directory: &Path) -> Result<PathBuf> {
    #[derive(serde::Deserialize)]
    struct Metadata {
        elements: Vec<Output>,
    }
    #[derive(serde::Deserialize)]
    struct Output {
        #[serde(rename = "outputFile")]
        file: PathBuf,
    }
    let metadata = directory.join("output-metadata.json");
    let outputs: Metadata = serde_json::from_slice(&fs::read(&metadata)?)?;
    let [output] = outputs.elements.as_slice() else {
        bail!("Gradle must produce one APK. See {}", metadata.display());
    };
    if output.file.file_name() != Some(output.file.as_os_str()) {
        bail!("Invalid Gradle APK file name. See {}", metadata.display());
    }
    Ok(directory.join(&output.file))
}

pub(crate) fn escape_xml(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('"', "&quot;")
}
pub fn macos(app: &App, options: &BuildOptions) -> Result<PlatformArtifact> {
    app.require("macos")?;
    if !cfg!(target_os = "macos") {
        bail!("Building for macos requires macOS");
    }
    let framework = toolchain::framework()?;
    crate::project::create::scaffold(app)?;
    let step = toolchain::Step::start("Preparing macOS plugins");
    let mut native = plugins::prepare(app, "macos", options.verbose)?;
    step.finish();
    crate::platforms::ios::verify_runner_entitlements(
        &app.root.join("macos/Runner/Runner.entitlements"),
        &native.inputs().required_entitlements,
    )?;
    let profile = profile(options);
    let project = app.build_dir().join("macos").join(profile);
    let step = toolchain::Step::start(format!("Bundling macOS application ({profile})"));
    let bundle = bundle_for_host(app, options, "macos", &project.join("bundle"), &mut native)?;
    step.finish();
    let rust_target_dir = toolchain::target_dir(&framework.join("target"))?;
    let archive_lock =
        crate::platforms::ios::lock_directory(&rust_target_dir.join(".impasto-macos"))?;
    let (target, architecture) = match std::env::consts::ARCH {
        "aarch64" => ("aarch64-apple-darwin", "arm64"),
        "x86_64" => ("x86_64-apple-darwin", "x86_64"),
        arch => bail!("Unsupported macOS host architecture {arch}"),
    };
    let step = toolchain::Step::start(format!("Compiling macOS Rust host ({target}, {profile})"));
    let flags = crate::platforms::ios::build_rust(
        &native.workspace,
        &rust_target_dir,
        target,
        options,
        &native.package,
        "13.0",
        native.native_exports(),
    )?;
    step.finish();
    let library = project.join("libimpasto_app.a");
    fs::copy(
        rust_target_dir.join(profile).join("libimpasto_app.a"),
        &library,
    )?;
    drop(archive_lock);
    let resources = project.join("resources");
    stage_assets(app, &framework, &resources, &bundle, "macos", options.trace)?;
    let brand = crate::project::branding::macos(app, &resources)?;
    crate::project::branding::record_product_files(&resources)?;
    let configuration = if options.debug { "Debug" } else { "Release" };
    let application = project
        .join("xcode/Build/Products")
        .join(configuration)
        .join(format!("{}.app", app.name));
    crate::project::branding::clean_product(&application.join("Contents/Resources"))?;
    let settings = darwin_settings(&library, &resources, &flags)?;
    let config = app
        .generated_dir()
        .join("darwin/macos")
        .join(format!("{configuration}.xcconfig"));
    plugins::write(&config, &settings)?;
    let shell = crate::project::sync::darwin_build_project(app, "macos", &project)?;
    let mut command = Command::new("xcodebuild");
    command
        .current_dir(shell)
        .env("IMPASTO_ROOT", framework)
        .args(["-project", "Runner.xcodeproj", "-scheme", "Runner"])
        .arg("-destination")
        .arg(format!("platform=macOS,arch={architecture}"))
        .arg(format!("ARCHS={architecture}"))
        .args(["-configuration", configuration, "-derivedDataPath"])
        .arg(project.join("xcode"));
    let source_info = app.root.join("macos/Runner/Info.plist");
    let descriptions = app
        .macos
        .usage_descriptions
        .iter()
        .map(|(key, description)| (key.clone(), plist::Value::String(description.clone())));
    let info = crate::project::branding::write_info(
        &source_info,
        &project.join("Info.plist"),
        app,
        brand,
        app.macos
            .window
            .iter()
            .flat_map(window_plist_entries)
            .chain(descriptions),
    )?;
    crate::platforms::ios::verify_runner_privacy(
        info.as_deref().unwrap_or(&source_info),
        &native.inputs().usage_description_keys,
    )?;
    if let Some(generated) = info {
        let mut override_plist = std::ffi::OsString::from("INFOPLIST_FILE=");
        override_plist.push(generated);
        command.arg(override_plist);
    }
    if !options.verbose {
        command.arg("-quiet");
    }
    command.arg("build");
    let step = toolchain::Step::start(format!("Building macOS app with Xcode ({configuration})"));
    toolchain::run_verbose(command, "Build macOS application", options.verbose)?;
    step.finish();
    if !application.join("Contents/MacOS/impasto").is_file() {
        bail!("Incomplete macOS app at {}", application.display());
    }
    crate::project::branding::verify_bundle_id(
        app,
        &application.join("Contents/Info.plist"),
        &app.macos_id(),
    )?;
    println!("{}", application.display());
    Ok(PlatformArtifact {
        path: application,
        plugin_manifest: manifest_snapshot(Some(&native))?,
        script_mode: options.script_mode,
        packaged_script: Some(bundle),
    })
}

fn window_plist_entries(
    window: &crate::project::app::MacWindowConfig,
) -> impl Iterator<Item = (String, plist::Value)> {
    use plist::Value;
    [
        ("ImpastoWindowWidth", window.width.map(Value::Real)),
        ("ImpastoWindowHeight", window.height.map(Value::Real)),
        ("ImpastoWindowMinWidth", window.min_width.map(Value::Real)),
        ("ImpastoWindowMinHeight", window.min_height.map(Value::Real)),
        (
            "ImpastoWindowTitle",
            window.title.clone().map(Value::String),
        ),
        (
            "ImpastoWindowAutosaveName",
            window.autosave_name.clone().map(Value::String),
        ),
    ]
    .into_iter()
    .filter_map(|(key, value)| value.map(|value| (key.to_owned(), value)))
}

pub(crate) fn darwin_settings(library: &Path, resources: &Path, flags: &str) -> Result<String> {
    let xcconfig_path = |path: &Path| -> Result<String> {
        // xcconfig parses consecutive slashes as a comment outside a variable expansion.
        let path = path.to_str().context("Xcode build paths must be UTF-8")?;
        if path.contains(['\n', '\r', '"']) {
            bail!("Xcode build path contains unsupported characters: {path:?}");
        }
        Ok(path.to_owned())
    };
    let library = xcconfig_path(library)?;
    let resources = xcconfig_path(resources)?;
    Ok(format!(
        "IMPASTO_RESOURCES = {resources}\nOTHER_LDFLAGS = $(inherited) \"{library}\" {flags}\n"
    ))
}

pub(crate) fn stage_assets(
    app: &App,
    framework: &Path,
    resources: &Path,
    bundle: &Path,
    platform: &str,
    trace: bool,
) -> Result<()> {
    let directory = resources
        .parent()
        .context("Missing app resources directory")?;
    fs::create_dir_all(directory)?;
    let staging = tempfile::tempdir_in(directory)?;
    let stage = staging.path().join("resources");
    fs::create_dir_all(&stage)?;
    let script = bundle.file_name().context("Missing app script name")?;
    fs::copy(bundle, stage.join(script))?;
    if let Some(manifest) = bundle
        .parent()
        .map(|parent| parent.join("plugins-manifest.json"))
        && manifest.is_file()
    {
        fs::copy(manifest, stage.join("plugins-manifest.json"))?;
    }
    if bundle
        .extension()
        .is_some_and(|extension| extension == "js")
    {
        let map = bundle.with_extension("js.map");
        if map.is_file() {
            fs::copy(&map, stage.join("app.js.map"))?;
        }
    }
    fs::write(stage.join("app.modules"), app.modules(platform)?)?;
    let asset_directory = if platform == "android" {
        "images"
    } else {
        "assets"
    };
    fs::create_dir(stage.join(asset_directory))?;
    if app.assets().exists() || app.explicit_assets {
        let assets = app
            .assets()
            .canonicalize()
            .with_context(|| format!("Read app assets directory {}", app.assets().display()))?;
        anyhow::ensure!(
            !stage.canonicalize()?.starts_with(&assets),
            "The app assets directory cannot contain the build resources directory: {}",
            assets.display()
        );
        copy_tree(&assets, &stage.join(asset_directory), &[".DS_Store"])
            .with_context(|| format!("Copy app assets directory {}", assets.display()))?;
    }
    for notice in ["LICENSE", "NOTICE"] {
        fs::copy(framework.join(notice), stage.join(notice))?;
    }
    if platform == "android" {
        fs::create_dir(stage.join("fonts"))?;
        for file in ["Sans.ttf", "NOTICE"] {
            fs::copy(
                framework.join("crates/raster/assets/fonts").join(file),
                stage.join("fonts").join(file),
            )?;
        }
        if trace {
            fs::write(stage.join("app.trace"), "1")?;
        }
    }
    let previous = staging.path().join("previous");
    if resources.exists() {
        fs::rename(resources, &previous)?;
    }
    if let Err(error) = fs::rename(stage, resources) {
        if previous.exists() {
            fs::rename(previous, resources).context("Restore previous app resources")?;
        }
        return Err(error.into());
    }
    Ok(())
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
