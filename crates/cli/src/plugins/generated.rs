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
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(glue.join("plugins.lock"))?;
    lock.lock()?;
    crate::project::sync::platform(app, target, &framework, &resolved.platform)?;
    fs::create_dir_all(registry.join("src/bin"))?;
    fs::create_dir_all(entry.join("src"))?;
    sync_workspace_lockfile(&workspace, &framework)?;
    let registry_name = format!("impasto-registry-{target}");
    use std::hash::{Hash as _, Hasher as _};
    let mut hash = std::hash::DefaultHasher::new();
    (app.root.as_path(), app.flavor.as_deref(), target).hash(&mut hash);
    let descriptor_bin = format!("impasto-descriptors-{:016x}", hash.finish());
    let package = format!("impasto-app-{target}");
    let framework_manifest: toml::Value =
        toml::from_str(&fs::read_to_string(framework.join("Cargo.toml"))?)?;
    let profiles = framework_manifest
        .get("profile")
        .map(|profile| toml::to_string(&BTreeMap::from([("profile", profile)])))
        .transpose()?
        .unwrap_or_default();
    if resolved
        .crates
        .iter()
        .any(|(_, name)| name == "impasto-intl")
    {
        let locales = intl_locales(app)?;
        let blob = impasto_intl::datagen::export_data(&locales).map_err(anyhow::Error::msg)?;
        write_blob(&registry.join("src/intl.postcard.deflate"), &blob)?;
        resolved
            .rust_features
            .entry("impasto-intl".into())
            .or_default()
            .insert("embedded-data".into());
    }
    let mut sources = resolved.installed.clone();
    sources.insert("impasto".into(), framework.join("crates/impasto"));
    for (path, _) in &resolved.crates {
        crate::plugins::local_registry::check_registry_dependencies(path, &sources)?;
    }
    let patches = crate::plugins::local_registry::configure(app, &workspace, &sources, &framework)?;
    let signature = {
        let mut hasher = std::hash::DefaultHasher::new();
        sources.hash(&mut hasher);
        resolved.rust_features.hash(&mut hasher);
        for (name, dependency) in &app.plugins {
            name.hash(&mut hasher);
            dependency.dependencies.hash(&mut hasher);
        }
        app.native
            .as_ref()
            .map(|native| &native.path)
            .hash(&mut hasher);
        format!("{:016x}", hasher.finish())
    };
    write(&registry.join("inputs.hash"), &signature)?;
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
        if manifest.is_file()
            && workspace.join(&entry).join("Cargo.toml").is_file()
            && fs::read_to_string(workspace.join(&registry).join("inputs.hash"))
                .is_ok_and(|hash| hash == signature)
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

fn validate_descriptors(
    modules: &mut [Descriptor],
    entries: &BTreeMap<String, PathBuf>,
) -> Result<()> {
    let mut used = entries.keys().map(String::as_str).collect::<BTreeSet<_>>();
    let mut names = BTreeSet::new();
    for module in modules {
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
        module.export_abi = std::mem::take(&mut module.export_signatures)
            .into_iter()
            .map(|(name, signature)| {
                let hash = Sha256::digest(signature.as_bytes());
                (name, URL_SAFE_NO_PAD.encode(hash))
            })
            .collect();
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
    let host = path_literal(&framework.join("crates/embedder").join(target))?;
    let registry = path_literal(registry)?;
    let extra = if target == "android" {
        ", features = [\"app-entry\"]"
    } else {
        ""
    };
    let product = match target {
        "macos" => "[lib]\nname = \"impasto_app\"\ncrate-type = [\"staticlib\"]",
        "ios" => "[lib]\nname = \"impasto_app\"\ncrate-type = [\"staticlib\"]",
        "android" => "[lib]\nname = \"impasto\"\ncrate-type = [\"cdylib\"]",
        _ => bail!("Unknown native entry for {target}"),
    };
    let config = format!(
        "[package]\nname = {package:?}\nversion = \"0.0.0\"\nedition = \"2024\"\n{product}\n\n[dependencies]\nhost = {{ package = \"impasto-embedder-{target}\", path = {host}, default-features = false{extra} }}\nplugins = {{ package = {registry_name:?}, path = {registry} }}\n"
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
    let bundle = "host::PluginBundle::verified(plugins::register, include_str!(env!(\"IMPASTO_EXPORTS_JSON_PATH\")))";
    let (file, source) = match target {
        "macos" => (
            "lib.rs",
            format!(
                r#"fn run(open_url: Option<host::OpenUrl>, callbacks: Option<host::Callbacks>) -> u8 {{
    host::exit_status_with_plugins(open_url, callbacks, Some({bundle}))
}}

#[unsafe(no_mangle)]
pub extern "C" fn impasto_macos_run(open_url: Option<host::OpenUrl>) -> u8 {{
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(open_url, None))).unwrap_or(1)
}}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn impasto_macos_run_host(callbacks: *const host::Callbacks) -> u8 {{
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {{
        // SAFETY: the AppKit host retains the callbacks and their context until run returns.
        run(None, unsafe {{ callbacks.as_ref() }}.copied())
    }}))
    .unwrap_or(1)
}}
"#
            ),
        ),
        "ios" => (
            "lib.rs",
            format!(
                "#[unsafe(no_mangle)]\npub extern \"C\" fn impasto_install_app_plugins() -> bool {{\n    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| host::install_plugins({bundle}))).unwrap_or(false)\n}}\n"
            ),
        ),
        "android" => (
            "lib.rs",
            android_entry(framework, &format!("host::install_plugins({bundle})"))?,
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

    let jni_dir = framework.join("crates/embedder/android/src/app/jni");
    let mut source = format!(
        r#"use host::app_jni::*;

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
    fn android_entry_emits_52_total_and_48_release_jni_wrappers() -> Result<()> {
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
        assert_eq!(total, 52);
        assert_eq!(release, 48);
        assert_eq!(debug_only, 4);
        Ok(())
    }

    #[test]
    fn android_entry_propagates_file_level_cfg() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let jni_dir = dir.path().join("crates/embedder/android/src/app/jni");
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
}
