//! Hidden `impasto assemble` command executed by Gradle, Xcode, and build workflows.

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::Args;

use crate::plugins::descriptors::DescriptorSnapshot;
use crate::plugins::graph::{ResolvedGraph, TargetPlatform};
use crate::plugins::select::{NativeUsage, SelectionInput, SelectionResult, select};
use crate::plugins::{BuildIdentity, SCRIPT_ABI};
use crate::project::app::App;
use crate::project::sdk::{self, ResolvedSdk, SdkOrigin};
use crate::project::toolchain;
use crate::workflow::assembly::{self, AssemblyPayload, AssemblyRef};
use crate::workflow::plan::{
    self, BuildMode, ConfigurationPlan, PlanLease, compute_configuration_digest, sdk_fingerprint,
    write_bytes_atomic, write_json_atomic,
};
use crate::workflow::request::{
    AndroidInvocation, CONTRACT_SCHEMA_VERSION, FrameworkOutputs, IosInvocation, LocalBinding,
    MacosInvocation, NativeInvocation, NativeTarget, OutputLayout, PlanRefPath, ProducedFile,
    ScriptMode,
};
use crate::workflow::telemetry::{BuildTelemetry, TelemetryRecorder};

/// Environment variable set while `impasto assemble` executes to prevent recursive calls.
pub(crate) const IMPASTO_IN_ASSEMBLE_ENV: &str = "IMPASTO_IN_ASSEMBLE";

/// Reject recursive invocations of top-level build/sync commands from inside `assemble`.
pub(crate) fn ensure_not_in_assemble(command: &str) -> Result<()> {
    if env::var_os(IMPASTO_IN_ASSEMBLE_ENV).is_some_and(|val| !val.is_empty() && val != "0") {
        bail!(
            "Refusing to run `impasto {command}` recursively inside `impasto assemble` ({IMPASTO_IN_ASSEMBLE_ENV} is set)"
        );
    }
    Ok(())
}

/// Structured error returned when an immutable `ConfigurationPlan` no longer matches
/// the current bundle's native usage or configuration digest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanStaleError {
    pub plan_id: String,
    pub platform: TargetPlatform,
    pub mode: BuildMode,
    pub flavor: Option<String>,
    pub expected_digest: String,
    pub actual_digest: String,
    pub command: String,
}

impl PlanStaleError {
    pub fn remediation_command(
        platform: TargetPlatform,
        mode: BuildMode,
        flavor: Option<&str>,
    ) -> String {
        let mut parts = vec!["impasto", "sync"];
        if mode == BuildMode::Release {
            parts.push("--release");
        }
        parts.push("--platform");
        parts.push(platform.as_str());
        let mut cmd = parts.join(" ");
        if let Some(flavor) = flavor {
            cmd.push_str(" --flavor ");
            cmd.push_str(flavor);
        }
        cmd
    }
}

impl fmt::Display for PlanStaleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Configuration plan {} is stale (expected digest {}, got {}). Run `{}` to refresh it.",
            self.plan_id,
            &self.expected_digest[..self.expected_digest.len().min(12)],
            &self.actual_digest[..self.actual_digest.len().min(12)],
            self.command
        )
    }
}

impl std::error::Error for PlanStaleError {}

/// Command-line arguments for the hidden `impasto assemble` subcommand.
#[derive(Debug, Args)]
pub struct AssembleArgs {
    /// Path to a published plan directory, `plan.json`, or view pointer JSON.
    #[arg(long)]
    pub plan: PathBuf,
    /// Target platform (`android`, `ios`, or `macos`).
    #[arg(long)]
    pub platform: String,
    /// Configuration mode (`debug` or `release`).
    #[arg(long)]
    pub mode: String,
    /// Optional script compilation mode (`development`, `debug`, or `release`).
    #[arg(long)]
    pub script_mode: Option<String>,
    /// Android variant name (e.g. `debug` or `release`).
    #[arg(long)]
    pub variant: Option<String>,
    /// Optional app flavor name.
    #[arg(long)]
    pub flavor: Option<String>,
    /// Comma-separated Android ABIs (e.g. `arm64-v8a,x86_64`).
    #[arg(long, value_delimiter = ',')]
    pub abis: Vec<String>,
    /// Darwin SDK name (e.g. `iphoneos`, `iphonesimulator`, `macosx`).
    #[arg(long)]
    pub darwin_sdk: Option<String>,
    /// Comma-separated Darwin architectures (e.g. `arm64,x86_64`).
    #[arg(long, value_delimiter = ',')]
    pub archs: Vec<String>,
    /// Minimum OS version (e.g. `26`, `15.0`, `13.0`).
    #[arg(long)]
    pub min_os: Option<String>,
    /// Optional Android SDK directory override.
    #[arg(long)]
    pub android_sdk: Option<PathBuf>,
    /// Optional Android NDK directory override.
    #[arg(long)]
    pub android_ndk: Option<PathBuf>,
    /// Output directory where assets/resources, symbols, and `framework-outputs.json` are staged.
    #[arg(long)]
    pub output: PathBuf,
    /// Optional Make-style depfile path.
    #[arg(long)]
    pub depfile: Option<PathBuf>,
    /// Optional sorted newline-separated inputs manifest path.
    #[arg(long)]
    pub inputs_file: Option<PathBuf>,
    /// Optional sorted newline-separated outputs manifest path.
    #[arg(long)]
    pub outputs_file: Option<PathBuf>,
    /// Optional JSON file path for timing breakdown metrics.
    #[arg(long)]
    pub perf_json: Option<PathBuf>,
    /// Repeatable `KEY=JS_EXPR` define override.
    #[arg(long = "define", value_name = "KEY=JS_EXPR")]
    pub defines: Vec<String>,
    /// Emit `app.trace` marker in staged Android assets.
    #[arg(long)]
    pub trace: bool,
    /// Stream verbose diagnostics.
    #[arg(long)]
    pub verbose: bool,
    /// Skip native Rust library compilation (bundle/select/stage scripts & assets only).
    #[arg(long)]
    pub skip_native: bool,
}

/// Entry point invoked from `Command::Assemble`.
pub fn run_cli(args: AssembleArgs) -> Result<FrameworkOutputs> {
    let platform = TargetPlatform::parse(&args.platform)?;
    let mode = parse_build_mode(&args.mode)?;
    let script_mode = match args.script_mode.as_deref() {
        Some(raw) => parse_script_mode(raw)?,
        None => mode.default_script_mode(),
    };
    let defines = crate::workflow::build::pack_defines(&args.defines)?;
    let target = match platform {
        TargetPlatform::Android => NativeTarget::Android(AndroidInvocation {
            variant: args.variant.unwrap_or_else(|| mode.as_str().to_owned()),
            build_type: mode.as_str().to_owned(),
            abis: args.abis,
            min_sdk: args
                .min_os
                .as_deref()
                .and_then(|s| s.parse::<u32>().ok())
                .unwrap_or(26),
            compile_sdk: 35,
            ndk_dir: args.android_ndk,
        }),
        TargetPlatform::Ios => NativeTarget::Ios(IosInvocation {
            configuration: darwin_configuration(mode).to_owned(),
            sdk_name: args.darwin_sdk.unwrap_or_else(|| "iphoneos".to_owned()),
            archs: if args.archs.is_empty() {
                vec!["arm64".to_owned()]
            } else {
                args.archs
            },
            min_ios: args.min_os.unwrap_or_else(|| "15.0".to_owned()),
        }),
        TargetPlatform::Macos => NativeTarget::Macos(MacosInvocation {
            configuration: darwin_configuration(mode).to_owned(),
            archs: if args.archs.is_empty() {
                vec![default_macos_arch().to_owned()]
            } else {
                args.archs
            },
            min_macos: args.min_os.unwrap_or_else(|| "13.0".to_owned()),
        }),
        TargetPlatform::Ohos => {
            bail!("Use `impasto build hap` to assemble HarmonyOS NEXT targets")
        }
    };

    let assets_subdir = if platform == TargetPlatform::Android {
        "assets"
    } else {
        "resources"
    };
    let output_layout = OutputLayout {
        assets_dir: args.output.join(assets_subdir),
        jni_libs_dir: (platform == TargetPlatform::Android).then(|| args.output.join("jniLibs")),
        link_dir: matches!(platform, TargetPlatform::Ios | TargetPlatform::Macos)
            .then(|| args.output.join("link")),
        contract_path: args.output.join("framework-outputs.json"),
        depfile_path: args.depfile.clone(),
        symbols_dir: Some(args.output.join("symbols")),
    };

    let invocation = NativeInvocation {
        plan: PlanRefPath {
            plan_id: String::new(),
            path: args.plan,
            plan_digest: String::new(),
        },
        script_mode,
        target,
        output: output_layout,
        trace: args.trace,
        verbose: args.verbose,
    };

    let (outputs, telemetry, inputs, output_files) = assemble_inner(
        &invocation,
        &defines,
        args.skip_native,
        args.flavor.as_deref(),
    )?;

    if let Some(inputs_path) = &args.inputs_file {
        write_list_if_changed(inputs_path, &inputs)?;
    }
    if let Some(outputs_path) = &args.outputs_file {
        write_list_if_changed(outputs_path, &output_files)?;
    }
    if let Some(perf_path) = &args.perf_json {
        write_json_atomic(perf_path, &telemetry)?;
    }
    Ok(outputs)
}

/// Assemble script, assets, selection contract, and optional native outputs against
/// an already-published immutable `ConfigurationPlan` without mutating it.
#[allow(dead_code, reason = "called directly by Rust workflow orchestrators")]
pub fn assemble(
    invocation: &NativeInvocation,
    defines: &BTreeMap<String, String>,
    skip_native: bool,
) -> Result<FrameworkOutputs> {
    let (outputs, _telemetry, _inputs, _output_files) =
        assemble_inner(invocation, defines, skip_native, None)?;
    Ok(outputs)
}

#[allow(
    clippy::too_many_arguments,
    reason = "explicit inputs keep Darwin direct assemble invocation auditable"
)]
pub(crate) fn assemble_darwin_direct(
    plan_ref: &plan::PlanRef,
    platform: crate::platforms::darwin::DarwinPlatform,
    mode: BuildMode,
    script_mode: ScriptMode,
    target: &crate::platforms::darwin::DarwinTarget,
    build_out: &Path,
    defines: &BTreeMap<String, String>,
    trace: bool,
    verbose: bool,
) -> Result<FrameworkOutputs> {
    let configuration = darwin_configuration(mode).to_owned();
    let native_target = match platform {
        crate::platforms::darwin::DarwinPlatform::Ios => NativeTarget::Ios(IosInvocation {
            configuration,
            sdk_name: target.sdk.as_str().to_owned(),
            archs: target.archs.clone(),
            min_ios: target.min_os.clone(),
        }),
        crate::platforms::darwin::DarwinPlatform::Macos => NativeTarget::Macos(MacosInvocation {
            configuration,
            archs: target.archs.clone(),
            min_macos: target.min_os.clone(),
        }),
    };
    let invocation = NativeInvocation {
        plan: plan_ref.to_contract(),
        script_mode,
        target: native_target,
        output: OutputLayout {
            assets_dir: build_out.join("resources"),
            jni_libs_dir: None,
            link_dir: Some(build_out.join("link")),
            contract_path: build_out.join("framework-outputs.json"),
            depfile_path: Some(build_out.join("impasto.d")),
            symbols_dir: Some(build_out.join("symbols")),
        },
        trace,
        verbose,
    };
    assemble(&invocation, defines, false)
}

fn assemble_inner(
    invocation: &NativeInvocation,
    defines: &BTreeMap<String, String>,
    skip_native: bool,
    requested_flavor: Option<&str>,
) -> Result<(
    FrameworkOutputs,
    BuildTelemetry,
    BTreeSet<PathBuf>,
    BTreeSet<PathBuf>,
)> {
    let invocation_platform = target_platform(&invocation.target);
    let mut telemetry =
        TelemetryRecorder::new(invocation_platform.as_str(), invocation.script_mode);

    telemetry.start_stage("open_plan");
    let lease = plan::open_plan(&invocation.plan.path)?;
    let plan = lease.load_plan()?;
    telemetry.set_plan_id(&plan.plan_id);
    let impasto_dir = plan::locate_impasto_dir(lease.plan_dir())?;
    let sdk = resolve_sdk()?;
    let fingerprint = sdk_fingerprint(&sdk);
    let binding = load_local_binding(&impasto_dir)?;
    let app_root = validate_binding_and_plan(
        &plan,
        binding.as_ref(),
        invocation_platform,
        requested_flavor,
        &fingerprint,
        &impasto_dir,
    )?;
    let app = App::load_flavor(&app_root, plan.flavor.as_deref())?;
    let graph = lease.load_graph()?;
    let descriptors = lease.load_descriptors()?;
    telemetry.finish_stage(false, None);

    // Bundle using the requested script mode.
    telemetry.start_stage("link_bundle");
    let (release, split, hot) = script_mode_bundle_flags(invocation.script_mode);
    let linker_manifest = linker_manifest_from(&graph, &descriptors);
    let entry = app.entry_for(Some(plan.platform.as_str()));
    let bundle_options = javascript::bundler::BundleOptions {
        root: app.root.clone(),
        assets_dir: Some(app.assets().to_path_buf()),
        entry: entry.clone(),
        framework: sdk.framework.clone(),
        release,
        split,
        hot,
        plugins: Some(linker_manifest.clone()),
        defines: app.defines(defines),
        declared_packages: app.enforce_dependencies.then(|| app.dependencies.clone()),
        ..Default::default()
    };
    let linked = javascript::bundler::bundle(bundle_options)?;
    for warning in &linked.warnings {
        eprintln!("{warning}");
    }
    telemetry.finish_stage(false, None);

    // Pure selection + configuration digest drift check.
    telemetry.start_stage("select_and_verify");
    let usage = NativeUsage::from_bundle(&linked);
    let selection_input = match invocation.script_mode {
        ScriptMode::Development | ScriptMode::Debug => SelectionInput::Debug,
        ScriptMode::Release => SelectionInput::Release(&usage),
    };
    let selection = select(
        &graph,
        &descriptors,
        &app.android.permissions,
        selection_input,
    )?;
    let merged_defines = app.defines(defines);
    let build_identity = BuildIdentity::for_app(&app, plan.platform.as_str());
    let entry_relative = entry
        .strip_prefix(&app.root)
        .unwrap_or(&entry)
        .to_string_lossy()
        .replace('\\', "/");
    let fresh_digest = compute_configuration_digest(
        &fingerprint,
        &graph.graph_digest,
        plan.platform,
        plan.mode,
        plan.flavor.as_deref(),
        &entry_relative,
        &merged_defines,
        build_identity.as_ref(),
        &selection,
    );
    if fresh_digest != plan.configuration_digest {
        return Err(PlanStaleError {
            plan_id: plan.plan_id.clone(),
            platform: plan.platform,
            mode: plan.mode,
            flavor: plan.flavor.clone(),
            expected_digest: plan.configuration_digest.clone(),
            actual_digest: fresh_digest,
            command: PlanStaleError::remediation_command(
                plan.platform,
                plan.mode,
                plan.flavor.as_deref(),
            ),
        }
        .into());
    }
    telemetry.finish_stage(false, None);

    // Compile script / bytecode / symbols / source map and publish immutable AssemblyPlan.
    telemetry.start_stage("publish_assembly");
    let payload = compile_bundle_payload(
        invocation.script_mode,
        plan.platform,
        &plan,
        &selection,
        &linked,
        &linker_manifest,
    )?;
    let asm_ref = assembly::publish_assembly(
        &app,
        &plan.plan_id,
        &plan.configuration_digest,
        plan.platform,
        plan.flavor.as_deref(),
        invocation.script_mode,
        selection,
        payload,
    )?;
    telemetry.set_assembly_id(&asm_ref.assembly_id);
    let assembly_invalidation = (!asm_ref.cache_hit).then(|| "assembly_changed".to_owned());
    telemetry.finish_stage(asm_ref.cache_hit, assembly_invalidation);

    // Optional native build hook (passes IMPASTO_EXPORTS_JSON_PATH + IMPASTO_NATIVE_EXPORTS).
    telemetry.start_stage("compile_native");
    let (native_libs, linker_flags) = if skip_native {
        (Vec::new(), Vec::new())
    } else {
        build_native_hook(invocation, &lease, &asm_ref, &sdk, &app, &plan)?
    };
    telemetry.finish_stage(false, skip_native.then(|| "skip_native".to_owned()));

    // Atomically stage assets/resources + symbols + depfile + framework-outputs.json last.
    telemetry.start_stage("stage_outputs");
    let mut dep_inputs = linked.inputs;
    dep_inputs.insert(app.root.join("app.toml"));
    dep_inputs.insert(lease.plan_dir().join("plan.json"));
    dep_inputs.insert(asm_ref.exports_json_path.clone());
    if let Some(lock) = Some(app.root.join("impasto.lock")).filter(|p| p.is_file()) {
        dep_inputs.insert(lock);
    }

    let (outputs, mut produced_paths) = stage_outputs(
        &app,
        &sdk.framework,
        invocation,
        &plan,
        &asm_ref,
        native_libs,
        linker_flags,
    )?;

    if let Some(depfile_path) = &invocation.output.depfile_path {
        write_depfile(depfile_path, &invocation.output.contract_path, &dep_inputs)?;
        produced_paths.insert(depfile_path.clone());
    }

    // Write framework-outputs.json LAST as atomic commit marker.
    write_json_atomic(&invocation.output.contract_path, &outputs)?;
    produced_paths.insert(invocation.output.contract_path.clone());
    telemetry.finish_stage(false, None);

    Ok((outputs, telemetry.finalize(), dep_inputs, produced_paths))
}

fn validate_binding_and_plan(
    plan: &ConfigurationPlan,
    binding: Option<&LocalBinding>,
    invocation_platform: TargetPlatform,
    requested_flavor: Option<&str>,
    sdk_fingerprint: &str,
    impasto_dir: &Path,
) -> Result<PathBuf> {
    if plan.platform != invocation_platform {
        bail!(
            "Configuration plan {} targets {}, not {}",
            plan.plan_id,
            plan.platform,
            invocation_platform
        );
    }
    if let Some(flavor) = requested_flavor
        && plan.flavor.as_deref() != Some(flavor)
    {
        bail!(
            "Configuration plan {} is for flavor {:?}, not {:?}",
            plan.plan_id,
            plan.flavor,
            flavor
        );
    }
    if plan.sdk_fingerprint != sdk_fingerprint {
        let cmd =
            PlanStaleError::remediation_command(plan.platform, plan.mode, plan.flavor.as_deref());
        bail!(
            "Configuration plan {} was built with a different Impasto SDK fingerprint. Run `{cmd}` to refresh it.",
            plan.plan_id
        );
    }
    if let Some(binding) = binding {
        if binding.schema_version != CONTRACT_SCHEMA_VERSION {
            bail!(
                "Unsupported local-binding.json schemaVersion {} (expected {CONTRACT_SCHEMA_VERSION})",
                binding.schema_version
            );
        }
        return Ok(binding.app_root.clone());
    }
    let app_root = impasto_dir
        .parent()
        .context("Cannot determine app root from .impasto directory")?
        .to_path_buf();
    Ok(app_root)
}

fn load_local_binding(impasto_dir: &Path) -> Result<Option<LocalBinding>> {
    let path = impasto_dir.join("local-binding.json");
    if !path.is_file() {
        return Ok(None);
    }
    let bytes = fs::read(&path).with_context(|| format!("Read {}", path.display()))?;
    let binding: LocalBinding =
        serde_json::from_slice(&bytes).with_context(|| format!("Parse {}", path.display()))?;
    Ok(Some(binding))
}

fn resolve_sdk() -> Result<ResolvedSdk> {
    if let Some(existing) = sdk::locate_existing() {
        return Ok(existing);
    }
    Ok(ResolvedSdk {
        framework: toolchain::framework()?,
        tools: None,
        origin: SdkOrigin::Checkout,
    })
}

fn script_mode_bundle_flags(mode: ScriptMode) -> (bool, bool, bool) {
    match mode {
        ScriptMode::Development => (false, false, true),
        ScriptMode::Debug => (false, false, false),
        ScriptMode::Release => (true, true, false),
    }
}

fn linker_manifest_from(
    graph: &ResolvedGraph,
    descriptors: &DescriptorSnapshot,
) -> javascript::bundler::PluginManifest {
    javascript::bundler::PluginManifest::new(
        graph.target.as_str().to_owned(),
        graph.js_entries.clone(),
        graph.disabled_entries.clone(),
        descriptors
            .modules
            .iter()
            .map(|module| (module.specifier.clone(), module.exports.clone())),
    )
}

fn compile_bundle_payload(
    script_mode: ScriptMode,
    platform: TargetPlatform,
    plan: &ConfigurationPlan,
    selection: &SelectionResult,
    linked: &javascript::bundler::Bundle,
    manifest: &javascript::bundler::PluginManifest,
) -> Result<AssemblyPayload> {
    let is_release = script_mode == ScriptMode::Release;
    let (script_filename, script_bytes) = if is_release {
        let exports_owned = manifest
            .exports()
            .map(|(module, names)| {
                (
                    module.to_owned(),
                    names.into_iter().map(str::to_owned).collect::<Vec<_>>(),
                )
            })
            .collect::<Vec<_>>();
        let filtered = exports_owned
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
        let refs = filtered
            .iter()
            .map(|(module, names)| (*module, names.as_slice()))
            .collect::<Vec<_>>();
        let registry = impasto::session::ModuleRegistry::new(Vec::new());
        let bytes = if linked.chunks.is_empty() {
            javascript::session::compile_with_native_exports(
                &linked.code,
                "app.js",
                true,
                registry,
                &refs,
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
            javascript::session::compile_archive("app.js", sources, registry, &refs)?
        };
        ("app.bin".to_owned(), bytes.as_ref().to_vec())
    } else {
        ("app.js".to_owned(), linked.code.as_bytes().to_vec())
    };

    let symbols_bytes = if is_release && let Some(source_map) = &linked.source_map {
        let tmp = tempfile::NamedTempFile::new()?;
        crate::diagnostics::symbols::write(tmp.path(), source_map, &linked.chunks)?;
        Some(fs::read(tmp.path())?)
    } else {
        None
    };

    let include_map =
        !is_release || matches!(platform, TargetPlatform::Android | TargetPlatform::Ios);
    let source_map_bytes = linked
        .source_map
        .as_ref()
        .filter(|_| include_map)
        .map(|map| map.as_bytes().to_vec());

    let installed_contract_bytes = build_installed_contract(plan, selection, linked)?;

    Ok(AssemblyPayload {
        script_filename,
        script_bytes,
        symbols_bytes,
        source_map_bytes,
        extra_chunks: Vec::new(),
        installed_contract_bytes,
        inputs: linked.inputs.iter().cloned().collect(),
    })
}

fn build_installed_contract(
    plan: &ConfigurationPlan,
    selection: &SelectionResult,
    linked: &javascript::bundler::Bundle,
) -> Result<Vec<u8>> {
    let mut chunks = BTreeMap::from([("app.js", &linked.entry_native_use)]);
    chunks.extend(
        linked
            .chunks
            .iter()
            .map(|(name, chunk)| (name.as_str(), &chunk.native_use)),
    );
    let modules = selection
        .retained_modules
        .iter()
        .map(|module| {
            serde_json::json!({
                "specifier": module.specifier,
                "exportAbi": module.export_abi,
            })
        })
        .collect::<Vec<_>>();
    let mut contract = serde_json::json!({
        "schemaVersion": CONTRACT_SCHEMA_VERSION,
        "scriptAbi": SCRIPT_ABI,
        "platform": plan.platform.as_str(),
        "androidPermissions": selection.android_permissions.keys().collect::<Vec<_>>(),
        "modules": modules,
        "nativeUseByChunk": chunks,
    });
    if let Some(identity) = &plan.build_identity {
        contract["buildIdentity"] = serde_json::to_value(identity)?;
    }
    Ok(serde_json::to_vec_pretty(&contract)?)
}

fn build_native_hook(
    invocation: &NativeInvocation,
    lease: &PlanLease,
    asm_ref: &AssemblyRef,
    sdk: &ResolvedSdk,
    app: &App,
    plan: &ConfigurationPlan,
) -> Result<(Vec<ProducedFile>, Vec<String>)> {
    match &invocation.target {
        NativeTarget::Android(android) => {
            let jni_libs_dir = invocation
                .output
                .jni_libs_dir
                .as_deref()
                .context("Missing jniLibs output directory for Android assemble")?;
            let abis = if !android.abis.is_empty() {
                android.abis.clone()
            } else if !app.android.abis.is_empty() {
                app.android.abis.clone()
            } else {
                vec!["arm64-v8a".to_owned(), "x86_64".to_owned()]
            };
            let target_dir = toolchain::target_dir(&app.build_dir().join("target"))?;
            let spec = crate::platforms::android::cargo::AndroidCargoSpec {
                manifest_path: lease.plan_dir().join("cargo/Cargo.toml"),
                package_name: "impasto-app-android".to_owned(),
                target_dir,
                release: android.build_type == "release" || plan.mode == BuildMode::Release,
                min_sdk: android.min_sdk,
                abis,
                ndk_dir: android.ndk_dir.clone(),
                exports_json_path: asm_ref.exports_json_path.clone(),
                native_exports_env: asm_ref.native_exports_env.clone(),
                verbose: invocation.verbose,
            };
            let produced =
                crate::platforms::android::cargo::compile_android_jni_libs(&spec, jni_libs_dir)?;
            Ok((produced, Vec::new()))
        }
        NativeTarget::Macos(macos) => {
            let target_dir = toolchain::target_dir(&sdk.framework.join("target"))?;
            let link_dir = invocation
                .output
                .link_dir
                .as_deref()
                .context("Missing link output directory for macOS assemble")?;
            let is_debug = invocation.script_mode != ScriptMode::Release;
            let req = crate::platforms::darwin::cargo::DarwinRustRequest {
                workspace: lease.plan_dir().join("cargo"),
                target_dir,
                target: crate::platforms::darwin::DarwinTarget {
                    sdk: crate::platforms::darwin::DarwinSdk::MacOs,
                    archs: macos.archs.clone(),
                    min_os: macos.min_macos.clone(),
                },
                package: "impasto-app-macos".to_owned(),
                debug: is_debug,
                verbose: invocation.verbose,
                native_exports: asm_ref.native_exports_env.clone(),
                exports_json_path: Some(asm_ref.exports_json_path.clone()),
            };
            let output = crate::platforms::darwin::cargo::compile_static_lib(&req, link_dir)?;
            let produced = produced_file(&output.static_lib, "staticlib")?;
            Ok((vec![produced], output.linker_flags))
        }
        NativeTarget::Ios(ios) => {
            let target_dir = toolchain::target_dir(&sdk.framework.join("target"))?;
            let link_dir = invocation
                .output
                .link_dir
                .as_deref()
                .context("Missing link output directory for iOS assemble")?;
            let is_debug = invocation.script_mode != ScriptMode::Release;
            let darwin_sdk = crate::platforms::darwin::DarwinSdk::parse(&ios.sdk_name)?;
            let req = crate::platforms::darwin::cargo::DarwinRustRequest {
                workspace: lease.plan_dir().join("cargo"),
                target_dir,
                target: crate::platforms::darwin::DarwinTarget {
                    sdk: darwin_sdk,
                    archs: ios.archs.clone(),
                    min_os: ios.min_ios.clone(),
                },
                package: "impasto-app-ios".to_owned(),
                debug: is_debug,
                verbose: invocation.verbose,
                native_exports: asm_ref.native_exports_env.clone(),
                exports_json_path: Some(asm_ref.exports_json_path.clone()),
            };
            let output = crate::platforms::darwin::cargo::compile_static_lib(&req, link_dir)?;
            let produced = produced_file(&output.static_lib, "staticlib")?;
            Ok((vec![produced], output.linker_flags))
        }
    }
}

fn stage_outputs(
    app: &App,
    framework: &Path,
    invocation: &NativeInvocation,
    plan: &ConfigurationPlan,
    asm_ref: &AssemblyRef,
    native_libs: Vec<ProducedFile>,
    linker_flags: Vec<String>,
) -> Result<(FrameworkOutputs, BTreeSet<PathBuf>)> {
    let assets_dir = &invocation.output.assets_dir;
    let output_root = assets_dir
        .parent()
        .context("Output assets directory has no parent")?;
    fs::create_dir_all(output_root)?;

    let staging = tempfile::tempdir_in(output_root)?;
    let stage_assets = staging.path().join("assets");
    fs::create_dir_all(&stage_assets)?;

    let script_name = asm_ref
        .script_path
        .file_name()
        .context("Assembly script path has no file name")?;
    let staged_script_path = stage_assets.join(script_name);
    fs::copy(&asm_ref.script_path, &staged_script_path)?;

    let staged_manifest_path = stage_assets.join("plugins-manifest.json");
    fs::copy(&asm_ref.installed_contract_path, &staged_manifest_path)?;

    let bundle_map = asm_ref.path.join("bundle/app.js.map");
    let has_map = bundle_map.is_file();
    if has_map {
        fs::copy(&bundle_map, stage_assets.join("app.js.map"))?;
    }

    fs::write(
        stage_assets.join("app.modules"),
        app.modules(plan.platform.as_str())?,
    )?;

    let app_asset_subdir = if plan.platform == TargetPlatform::Android {
        "images"
    } else {
        "assets"
    };
    fs::create_dir_all(stage_assets.join(app_asset_subdir))?;
    if app.assets().exists() || app.explicit_assets {
        let source_assets = app
            .assets()
            .canonicalize()
            .with_context(|| format!("Read app assets directory {}", app.assets().display()))?;
        crate::workflow::build::copy_tree(
            &source_assets,
            &stage_assets.join(app_asset_subdir),
            &[".DS_Store"],
        )?;
    }

    for notice in ["LICENSE", "NOTICE"] {
        let src = framework.join(notice);
        if src.is_file() {
            fs::copy(src, stage_assets.join(notice))?;
        }
    }

    if plan.platform == TargetPlatform::Android {
        fs::create_dir_all(stage_assets.join("fonts"))?;
        for file in ["Sans.ttf", "NOTICE"] {
            let src = framework.join("crates/engine/assets/fonts").join(file);
            if src.is_file() {
                fs::copy(src, stage_assets.join("fonts").join(file))?;
            }
        }
        if invocation.trace {
            fs::write(stage_assets.join("app.trace"), "1")?;
        }
    }

    swap_directory_atomic(staging.path(), &stage_assets, assets_dir)?;

    let mut files = Vec::new();
    let mut produced_paths = BTreeSet::new();

    let final_script = assets_dir.join(script_name);
    files.push(produced_file(&final_script, "script")?);
    produced_paths.insert(final_script.clone());

    let final_manifest = assets_dir.join("plugins-manifest.json");
    files.push(produced_file(&final_manifest, "installed-contract")?);
    produced_paths.insert(final_manifest.clone());

    if has_map {
        let final_map = assets_dir.join("app.js.map");
        files.push(produced_file(&final_map, "source-map")?);
        produced_paths.insert(final_map);
    }

    let bundle_sym = asm_ref.path.join("bundle/app.sym");
    if bundle_sym.is_file()
        && let Some(symbols_dir) = &invocation.output.symbols_dir
    {
        fs::create_dir_all(symbols_dir)?;
        let final_sym = symbols_dir.join("app.sym");
        write_bytes_atomic(&final_sym, &fs::read(&bundle_sym)?)?;
        files.push(produced_file(&final_sym, "symbols")?);
        produced_paths.insert(final_sym);
    }

    for lib in &native_libs {
        produced_paths.insert(lib.path.clone());
    }

    let outputs = FrameworkOutputs {
        schema_version: CONTRACT_SCHEMA_VERSION,
        plan_id: plan.plan_id.clone(),
        script_mode: invocation.script_mode,
        target: plan.platform,
        packaged_script: final_script,
        installed_contract: final_manifest,
        assets_dir: assets_dir.clone(),
        native_libs,
        linker_flags,
        depfile: invocation.output.depfile_path.clone(),
        files,
    };
    Ok((outputs, produced_paths))
}

fn swap_directory_atomic(staging_parent: &Path, staged: &Path, target: &Path) -> Result<()> {
    let previous = staging_parent.join("previous");
    if target.exists() {
        fs::rename(target, &previous)?;
    }
    if let Err(error) = fs::rename(staged, target) {
        if previous.exists() {
            let _ = fs::rename(&previous, target);
        }
        return Err(error).with_context(|| format!("Stage outputs into {}", target.display()));
    }
    Ok(())
}

fn produced_file(path: &Path, role: &str) -> Result<ProducedFile> {
    let bytes = fs::read(path).with_context(|| format!("Read produced file {}", path.display()))?;
    let size_bytes = bytes.len() as u64;
    let sha256 = plan::sha256_hex(&bytes);
    Ok(ProducedFile {
        path: path.to_path_buf(),
        role: role.to_owned(),
        sha256,
        size_bytes,
    })
}

fn write_depfile(depfile: &Path, target: &Path, deps: &BTreeSet<PathBuf>) -> Result<()> {
    let mut content = format!("{}:", escape_depfile_path(target));
    for dep in deps {
        content.push(' ');
        content.push_str(&escape_depfile_path(dep));
    }
    content.push('\n');
    write_bytes_atomic(depfile, content.as_bytes())
}

fn escape_depfile_path(path: &Path) -> String {
    path.to_string_lossy()
        .replace('\\', "\\\\")
        .replace(' ', "\\ ")
        .replace('#', "\\#")
}

fn write_list_if_changed(path: &Path, items: &BTreeSet<PathBuf>) -> Result<()> {
    let mut content = String::new();
    for item in items {
        content.push_str(&item.to_string_lossy());
        content.push('\n');
    }
    if fs::read(path).is_ok_and(|existing| existing == content.as_bytes()) {
        return Ok(());
    }
    write_bytes_atomic(path, content.as_bytes())
}

fn parse_build_mode(raw: &str) -> Result<BuildMode> {
    match raw {
        "debug" => Ok(BuildMode::Debug),
        "release" => Ok(BuildMode::Release),
        _ => bail!("Unknown build mode {raw:?}; expected debug or release"),
    }
}

fn parse_script_mode(raw: &str) -> Result<ScriptMode> {
    match raw {
        "development" => Ok(ScriptMode::Development),
        "debug" => Ok(ScriptMode::Debug),
        "release" => Ok(ScriptMode::Release),
        _ => bail!("Unknown script mode {raw:?}; expected development, debug, or release"),
    }
}

fn target_platform(target: &NativeTarget) -> TargetPlatform {
    match target {
        NativeTarget::Android(_) => TargetPlatform::Android,
        NativeTarget::Ios(_) => TargetPlatform::Ios,
        NativeTarget::Macos(_) => TargetPlatform::Macos,
    }
}

fn darwin_configuration(mode: BuildMode) -> &'static str {
    match mode {
        BuildMode::Debug => "Debug",
        BuildMode::Release => "Release",
    }
}

fn default_macos_arch() -> &'static str {
    if env::consts::ARCH == "x86_64" {
        "x86_64"
    } else {
        "arm64"
    }
}
