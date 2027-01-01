//! Generates platform workspaces, Rust glue, and native module declarations.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use sha2::{Digest as _, Sha256};

use super::cargo::local_dependencies;
use super::resolution::{resolve, validate_specifier};
use super::{BuildIdentity, Descriptor, Manifest, NativeBuild, SCRIPT_ABI, path_literal, write};
use crate::{project::app::App, project::toolchain};

fn feed_bytes(hasher: &mut Sha256, bytes: &[u8]) {
    hasher.update((bytes.len() as u64).to_le_bytes());
    hasher.update(bytes);
}

fn feed_str(hasher: &mut Sha256, text: &str) {
    feed_bytes(hasher, text.as_bytes());
}

fn feed_path(hasher: &mut Sha256, path: &Path) {
    feed_bytes(hasher, path.as_os_str().as_encoded_bytes());
}

fn feed_opt_str(hasher: &mut Sha256, value: Option<&str>) {
    match value {
        Some(text) => {
            hasher.update([1u8]);
            feed_str(hasher, text);
        }
        None => hasher.update([0u8]),
    }
}

/// Deterministic 16-hex-char prefix of SHA-256 (replaces persisted `DefaultHasher` uses).
pub(crate) fn stable_short_sha256(feed: impl FnOnce(&mut Sha256)) -> String {
    let mut hasher = Sha256::new();
    feed(&mut hasher);
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(16);
    for byte in &digest[..8] {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

/// Full 64-hex-char SHA-256 over length-prefixed canonical inputs:
/// `impasto::VERSION`, `SCRIPT_ABI`, `target`, `active_target`, `app.flavor`, `framework`,
/// `profiles`, `patches`, `sources`, `resolved.{platform, entries, disabled_entries, crates, rust_features}`,
/// `app.plugins` (name, path, sub-dependencies), `app.native.path`, and `intl_locales`.
#[expect(
    clippy::too_many_arguments,
    reason = "digest covers all explicit codegen inputs without hidden state"
)]
pub(crate) fn compute_registry_inputs_digest(
    app: &App,
    target: &str,
    active_target: &str,
    framework: &Path,
    profiles: &str,
    patches: &str,
    sources: &BTreeMap<String, PathBuf>,
    resolved: &super::Resolved,
    intl_locales: Option<&[String]>,
) -> Result<String> {
    let mut hasher = Sha256::new();
    feed_str(&mut hasher, impasto::VERSION);
    hasher.update(SCRIPT_ABI.to_le_bytes());
    feed_str(&mut hasher, target);
    feed_str(&mut hasher, active_target);
    feed_opt_str(&mut hasher, app.flavor.as_deref());
    feed_path(&mut hasher, framework);
    feed_str(&mut hasher, profiles);
    feed_str(&mut hasher, patches);

    hasher.update((sources.len() as u64).to_le_bytes());
    for (name, path) in sources {
        feed_str(&mut hasher, name);
        feed_path(&mut hasher, path);
    }

    let platform_json = serde_json::to_vec(&resolved.platform)?;
    feed_bytes(&mut hasher, &platform_json);

    hasher.update((resolved.entries.len() as u64).to_le_bytes());
    for (specifier, path) in &resolved.entries {
        feed_str(&mut hasher, specifier);
        feed_path(&mut hasher, path);
    }

    hasher.update((resolved.disabled_entries.len() as u64).to_le_bytes());
    for specifier in &resolved.disabled_entries {
        feed_str(&mut hasher, specifier);
    }

    hasher.update((resolved.crates.len() as u64).to_le_bytes());
    for (path, name) in &resolved.crates {
        feed_path(&mut hasher, path);
        feed_str(&mut hasher, name);
    }

    hasher.update((resolved.rust_features.len() as u64).to_le_bytes());
    for (crate_name, features) in &resolved.rust_features {
        feed_str(&mut hasher, crate_name);
        hasher.update((features.len() as u64).to_le_bytes());
        for feature in features {
            feed_str(&mut hasher, feature);
        }
    }

    hasher.update((app.plugins.len() as u64).to_le_bytes());
    for (name, dependency) in &app.plugins {
        feed_str(&mut hasher, name);
        feed_path(&mut hasher, &dependency.path);
        hasher.update((dependency.dependencies.len() as u64).to_le_bytes());
        for sub in &dependency.dependencies {
            feed_str(&mut hasher, sub);
        }
    }

    match app.native.as_ref() {
        Some(native) => {
            hasher.update([1u8]);
            feed_path(&mut hasher, &native.path);
        }
        None => hasher.update([0u8]),
    }

    match intl_locales {
        Some(locales) => {
            hasher.update([1u8]);
            hasher.update((locales.len() as u64).to_le_bytes());
            for locale in locales {
                feed_str(&mut hasher, locale);
            }
        }
        None => hasher.update([0u8]),
    }

    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    Ok(hex)
}

/// Target-independent SHA-256 shared across all platform registries in `.impasto/cargo/`.
pub(crate) fn compute_workspace_inputs_digest(
    app: &App,
    framework: &Path,
    profiles: &str,
    patches: &str,
    sources: &BTreeMap<String, PathBuf>,
) -> Result<String> {
    let mut hasher = Sha256::new();
    feed_str(&mut hasher, impasto::VERSION);
    hasher.update(SCRIPT_ABI.to_le_bytes());
    feed_opt_str(&mut hasher, app.flavor.as_deref());
    feed_path(&mut hasher, framework);
    feed_str(&mut hasher, profiles);
    feed_str(&mut hasher, patches);
    hasher.update((sources.len() as u64).to_le_bytes());
    for (name, path) in sources {
        feed_str(&mut hasher, name);
        feed_path(&mut hasher, path);
    }
    hasher.update((app.plugins.len() as u64).to_le_bytes());
    for (name, dependency) in &app.plugins {
        feed_str(&mut hasher, name);
        feed_path(&mut hasher, &dependency.path);
        hasher.update((dependency.dependencies.len() as u64).to_le_bytes());
        for sub in &dependency.dependencies {
            feed_str(&mut hasher, sub);
        }
    }
    match app.native.as_ref() {
        Some(native) => {
            hasher.update([1u8]);
            feed_path(&mut hasher, &native.path);
        }
        None => hasher.update([0u8]),
    }
    Ok(sha256_hex(&hasher.finalize()))
}

pub fn prepare(app: &App, target: &str, verbose: bool) -> Result<NativeBuild> {
    prepare_with_active_target(app, target, target, verbose)
}

pub fn prepare_with_active_target(
    app: &App,
    target: &str,
    active_target: &str,
    verbose: bool,
) -> Result<NativeBuild> {
    let mut resolved = resolve(app, target)?;
    let framework = toolchain::framework()?;
    let glue = app.generated_dir();
    let workspace = glue.join("cargo");
    let registry = workspace.join(format!("registry-{target}"));
    let entry = workspace.join(format!("entry-{target}"));
    fs::create_dir_all(&workspace)?;
    let lock = crate::project::file_lock::lock(
        &glue.join("plugins.lock"),
        crate::project::file_lock::LockKind::Exclusive,
        "plugins",
    )?;
    crate::project::sync::platform(app, target, &framework, &resolved.platform)?;
    fs::create_dir_all(registry.join("src/bin"))?;
    fs::create_dir_all(entry.join("src"))?;
    sync_workspace_lockfile(&workspace, &framework)?;
    let registry_name = format!("impasto-registry-{target}");
    let descriptor_bin = format!(
        "impasto-descriptors-{}",
        stable_short_sha256(|hasher| {
            feed_path(hasher, &app.root);
            feed_opt_str(hasher, app.flavor.as_deref());
            feed_str(hasher, target);
        })
    );
    let package = format!("impasto-app-{target}");
    let framework_manifest: toml::Value =
        toml::from_str(&fs::read_to_string(framework.join("Cargo.toml"))?)?;
    let profiles = framework_manifest
        .get("profile")
        .map(|profile| toml::to_string(&BTreeMap::from([("profile", profile)])))
        .transpose()?
        .unwrap_or_default();
    let intl_locales_opt = if resolved
        .crates
        .iter()
        .any(|(_, name)| name == "impasto-intl")
    {
        let locales = intl_locales(app)?;
        let blob = super::intl_datagen::export_data(&locales).map_err(anyhow::Error::msg)?;
        write_blob(&registry.join("src/intl.postcard.deflate"), &blob)?;
        resolved
            .rust_features
            .entry("impasto-intl".into())
            .or_default()
            .insert("embedded-data".into());
        Some(locales)
    } else {
        None
    };
    let mut sources = resolved.installed.clone();
    sources.insert("impasto".into(), framework.join("crates/impasto"));
    for (path, _) in &resolved.crates {
        crate::plugins::local_registry::check_registry_dependencies(path, &sources)?;
    }
    let patches = crate::plugins::local_registry::configure(app, &workspace, &sources, &framework)?;
    let workspace_signature =
        compute_workspace_inputs_digest(app, &framework, &profiles, &patches, &sources)?;
    let signature = compute_registry_inputs_digest(
        app,
        target,
        active_target,
        &framework,
        &profiles,
        &patches,
        &sources,
        &resolved,
        intl_locales_opt.as_deref(),
    )?;
    write(&registry.join("inputs.hash"), &signature)?;
    write(&registry.join("workspace.hash"), &workspace_signature)?;
    let sdk_version = impasto::VERSION;
    let mut package_toml = format!(
        "[package]\nname = \"{registry_name}\"\nversion = \"0.0.0\"\nedition = \"2024\"\nautobins = false\n\n[[bin]]\nname = \"{descriptor_bin}\"\npath = \"src/bin/descriptors.rs\"\n\n[dependencies]\nimpasto = {{ version = {sdk_version:?}, registry = \"impasto\" }}\nserde_json = \"1\"\n"
    );
    let mut calls = String::new();
    for (index, (path, name)) in resolved.crates.iter().enumerate() {
        use std::fmt::Write as _;
        let alias = format!("plugin_{index}");
        let features = resolved
            .rust_features
            .get(name)
            .map_or_else(String::new, |features| {
                let values = features.iter().cloned().map(toml::Value::String).collect();
                format!(", features = {}", toml::Value::Array(values))
            });
        writeln!(
            package_toml,
            "{alias} = {{ package = {name:?}, path = {}{features} }}",
            path_literal(path)?
        )?;
        writeln!(
            calls,
            "    collect(&mut items, {name:?}, {alias}::register)?;"
        )?;
    }
    write(&registry.join("Cargo.toml"), &package_toml)?;
    write_runtime_registry(&registry, &resolved.crates, None)?;
    write(
        &registry.join("src/bin/descriptors.rs"),
        &format!(
            r#"fn main() -> Result<(), Box<dyn std::error::Error>> {{
    fn collect(items: &mut Vec<serde_json::Value>, owner: &str, register: impasto::Register) -> Result<(), impasto::PluginInitError> {{
    let mut registry = impasto::PluginRegistrar::default();
    register(&mut registry);
    items.extend(registry.describe()?.into_iter().map(|module| serde_json::json!({{
        "abiVersion": module.abi_version,
        "name": module.name, "specifier": module.specifier, "exports": module.exports,
        "typescript": module.typescript, "export_signatures": module.export_signatures, "crate": owner,
        "selectable_exports": module.selectable_exports
    }})));
    Ok(())
    }}
    let _ = collect;
    let mut items = Vec::<serde_json::Value>::new();
    let _ = &mut items;
{calls}
    serde_json::to_writer(std::io::stdout().lock(), &items)?;
    Ok(())
}}
"#
        ),
    )?;
    write_entry(
        &entry,
        &registry,
        &framework,
        target,
        &registry_name,
        &package,
    )?;
    let mut members = Vec::new();
    for platform in &app.targets {
        let registry = format!("registry-{platform}");
        let entry = format!("entry-{platform}");
        let manifest = workspace.join(&registry).join("Cargo.toml");
        let is_current = platform == target;
        let matches_workspace = is_current
            || fs::read_to_string(workspace.join(&registry).join("workspace.hash"))
                .is_ok_and(|hash| hash == workspace_signature);
        if manifest.is_file()
            && workspace.join(&entry).join("Cargo.toml").is_file()
            && matches_workspace
            && registry_sources_exist(&manifest)?
        {
            members.extend([registry, entry]);
        }
    }
    write(
        &workspace.join("Cargo.toml"),
        &format!("[workspace]\nresolver = \"3\"\nmembers = {members:?}\n{profiles}\n{patches}"),
    )?;
    let watch_roots = validate_plugin_dependencies(
        &workspace,
        &registry,
        &registry_name,
        &framework,
        &resolved,
        target,
        &patches,
    )?;
    let mut modules = export_descriptors(
        &workspace,
        &framework,
        target,
        &registry_name,
        &descriptor_bin,
        !resolved.platform.projects.is_empty(),
        verbose,
    )?;
    validate_descriptors(&mut modules, &resolved.entries)?;
    resolved.platform.resolve_permission_methods(&modules)?;
    let dir = glue.join("types").join(target);
    fs::create_dir_all(&dir)?;
    let mut types = Vec::new();
    for (index, module) in modules.iter().enumerate() {
        let path = dir.join(format!("module-{index}.d.ts"));
        let text = format!(
            "// Generated by Impasto.\ndeclare module {:?} {{\n{}\n}}\n",
            module.specifier,
            module.typescript.replace("export declare ", "export ")
        );
        write(&path, &text)?;
        types.push(path);
    }
    for path in fs::read_dir(&dir)? {
        let path = path?.path();
        if path.is_file()
            && !types.contains(&path)
            && path.file_name() != Some(std::ffi::OsStr::new("tsconfig.target.json"))
        {
            fs::remove_file(path)?;
        }
    }
    let manifest = glue.join(format!("plugins-manifest.{target}.json"));
    let data = Manifest {
        schema_version: 1,
        script_abi: SCRIPT_ABI,
        platform: target.into(),
        build_identity: BuildIdentity::for_app(app, target),
        modules,
        types,
        entries: resolved.entries,
        disabled_entries: resolved.disabled_entries,
        platform_inputs: resolved.platform,
        watch_roots,
        native_dependencies: resolved.allowed,
    };
    write_runtime_exports(&registry, &data.modules)?;
    write(&manifest, &serde_json::to_string(&data)?)?;
    crate::project::sync::typescript(
        app,
        &framework,
        target,
        active_target,
        &data.entries,
        &data.types,
    )?;
    Ok(NativeBuild {
        workspace,
        package,
        data,
        crates: resolved.crates,
        _lock: lock,
    })
}

// Cargo unifies features across workspace members in metadata. Resolve the
// registry as a dependency so app-entry's runtime features do not leak into
// the plugin graph, including through the SDK's pure-std JavaScript contract.
fn validate_plugin_dependencies(
    workspace: &Path,
    registry: &Path,
    registry_name: &str,
    framework: &Path,
    resolved: &super::Resolved,
    target: &str,
    patches: &str,
) -> Result<Vec<PathBuf>> {
    let validation = tempfile::tempdir_in(workspace)?;
    let root = validation.path();
    fs::create_dir(root.join("src"))?;
    fs::write(root.join("src/lib.rs"), "")?;
    fs::copy(workspace.join("Cargo.lock"), root.join("Cargo.lock"))?;
    let registry = path_literal(registry)?;
    write(
        &root.join("Cargo.toml"),
        &format!(
            "[workspace]\nresolver = \"3\"\n[package]\nname = \"impasto-plugin-validation\"\nversion = \"0.0.0\"\nedition = \"2024\"\npublish = false\n[dependencies]\nplugins = {{ package = {registry_name:?}, path = {registry} }}\n{patches}"
        ),
    )?;
    local_dependencies(workspace, root, framework, resolved, target)
}

fn export_descriptors(
    workspace: &Path,
    framework: &Path,
    target: &str,
    registry_name: &str,
    descriptor_bin: &str,
    has_platform_projects: bool,
    verbose: bool,
) -> Result<Vec<Descriptor>> {
    let mut command = Command::new("cargo");
    command.current_dir(workspace).arg("run");
    if !verbose {
        command.arg("--quiet");
    }
    command
        .args(["--locked", "-p", registry_name, "--bin", descriptor_bin])
        .arg("--target-dir")
        .arg(toolchain::target_dir(&framework.join("target"))?);
    if target == "macos" && has_platform_projects {
        // The host exporter can type-check the same macOS declarations without
        // linking the application's Swift or Objective-C objects.
        let flags = std::env::var("CARGO_ENCODED_RUSTFLAGS").unwrap_or_else(|_| {
            std::env::var("RUSTFLAGS")
                .unwrap_or_default()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join("\x1f")
        });
        let flags = [
            flags.as_str(),
            "--cfg",
            "impasto_metadata",
            "--check-cfg",
            "cfg(impasto_metadata)",
        ]
        .into_iter()
        .filter(|flag| !flag.is_empty())
        .collect::<Vec<_>>()
        .join("\x1f");
        command.env("CARGO_ENCODED_RUSTFLAGS", flags);
    }
    command.env_remove("IMPASTO_NATIVE_EXPORTS");
    let output = toolchain::run_capture(
        command,
        &format!("Export {target} plugin declarations"),
        verbose,
    )?;
    if !output.status.success() {
        if verbose {
            bail!(
                "Exporting {target} plugin declarations failed ({})",
                output.status
            );
        }
        bail!(
            "Exporting {target} plugin declarations failed\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    serde_json::from_slice(&output.stdout).context("Parse native module descriptions")
}

pub(crate) fn compute_export_abi<K: AsRef<str>>(
    signatures: &BTreeMap<K, String>,
) -> BTreeMap<String, String> {
    signatures
        .iter()
        .map(|(name, signature)| {
            let hash = Sha256::digest(signature.as_bytes());
            (name.as_ref().to_owned(), URL_SAFE_NO_PAD.encode(hash))
        })
        .collect()
}

pub(crate) fn validate_descriptors(
    modules: &mut [Descriptor],
    entries: &BTreeMap<String, PathBuf>,
) -> Result<()> {
    let mut used = entries.keys().map(String::as_str).collect::<BTreeSet<_>>();
    let mut names = BTreeSet::new();
    for module in modules {
        if module.abi_version != impasto::PLUGIN_ABI_VERSION {
            bail!(
                "Native module {} reports plugin ABI version {}, expected {}",
                module.specifier,
                module.abi_version,
                impasto::PLUGIN_ABI_VERSION,
            );
        }
        validate_specifier(&module.specifier)?;
        if !used.insert(&module.specifier) {
            bail!(
                "Plugin declarations conflict with another module: {}",
                module.specifier
            );
        }
        if !names.insert(&module.name) {
            bail!("Duplicate native module name {}", module.name);
        }
        let signatures = std::mem::take(&mut module.export_signatures);
        module.export_abi = compute_export_abi(&signatures);
    }
    Ok(())
}

fn intl_locales(app: &App) -> Result<Vec<String>> {
    let configured = app
        .plugin_options
        .get("@impasto/intl")
        .and_then(|options| options.locales.as_ref());
    let mut locales = BTreeSet::from(["en".to_owned()]);
    if let Some(configured) = configured {
        locales.extend(configured.iter().cloned());
    } else {
        let directory = app.root.join("locales");
        if directory.is_dir() {
            for file in fs::read_dir(directory)? {
                let path = file?.path();
                if path.is_file() && path.extension().is_some_and(|ext| ext == "json") {
                    locales.insert(
                        path.file_stem()
                            .and_then(|name| name.to_str())
                            .context("Locale names must be UTF-8")?
                            .to_owned(),
                    );
                }
            }
        }
    }
    Ok(locales.into_iter().collect())
}

fn write_blob(path: &Path, blob: &[u8]) -> Result<()> {
    use std::io::Write as _;

    if fs::read(path).is_ok_and(|old| old == blob) {
        return Ok(());
    }
    let mut temporary =
        tempfile::NamedTempFile::new_in(path.parent().context("Missing ICU data directory")?)?;
    temporary.write_all(blob)?;
    temporary.persist(path)?;
    Ok(())
}

pub(crate) fn write_runtime_registry(
    registry: &Path,
    crates: &[(PathBuf, String)],
    retained: Option<&BTreeSet<String>>,
) -> Result<()> {
    use std::fmt::Write as _;
    let mut code = String::from(
        "pub fn register(registrar: &mut impasto::PluginRegistrar) {\n    let _ = &registrar;\n",
    );
    for (index, (_, name)) in crates.iter().enumerate() {
        if retained.is_none_or(|retained| retained.contains(name)) {
            if name == "impasto-intl" {
                writeln!(
                    code,
                    "    plugin_{index}::register_with_data(registrar, include_bytes!(\"intl.postcard.deflate\"));"
                )?;
            } else {
                writeln!(code, "    plugin_{index}::register(registrar);")?;
            }
        }
    }
    code.push_str("}\n");
    write(&registry.join("src/lib.rs"), &code)
}

pub(crate) fn write_runtime_exports(registry: &Path, modules: &[Descriptor]) -> Result<()> {
    write_exports_json(&registry.join("exports.json"), modules)
}

pub(crate) fn write_exports_json(path: &Path, modules: &[Descriptor]) -> Result<()> {
    write(path, &format_exports_json(modules)?)
}

pub(crate) fn format_exports_json(modules: &[Descriptor]) -> Result<String> {
    let exports = modules
        .iter()
        .map(|module| {
            serde_json::json!({
                "name": module.name,
                "specifier": module.specifier,
                "exports": module.exports,
                "typescript": (!module.typescript.is_empty()).then_some(&module.typescript),
            })
        })
        .collect::<Vec<_>>();
    Ok(serde_json::to_string(&exports)?)
}

fn registry_sources_exist(manifest: &Path) -> Result<bool> {
    // A removed local plugin must not prevent using another platform's registry.
    let registry: toml::Value = toml::from_str(&fs::read_to_string(manifest)?)?;
    Ok(registry
        .get("dependencies")
        .and_then(toml::Value::as_table)
        .into_iter()
        .flat_map(|dependencies| dependencies.values())
        .filter_map(|dependency| dependency.get("path").and_then(toml::Value::as_str))
        .all(|path| Path::new(path).join("Cargo.toml").is_file()))
}

pub(crate) fn write_entry(
    entry: &Path,
    registry: &Path,
    framework: &Path,
    target: &str,
    registry_name: &str,
    package: &str,
) -> Result<()> {
    fs::create_dir_all(entry.join("src"))?;
    let impasto_path = path_literal(&framework.join("crates/impasto"))?;
    let javascript_path = path_literal(&framework.join("crates/javascript"))?;
    let registry = path_literal(registry)?;
    let product = match target {
        "macos" => "[lib]\nname = \"impasto_app\"\ncrate-type = [\"staticlib\"]",
        "ios" => "[lib]\nname = \"impasto_app\"\ncrate-type = [\"staticlib\"]",
        "android" => "[lib]\nname = \"impasto\"\ncrate-type = [\"cdylib\"]",
        "ohos" => "[lib]\nname = \"impasto\"\ncrate-type = [\"cdylib\"]",
        _ => bail!("Unknown native entry for {target}"),
    };
    let extra = if matches!(target, "android" | "ohos") {
        ", \"android-app-entry\""
    } else {
        ""
    };
    let config = format!(
        "[package]\nname = {package:?}\nversion = \"0.0.0\"\nedition = \"2024\"\n{product}\n\n[dependencies]\nimpasto = {{ path = {impasto_path}, default-features = false, features = [\"host\"{extra}] }}\njavascript = {{ package = \"impasto-javascript\", path = {javascript_path} }}\nplugins = {{ package = {registry_name:?}, path = {registry} }}\n"
    );
    write(&entry.join("Cargo.toml"), &config)?;
    let build_rs = format!(
        r#"use std::env;
use std::path::PathBuf;

fn main() {{
    println!("cargo:rerun-if-env-changed=IMPASTO_EXPORTS_JSON_PATH");
    println!("cargo:rerun-if-env-changed=IMPASTO_NATIVE_EXPORTS");
    if let Ok(path) = env::var("IMPASTO_EXPORTS_JSON_PATH") {{
        if !path.is_empty() {{
            println!("cargo:rerun-if-changed={{path}}");
            return;
        }}
    }}
    let manifest_dir = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let registry_fallback = manifest_dir.join("../registry-{target}/exports.json");
    let plan_parent_fallback = manifest_dir.join("../../config-exports.json");
    let sibling_fallback = manifest_dir.join("../config-exports.json");
    let fallback = if registry_fallback.is_file() {{
        registry_fallback
    }} else if plan_parent_fallback.is_file() {{
        plan_parent_fallback
    }} else if sibling_fallback.is_file() {{
        sibling_fallback
    }} else {{
        registry_fallback
    }};
    println!("cargo:rustc-env=IMPASTO_EXPORTS_JSON_PATH={{}}", fallback.display());
    println!("cargo:rerun-if-changed={{}}", fallback.display());
}}
"#
    );
    write(&entry.join("build.rs"), &build_rs)?;
    let bundle = "impasto::PluginBundle::verified(plugins::register, include_str!(env!(\"IMPASTO_EXPORTS_JSON_PATH\")))";
    let (file, source) = match target {
        "macos" => (
            "lib.rs",
            format!(
                "#[unsafe(no_mangle)]\npub extern \"C\" fn impasto_macos_install_app_plugins() -> bool {{\n    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| impasto::app::macos::install_app(javascript::program_loader(), {bundle}))).unwrap_or(false)\n}}\n"
            ),
        ),
        "ios" => (
            "lib.rs",
            format!(
                "#[unsafe(no_mangle)]\npub extern \"C\" fn impasto_install_app_plugins() -> bool {{\n    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| impasto::app::ios::install_app(javascript::program_loader(), {bundle}))).unwrap_or(false)\n}}\n"
            ),
        ),
        "android" => (
            "lib.rs",
            android_entry(
                framework,
                &format!(
                    "impasto::app::android::install_app(javascript::program_loader(), {bundle})"
                ),
            )?,
        ),
        "ohos" => (
            "lib.rs",
            format!(
                r#"#[used]
#[unsafe(link_section = ".init_array")]
static IMPASTO_OHOS_INIT: extern "C" fn() = {{
    extern "C" fn init() {{
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {{
            let _ = impasto::app::ohos::install_app(javascript::program_loader(), {bundle});
            impasto::app::ohos::app_napi::register_module(c"impasto");
        }}));
    }}
    init
}};

#[unsafe(no_mangle)]
pub unsafe extern "C" fn napi_register_module_v1(
    env: impasto::app::ohos::app_napi::napi_env,
    exports: impasto::app::ohos::app_napi::napi_value,
) -> impasto::app::ohos::app_napi::napi_value {{
    let _ = impasto::app::ohos::install_app(javascript::program_loader(), {bundle});
    // SAFETY: `env` and `exports` are valid N-API handles passed by ArkTS module loading.
    unsafe {{ impasto::app::ohos::app_napi::init_module(env, exports) }}
}}
"#
            ),
        ),
        _ => bail!("Unknown native entry for {target}"),
    };
    write(&entry.join("src").join(file), &source)
}

fn android_entry(framework: &Path, install: &str) -> Result<String> {
    use quote::{ToTokens, quote};
    use std::fmt::Write as _;

    const JNI_MODULES: &[&str] = &[
        "lifecycle.rs",
        "surface.rs",
        "input.rs",
        "ime.rs",
        "textures.rs",
        "dev.rs",
        "a11y.rs",
    ];

    let jni_dir = framework.join("crates/embedder/src/android/app/jni");
    let mut source = format!(
        r#"use impasto::app::android as host;
use host::app_jni::*;

#[unsafe(no_mangle)]
pub extern "system" fn JNI_OnLoad(_: *mut std::ffi::c_void, _: *mut std::ffi::c_void) -> jint {{
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {{
        if {install} {{ 0x0001_0006 }} else {{ -1 }}
    }}))
    .unwrap_or(-1)
}}
"#
    );
    for module in JNI_MODULES {
        let entrypoints_path = jni_dir.join(module);
        let entrypoints_src = fs::read_to_string(&entrypoints_path)
            .with_context(|| format!("Read {}", entrypoints_path.display()))?;
        let entry = syn::parse_file(&entrypoints_src)
            .with_context(|| format!("Parse {}", entrypoints_path.display()))?;
        let file_conditions: Vec<_> = entry
            .attrs
            .iter()
            .filter(|attr| attr.path().is_ident("cfg"))
            .map(|attr| {
                let meta = &attr.meta;
                quote!(#[#meta])
            })
            .collect();
        for item in entry.items {
            let syn::Item::Fn(function) = item else {
                continue;
            };
            let mut signature = function.sig;
            let name = &signature.ident;
            if !name.to_string().starts_with("Java_") {
                continue;
            }
            let fn_conditions = function
                .attrs
                .iter()
                .filter(|attr| attr.path().is_ident("cfg"))
                .map(|attr| {
                    let meta = &attr.meta;
                    quote!(#[#meta])
                });
            let conditions = file_conditions.iter().cloned().chain(fn_conditions);
            let name = name.clone();
            let mut params = Vec::new();
            for param in &mut signature.inputs {
                let syn::FnArg::Typed(param) = param else {
                    bail!("JNI receiver is invalid")
                };
                let syn::Pat::Ident(pat) = &mut *param.pat else {
                    bail!("JNI parameter is invalid")
                };
                pat.mutability = None;
                params.push(pat.ident.clone());
            }
            writeln!(
                source,
                "{}",
                quote! {
                    #(#conditions)*
                    #[unsafe(no_mangle)]
                    pub #signature {
                        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            host::app_jni::#name(#(#params),*)
                        }))
                        .unwrap_or_default()
                    }
                }
                .to_token_stream()
            )?;
        }
    }
    Ok(source)
}

fn sha256_hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;

    let mut hex = String::with_capacity(64);
    for byte in Sha256::digest(bytes) {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

fn sync_workspace_lockfile(workspace: &Path, framework: &Path) -> Result<()> {
    let bytes = fs::read(framework.join("Cargo.lock"))?;
    let digest = sha256_hex(&bytes);
    let target = workspace.join("Cargo.lock");
    let stamp = workspace.join("framework-lock.sha256");
    if target.is_file() && fs::read_to_string(&stamp).is_ok_and(|saved| saved.trim() == digest) {
        return Ok(());
    }
    write_blob(&target, &bytes)?;
    write(&stamp, &format!("{digest}\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_workspace_lockfile_reseeds_only_when_framework_lock_changes() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let framework = dir.path().join("framework");
        let workspace = dir.path().join("workspace");
        fs::create_dir_all(&framework)?;
        fs::create_dir_all(&workspace)?;

        let lock_v1 = b"version = 4\n# v1\n";
        fs::write(framework.join("Cargo.lock"), lock_v1)?;
        sync_workspace_lockfile(&workspace, &framework)?;

        let stamp_v1 = fs::read_to_string(workspace.join("framework-lock.sha256"))?;
        assert_eq!(fs::read(workspace.join("Cargo.lock"))?, lock_v1);
        assert_eq!(stamp_v1.trim(), sha256_hex(lock_v1));

        // App-specific lockfile edits survive when framework/Cargo.lock has not changed.
        let app_resolved = b"version = 4\n# v1 + app\n";
        fs::write(workspace.join("Cargo.lock"), app_resolved)?;
        sync_workspace_lockfile(&workspace, &framework)?;
        assert_eq!(fs::read(workspace.join("Cargo.lock"))?, app_resolved);

        // Missing stamp (pre-fix stale workspace lockfile) triggers re-seeding.
        fs::remove_file(workspace.join("framework-lock.sha256"))?;
        sync_workspace_lockfile(&workspace, &framework)?;
        assert_eq!(fs::read(workspace.join("Cargo.lock"))?, lock_v1);

        // Framework lockfile change triggers re-seeding and updates the stamp.
        let lock_v2 = b"version = 4\n# v2\n";
        fs::write(framework.join("Cargo.lock"), lock_v2)?;
        sync_workspace_lockfile(&workspace, &framework)?;
        assert_eq!(fs::read(workspace.join("Cargo.lock"))?, lock_v2);
        assert_eq!(
            fs::read_to_string(workspace.join("framework-lock.sha256"))?.trim(),
            sha256_hex(lock_v2)
        );
        Ok(())
    }

    fn has_cfg_debug_assertions(attrs: &[syn::Attribute]) -> bool {
        use quote::ToTokens;
        attrs.iter().any(|attr| {
            attr.path().is_ident("cfg")
                && attr.meta.require_list().ok().is_some_and(|list| {
                    list.tokens.to_token_stream().to_string() == "debug_assertions"
                })
        })
    }

    #[test]
    fn android_entry_emits_73_total_and_69_release_jni_wrappers() -> Result<()> {
        let framework = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let generated = android_entry(&framework, "true")?;
        let parsed = syn::parse_file(&generated)?;
        let mut total = 0;
        let mut debug_only = 0;
        let mut release = 0;
        for item in parsed.items {
            let syn::Item::Fn(function) = item else {
                continue;
            };
            let is_system_abi = function
                .sig
                .abi
                .as_ref()
                .and_then(|abi| abi.name.as_ref())
                .is_some_and(|name| name.value() == "system");
            if !is_system_abi || !function.sig.ident.to_string().starts_with("Java_") {
                continue;
            }
            total += 1;
            if has_cfg_debug_assertions(&function.attrs) {
                debug_only += 1;
            } else {
                release += 1;
            }
        }
        assert_eq!(total, 73);
        assert_eq!(release, 69);
        assert_eq!(debug_only, 4);
        Ok(())
    }

    #[test]
    fn android_entry_propagates_file_level_cfg() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let jni_dir = dir.path().join("crates/embedder/src/android/app/jni");
        fs::create_dir_all(&jni_dir)?;
        for name in [
            "lifecycle.rs",
            "surface.rs",
            "input.rs",
            "ime.rs",
            "textures.rs",
            "a11y.rs",
        ] {
            fs::write(jni_dir.join(name), "")?;
        }
        fs::write(
            jni_dir.join("dev.rs"),
            "#![cfg(debug_assertions)]\npub extern \"system\" fn Java_example_foo() {}\n",
        )?;
        let generated = android_entry(dir.path(), "true")?;
        let parsed = syn::parse_file(&generated)?;
        let func = parsed
            .items
            .iter()
            .find_map(|item| match item {
                syn::Item::Fn(f) if f.sig.ident == "Java_example_foo" => Some(f),
                _ => None,
            })
            .expect("missing generated wrapper");
        assert!(has_cfg_debug_assertions(&func.attrs));
        Ok(())
    }

    #[test]
    fn registry_inputs_digest_is_deterministic_and_sensitive_to_all_inputs() -> Result<()> {
        let dir = tempfile::tempdir()?;
        fs::create_dir_all(dir.path().join("src"))?;
        fs::write(
            dir.path().join("src/main.tsx"),
            "export default () => null;\n",
        )?;
        fs::write(
            dir.path().join("app.toml"),
            "name = \"digest-test\"\nversion = \"0.1.0\"\ntargets = [\"macos\"]\n",
        )?;
        let mut app = App::load(dir.path())?;
        let framework = PathBuf::from("/framework");
        let sources = BTreeMap::from([("impasto".to_owned(), framework.join("crates/impasto"))]);
        let resolved = super::super::Resolved::default();
        let locales_a = vec!["en-US".to_owned()];
        let locales_b = vec!["en-US".to_owned(), "ja-JP".to_owned()];

        let base = compute_registry_inputs_digest(
            &app,
            "macos",
            "macos",
            &framework,
            "[profile.release]\nlto = true\n",
            "",
            &sources,
            &resolved,
            Some(&locales_a),
        )?;
        assert_eq!(base.len(), 64);
        assert_eq!(
            base,
            compute_registry_inputs_digest(
                &app,
                "macos",
                "macos",
                &framework,
                "[profile.release]\nlto = true\n",
                "",
                &sources,
                &resolved,
                Some(&locales_a),
            )?
        );

        // Changing intl_locales changes the digest.
        let diff_locales = compute_registry_inputs_digest(
            &app,
            "macos",
            "macos",
            &framework,
            "[profile.release]\nlto = true\n",
            "",
            &sources,
            &resolved,
            Some(&locales_b),
        )?;
        assert_ne!(base, diff_locales);

        // Changing profiles changes the digest.
        let diff_profiles = compute_registry_inputs_digest(
            &app,
            "macos",
            "macos",
            &framework,
            "[profile.release]\nlto = false\n",
            "",
            &sources,
            &resolved,
            Some(&locales_a),
        )?;
        assert_ne!(base, diff_profiles);

        // Changing app.flavor changes the digest.
        app.flavor = Some("staging".to_owned());
        let diff_flavor = compute_registry_inputs_digest(
            &app,
            "macos",
            "macos",
            &framework,
            "[profile.release]\nlto = true\n",
            "",
            &sources,
            &resolved,
            Some(&locales_a),
        )?;
        assert_ne!(base, diff_flavor);
        app.flavor = None;

        // Changing a plugin path changes the digest.
        app.plugins.insert(
            "@impasto/demo".to_owned(),
            super::super::Dependency {
                path: PathBuf::from("/plugins/demo-a"),
                dependencies: BTreeSet::new(),
            },
        );
        let with_plugin_a = compute_registry_inputs_digest(
            &app,
            "macos",
            "macos",
            &framework,
            "[profile.release]\nlto = true\n",
            "",
            &sources,
            &resolved,
            Some(&locales_a),
        )?;
        app.plugins.insert(
            "@impasto/demo".to_owned(),
            super::super::Dependency {
                path: PathBuf::from("/plugins/demo-b"),
                dependencies: BTreeSet::new(),
            },
        );
        let with_plugin_b = compute_registry_inputs_digest(
            &app,
            "macos",
            "macos",
            &framework,
            "[profile.release]\nlto = true\n",
            "",
            &sources,
            &resolved,
            Some(&locales_a),
        )?;
        assert_ne!(base, with_plugin_a);
        assert_ne!(with_plugin_a, with_plugin_b);

        // stable_short_sha256 is deterministic and 16 hex chars.
        let s1 = stable_short_sha256(|h| feed_str(h, "impasto"));
        let s2 = stable_short_sha256(|h| feed_str(h, "impasto"));
        assert_eq!(s1.len(), 16);
        assert_eq!(s1, s2);
        Ok(())
    }

    #[test]
    fn validate_descriptors_rejects_mismatched_plugin_abi_version() {
        let mut valid = vec![Descriptor {
            abi_version: impasto::PLUGIN_ABI_VERSION,
            name: "Demo".to_owned(),
            specifier: "@demo/mod/native".to_owned(),
            typescript: String::new(),
            exports: vec!["ping".to_owned()],
            owner: "demo".to_owned(),
            export_abi: BTreeMap::new(),
            export_signatures: BTreeMap::from([("ping".to_owned(), "fn()".to_owned())]),
            selectable_exports: false,
        }];
        assert!(validate_descriptors(&mut valid, &BTreeMap::new()).is_ok());

        let mut mismatch = vec![Descriptor {
            abi_version: impasto::PLUGIN_ABI_VERSION + 1,
            name: "Demo".to_owned(),
            specifier: "@demo/mod/native".to_owned(),
            typescript: String::new(),
            exports: vec!["ping".to_owned()],
            owner: "demo".to_owned(),
            export_abi: BTreeMap::new(),
            export_signatures: BTreeMap::new(),
            selectable_exports: false,
        }];
        let err = validate_descriptors(&mut mismatch, &BTreeMap::new()).unwrap_err();
        assert!(err.to_string().contains("plugin ABI version"));
    }
}
