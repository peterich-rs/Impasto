//! Synchronizes generated platform imports and TypeScript contracts for an app.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use serde_json::{Map, Value, json};

use crate::{
    plugins::{self, Platform, write},
    project::app::App,
};

pub(crate) const ANDROID_PERMISSIONS_MODULE: &str = "impasto-generated-permissions";

pub(crate) fn android_permissions_module_name(digest_prefix: &str) -> String {
    format!("{ANDROID_PERMISSIONS_MODULE}-{digest_prefix}")
}

pub(crate) fn android_permissions_namespace(digest_prefix: &str) -> String {
    format!("dev.impasto.generated.permissions.p{digest_prefix}")
}

pub(crate) fn android_has_generated_manifest(app: &App, inputs: &Platform) -> bool {
    !inputs.android_permissions.is_empty()
        || !app.android.permissions.is_empty()
        || !app.android.deep_links.is_empty()
        || crate::project::branding::android_icon(app).is_some()
        || crate::project::branding::android_theme(app).starts_with("@style/")
}

pub fn run(platform: Option<&str>, flavor: Option<&str>) -> Result<()> {
    run_with_policy(
        platform,
        flavor,
        crate::workflow::plan::BuildMode::Debug,
        crate::workflow::request::ResolutionPolicy {
            lockfile: crate::workflow::request::LockfilePolicy::Update,
            network: crate::workflow::request::NetworkPolicy::Online,
        },
    )
}

pub fn run_with_policy(
    platform: Option<&str>,
    flavor: Option<&str>,
    mode: crate::workflow::plan::BuildMode,
    policy: crate::workflow::request::ResolutionPolicy,
) -> Result<()> {
    crate::workflow::assemble::ensure_not_in_assemble("sync")?;
    let root = std::env::current_dir()?;
    if !root.join("app.toml").is_file() && root.join("plugin.toml").is_file() {
        anyhow::ensure!(flavor.is_none(), "--flavor applies only to applications");
        return sync_with_options(&App::for_plugin(root)?, platform, mode, policy);
    }
    let app = App::current_flavor(flavor)?;
    crate::project::create::scaffold(&app)?;
    sync_with_options(&app, platform, mode, policy)
}

pub(crate) fn sync(app: &App, target: Option<&str>) -> Result<()> {
    sync_with_options(
        app,
        target,
        crate::workflow::plan::BuildMode::Debug,
        crate::workflow::request::ResolutionPolicy {
            lockfile: crate::workflow::request::LockfilePolicy::Update,
            network: crate::workflow::request::NetworkPolicy::Online,
        },
    )
}

pub(crate) fn sync_with_options(
    app: &App,
    target: Option<&str>,
    mode: crate::workflow::plan::BuildMode,
    _policy: crate::workflow::request::ResolutionPolicy,
) -> Result<()> {
    let targets: Vec<String> = if let Some(target) = target {
        app.require(target)?;
        vec![target.to_owned()]
    } else {
        app.targets.clone()
    };
    let sdk = crate::project::sdk::locate_existing().unwrap_or_else(|| {
        crate::project::sdk::ResolvedSdk {
            framework: crate::project::toolchain::framework().unwrap_or_else(|_| app.root.clone()),
            tools: None,
            origin: crate::project::sdk::SdkOrigin::Checkout,
        }
    });
    let fingerprint = crate::workflow::plan::sdk_fingerprint(&sdk);
    let is_app = app.root.join("app.toml").is_file();

    for target in &targets {
        let native = plugins::prepare(app, target, false)?;
        if !is_app {
            continue;
        }
        let target_platform = plugins::graph::TargetPlatform::parse(target)?;
        let graph = plugins::graph::resolve_graph(app, &fingerprint, target_platform)?;
        let descriptors = native.descriptor_snapshot(&graph, graph.graph_digest.clone())?;
        let selection = match mode {
            crate::workflow::plan::BuildMode::Debug => plugins::select::select(
                &graph,
                &descriptors,
                &app.android.permissions,
                plugins::select::SelectionInput::Debug,
            )?,
            crate::workflow::plan::BuildMode::Release => {
                let entry = app.entry_for(Some(target));
                let bundle_options = bundler::BundleOptions {
                    root: app.root.clone(),
                    assets_dir: Some(app.assets().to_path_buf()),
                    entry,
                    framework: sdk.framework.clone(),
                    release: true,
                    split: true,
                    hot: false,
                    plugins: Some(native.linker_manifest()),
                    defines: app.defines(&BTreeMap::new()),
                    declared_packages: app.enforce_dependencies.then(|| app.dependencies.clone()),
                    ..Default::default()
                };
                let linked = bundler::bundle(bundle_options)?;
                let usage = plugins::select::NativeUsage::from_bundle(&linked);
                plugins::select::select(
                    &graph,
                    &descriptors,
                    &app.android.permissions,
                    plugins::select::SelectionInput::Release(&usage),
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
            &BTreeMap::new(),
        )?;
        crate::workflow::plan::publish_plan(app, &sdk, &graph, &descriptors, &plan)?;
    }
    Ok(())
}

pub(crate) fn typescript(
    app: &App,
    framework: &Path,
    entries: &BTreeMap<String, PathBuf>,
    types: &[PathBuf],
) -> Result<()> {
    let packages = framework.join("packages");
    let mut package_manifests = BTreeMap::<String, (PathBuf, Value)>::new();
    for directory in fs::read_dir(&packages)? {
        let root = directory?.path();
        let manifest = root.join("package.json");
        if !manifest.is_file() || root.join("plugin.toml").is_file() {
            continue;
        }
        let value: Value = serde_json::from_slice(&fs::read(manifest)?)?;
        if let Some(name) = value["name"].as_str() {
            package_manifests.insert(name.to_owned(), (root, value));
        }
    }
    let allowed = if app.enforce_dependencies {
        let mut closure = BTreeSet::new();
        let mut stack: Vec<String> = app.dependencies.iter().cloned().collect();
        while let Some(name) = stack.pop() {
            if !closure.insert(name.clone()) {
                continue;
            }
            if let Some((_, value)) = package_manifests.get(&name)
                && let Some(deps) = value["dependencies"].as_object()
            {
                for dep in deps.keys() {
                    if dep.starts_with("@impasto/") && !closure.contains(dep) {
                        stack.push(dep.clone());
                    }
                }
            }
        }
        Some(closure)
    } else {
        None
    };
    let mut paths = Map::new();
    for (name, (root, value)) in &package_manifests {
        if let Some(allowed) = &allowed
            && !allowed.contains(name)
        {
            continue;
        }
        if let Some(exports) = value["exports"].as_object() {
            for (key, entry) in exports {
                if let Some(entry) = entry.as_str() {
                    let suffix = if key == "." {
                        ""
                    } else {
                        key.trim_start_matches('.')
                    };
                    paths.insert(format!("{name}{suffix}"), json!([root.join(entry)]));
                }
            }
        }
    }
    let generated = app.generated_dir();
    let type_root = generated.join("types");
    paths.extend(write_builtin_types(&type_root)?);
    paths.extend(
        entries
            .iter()
            .map(|(name, path)| (name.clone(), json!([path]))),
    );
    for obsolete in ["tokens.d.ts", "i18n.d.ts"] {
        match fs::remove_file(type_root.join(obsolete)) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    let shader_root = type_root.join("shaders");
    let files = types
        .iter()
        .cloned()
        .chain(builtin_type_files(&type_root, framework))
        .chain([
            write_shader_types(&app.root, &type_root)?,
            write_defines_dts(app, &type_root)?,
        ])
        .collect::<Vec<_>>();
    let config = json!({
        "compilerOptions": {
            "target": "ES2022", "module": "ESNext", "moduleResolution": "Bundler",
            "jsx": "preserve", "noEmit": true,
            "allowImportingTsExtensions": true, "strict": true, "skipLibCheck": true,
            "types": [], "paths": paths,
            "allowArbitraryExtensions": true, "rootDirs": [&app.root, &shader_root],
        },
        "files": files,
        "include": [app.root.join("src/**/*"), app.root.join("tests/**/*")],
    });
    let file = if app.root.join("plugin.toml").is_file() && !app.root.join("app.toml").is_file() {
        "tsconfig.plugin.json"
    } else {
        "tsconfig.generated.json"
    };
    write(
        &generated.join(file),
        &serde_json::to_string_pretty(&config)?,
    )
}

pub(crate) fn write_builtin_types(types: &Path) -> Result<Map<String, Value>> {
    fs::create_dir_all(types.join("impasto"))?;
    for (file, content) in runtime_js::type_definitions() {
        write(&types.join(file), &content)?;
    }
    Ok(Map::from_iter([
        (
            "impasto".to_owned(),
            json!([types.join("impasto/index.d.ts")]),
        ),
        ("impasto/*".to_owned(), json!([types.join("impasto/*")])),
    ]))
}

pub(crate) fn builtin_type_files(types: &Path, framework: &Path) -> [PathBuf; 4] {
    [
        types.join("impasto/globals.d.ts"),
        types.join("impasto/jsx-runtime.d.ts"),
        framework.join("crates/testing/src/test.d.ts"),
        framework.join("crates/bundler/assets.d.ts"),
    ]
}

pub(crate) fn refresh_development_types(app: &App, paths: &[PathBuf]) -> Result<()> {
    if paths.iter().any(|path| {
        path.extension()
            .is_some_and(|extension| extension == "sksl")
    }) {
        let types = app.generated_dir().join("types");
        fs::create_dir_all(&types)?;
        write_shader_types(&app.root, &types)?;
    }
    Ok(())
}

fn write_defines_dts(app: &App, dir: &Path) -> Result<PathBuf> {
    let path = dir.join("defines.d.ts");
    let mut output = String::from("// Generated by Impasto.\n");
    for (name, expression) in app.defines(&BTreeMap::new()) {
        let ty = bundler::define_type(&expression);
        let segments: Vec<_> = name.split('.').collect();
        if let Some((leaf, parents)) = segments.split_last() {
            for (index, parent) in parents.iter().enumerate() {
                if index == 0 {
                    output.push_str("declare ");
                }
                write!(output, "namespace {parent} {{ ")?;
            }
            if parents.is_empty() {
                output.push_str("declare ");
            }
            write!(output, "const {leaf}: {ty};")?;
            for _ in parents {
                output.push_str(" }");
            }
            output.push('\n');
        }
    }
    write(&path, &output)?;
    Ok(path)
}

fn write_shader_types(app: &Path, types: &Path) -> Result<PathBuf> {
    let shader_types = types.join("shaders.d.ts");
    let shaders = bundler::shader_types(app)?;
    write(&shader_types, &shaders.ambient)?;
    let shader_root = types.join("shaders");
    remove_stale_shader_types(&shader_root, &shader_root, &shaders.modules)?;
    for (path, declaration) in &shaders.modules {
        let path = shader_root.join(path);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        write(&path, declaration)?;
    }
    Ok(shader_types)
}

fn remove_stale_shader_types(
    shader_root: &Path,
    directory: &Path,
    declarations: &BTreeMap<PathBuf, String>,
) -> Result<()> {
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            remove_stale_shader_types(shader_root, &path, declarations)?;
        } else if (path.to_string_lossy().ends_with(".d.sksl.ts")
            || path.to_string_lossy().ends_with(".d.wgsl.ts"))
            && !declarations.contains_key(path.strip_prefix(shader_root)?)
            && fs::read_to_string(&path)?.starts_with("// Generated by Impasto.\n")
        {
            fs::remove_file(path)?;
        }
    }
    Ok(())
}

pub(crate) fn platform(app: &App, target: &str, framework: &Path, inputs: &Platform) -> Result<()> {
    match target {
        "android" => android(app, framework, inputs),
        "ios" | "macos" => darwin(app, target, framework, inputs),
        _ => anyhow::bail!("Unknown platform {target}"),
    }
}

fn android(app: &App, framework: &Path, inputs: &Platform) -> Result<()> {
    let directory = app.generated_dir().join("android");
    write_android_into(app, framework, inputs, &directory, true)
}

pub(crate) fn write_android_into(
    app: &App,
    framework: &Path,
    inputs: &Platform,
    directory: &Path,
    update_local_properties: bool,
) -> Result<()> {
    write_android_into_with_permissions(
        app,
        framework,
        inputs,
        directory,
        ANDROID_PERMISSIONS_MODULE,
        "dev.impasto.generated.permissions",
        update_local_properties,
    )
}

pub(crate) fn write_android_into_with_permissions(
    app: &App,
    framework: &Path,
    inputs: &Platform,
    directory: &Path,
    permissions_module_name: &str,
    permissions_namespace: &str,
    update_local_properties: bool,
) -> Result<()> {
    fs::create_dir_all(directory.join("kotlin"))?;
    crate::project::branding::android(app, directory)?;
    let theme = crate::project::branding::android_theme(app);
    if theme.starts_with("@style/") {
        let gradle = app.root.join("android/app/build.gradle.kts");
        let manifest = app.root.join("android/app/src/main/AndroidManifest.xml");
        if gradle.is_file() && manifest.is_file() {
            let gradle_text = fs::read_to_string(&gradle)?;
            let provides_placeholder = gradle_text.contains("impastoLaunchTheme")
                || gradle_text.contains("id(\"dev.impasto.android\")");
            anyhow::ensure!(
                provides_placeholder
                    && fs::read_to_string(&manifest)?.contains("${impastoLaunchTheme}"),
                "Declare the impastoLaunchTheme placeholder in app/build.gradle.kts (or apply id(\"dev.impasto.android\")) and reference it in the main activity's android:theme"
            );
        }
    }
    let mut settings = String::new();
    let mut calls = String::new();
    let mut modules = Vec::new();
    for plugin in &inputs.projects {
        let name = format!(":{}", plugin.gradle_module);
        let path = serde_json::to_string(&plugin.path)?;
        writeln!(
            settings,
            "include({name:?})\nproject({name:?}).projectDir = file({})",
            path.replace('$', "\\$")
        )?;
        if let Some(class) = &plugin.plugin_class {
            if let Some(features) = &plugin.features {
                let features = features
                    .iter()
                    .map(|name| format!("{name:?}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                writeln!(
                    calls,
                    "        {}.{class}.register(host, enabled = setOf({features}))",
                    plugin.package
                )?;
            } else {
                writeln!(calls, "        {}.{class}.register(host)", plugin.package)?;
            }
        }
        modules.push(name);
    }
    if android_has_generated_manifest(app, inputs) {
        let name = format!(":{permissions_module_name}");
        let project = directory.join("permissions");
        let manifest = project.join("src/main");
        fs::create_dir_all(&manifest)?;
        write(
            &project.join("build.gradle.kts"),
            &format!(
                r#"plugins {{ id("com.android.library") }}
android {{
    namespace = "{permissions_namespace}"
    compileSdk = 35
    defaultConfig {{ minSdk = 26 }}
    sourceSets.getByName("main").res.srcDir("../branding")
}}
"#
            ),
        )?;
        let xml = android_app_manifest(app, inputs)?;
        write(&manifest.join("AndroidManifest.xml"), &xml)?;
        let path = serde_json::to_string(&project)?;
        writeln!(
            settings,
            "include({name:?})\nproject({name:?}).projectDir = file({})",
            path.replace('$', "\\$")
        )?;
        modules.push(name);
    }
    write(
        &directory.join("settings-plugins.settings.gradle.kts"),
        &settings,
    )?;
    write(
        &directory.join("kotlin/GeneratedPluginRegistrant.kt"),
        &format!(
            "package dev.impasto.runner\n\nimport dev.impasto.host.ImpastoHost\n\ninternal object GeneratedPluginRegistrant {{\n    @Suppress(\"UNUSED_PARAMETER\")\n    fun register(host: ImpastoHost) {{\n{calls}    }}\n}}\n"
        ),
    )?;
    let props = [
        (
            "framework",
            framework
                .to_str()
                .context("SDK paths must be UTF-8")?
                .to_owned(),
        ),
        ("plugin.modules", modules.join(",")),
        ("applicationId", app.android_id()),
        (
            "appName",
            app.display_name.clone().unwrap_or_else(|| app.name.clone()),
        ),
        ("versionName", app.version.clone()),
        (
            "versionCode",
            app.android.version_code.unwrap_or(1).to_string(),
        ),
        ("abis", app.android.abis.join(",")),
        ("launchTheme", theme.to_owned()),
    ]
    .into_iter()
    .fold(String::new(), |mut source, (key, value)| {
        source.push_str(key);
        source.push('=');
        source.push_str(
            &value
                .replace('\\', "\\\\")
                .replace('\n', "\\n")
                .replace('\r', "\\r"),
        );
        source.push('\n');
        source
    });
    write(&directory.join("plugins.properties"), &props)?;
    if update_local_properties {
        write_android_local_properties(app, framework)?;
    }
    Ok(())
}

pub(crate) fn write_android_local_properties(app: &App, framework: &Path) -> Result<()> {
    let local = app.root.join("android/local.properties");
    if !local.parent().is_some_and(Path::is_dir) {
        return Ok(());
    }
    let mut lines = match fs::read_to_string(&local) {
        Ok(text) => text
            .lines()
            .filter(|line| !line.starts_with("impasto.sdk=") && !line.starts_with("impasto.cli="))
            .map(str::to_owned)
            .collect::<Vec<_>>(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err(error.into()),
    };
    if !lines.iter().any(|line| line.starts_with("sdk.dir="))
        && let Some(sdk) =
            std::env::var_os("ANDROID_HOME").or_else(|| std::env::var_os("ANDROID_SDK_ROOT"))
    {
        lines.push(format!(
            "sdk.dir={}",
            escape_properties_value(&sdk.to_string_lossy())
        ));
    }
    lines.push(format!(
        "impasto.sdk={}",
        escape_properties_value(&framework.display().to_string())
    ));
    if let Ok(cli_exe) = std::env::current_exe() {
        lines.push(format!(
            "impasto.cli={}",
            escape_properties_value(&cli_exe.display().to_string())
        ));
    }
    write(&local, &(lines.join("\n") + "\n"))
}

fn escape_properties_value(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
}

fn android_permission_manifest(inputs: &Platform) -> Result<String> {
    let flagged = inputs.android_permissions.iter().any(|name| {
        inputs
            .android_permission_attributes
            .get(name)
            .is_some_and(|rule| !rule.uses_permission_flags.is_empty())
    });
    let mut xml =
        String::from("<manifest xmlns:android=\"http://schemas.android.com/apk/res/android\"");
    if flagged {
        xml.push_str(" xmlns:tools=\"http://schemas.android.com/tools\"");
    }
    xml.push_str(">\n");
    for permission in &inputs.android_permissions {
        write!(xml, "    <uses-permission android:name={permission:?}")?;
        if let Some(rule) = inputs.android_permission_attributes.get(permission) {
            if let Some(max_sdk) = rule.max_sdk {
                write!(xml, " android:maxSdkVersion=\"{max_sdk}\"")?;
            }
            if !rule.uses_permission_flags.is_empty() {
                let flags = rule
                    .uses_permission_flags
                    .iter()
                    .map(String::as_str)
                    .collect::<Vec<_>>()
                    .join("|");
                write!(
                    xml,
                    " android:usesPermissionFlags={flags:?} tools:targetApi=\"s\""
                )?;
            }
        }
        xml.push_str(" />\n");
    }
    xml.push_str("</manifest>\n");
    Ok(xml)
}

fn android_app_manifest(app: &App, inputs: &Platform) -> Result<String> {
    let mut xml = android_permission_manifest(inputs)?;
    let suffix = "</manifest>\n";
    xml.truncate(xml.len() - suffix.len());
    for permission in &app.android.permissions {
        if !inputs.android_permissions.contains(permission) {
            writeln!(xml, "    <uses-permission android:name=\"{permission}\" />")?;
        }
    }
    let icon = crate::project::branding::android_icon(app);
    if icon.is_some() || !app.android.deep_links.is_empty() {
        xml.push_str("    <application");
        if let Some(icon) = icon {
            write!(xml, " android:icon=\"{icon}\" android:roundIcon=\"{icon}\"")?;
        }
        xml.push_str(">\n");
        if !app.android.deep_links.is_empty() {
            xml.push_str(
                r#"        <activity-alias android:name="dev.impasto.runner.DeepLinkActivity"
            android:targetActivity="dev.impasto.runner.MainActivity" android:exported="true">
"#,
            );
            for link in &app.android.deep_links {
                let path = link
                    .path_prefix
                    .as_deref()
                    .map_or_else(String::new, |path| {
                        format!(
                            " android:pathPrefix=\"{}\"",
                            crate::workflow::build::escape_xml(path)
                        )
                    });
                writeln!(
                    xml,
                    r#"            <intent-filter>
                <action android:name="android.intent.action.VIEW" />
                <category android:name="android.intent.category.DEFAULT" />
                <category android:name="android.intent.category.BROWSABLE" />
                <data android:scheme="{}" android:host="{}"{path} />
            </intent-filter>"#,
                    link.scheme, link.host
                )?;
            }
            xml.push_str("        </activity-alias>\n");
        }
        xml.push_str("    </application>\n");
    }
    xml.push_str(suffix);
    Ok(xml)
}

fn darwin(app: &App, target: &str, framework: &Path, inputs: &Platform) -> Result<()> {
    let dir = app.generated_dir().join("darwin").join(target);
    write_darwin_into(app, target, framework, inputs, &dir)
}

pub(crate) fn write_darwin_into(
    app: &App,
    target: &str,
    framework: &Path,
    inputs: &Platform,
    dir: &Path,
) -> Result<()> {
    let package = dir.join("ImpastoGeneratedPlugins");
    let sources = package.join("Sources/ImpastoGeneratedPlugins");
    fs::create_dir_all(&sources)?;
    let aliases = dir.join("packages");
    fs::create_dir_all(&aliases)?;
    let host = framework
        .join("crates/embedder")
        .join(target)
        .join("ImpastoHost");
    let host_path = swift_string(host.to_str().context("SwiftPM host paths must be UTF-8")?);
    let mut packages = format!("        .package(path: {host_path}),\n");
    let mut products = String::from(
        "                .product(name: \"ImpastoHost\", package: \"ImpastoHost\"),\n",
    );
    let mut imports = String::from("@_exported import ImpastoHost\n");
    let mut calls = String::new();
    let mut startup = String::new();
    for plugin in &inputs.projects {
        let alias = aliases.join(&plugin.package);
        symlink(&plugin.path, &alias)?;
        let path = swift_string(
            alias
                .to_str()
                .context("SwiftPM plugin paths must be UTF-8")?,
        );
        let identity = swift_string(&plugin.package);
        let product = swift_string(&plugin.package);
        writeln!(packages, "        .package(path: {path}),")?;
        writeln!(
            products,
            "                .product(name: {product}, package: {identity}),"
        )?;
        writeln!(imports, "import {}", plugin.module)?;
        let class = plugin
            .plugin_class
            .as_deref()
            .context("Missing Swift plugin registrar class")?;
        if let Some(prepare) = &plugin.prepare {
            writeln!(startup, "        {}.{class}.{prepare}()", plugin.module)?;
        }
        if let Some(features) = &plugin.features {
            let mut feature_products = BTreeSet::new();
            let mut feature_modules = BTreeSet::new();
            let mut registrars = Vec::new();
            for feature in &plugin.swift_features {
                if feature_products.insert(&feature.product) {
                    let product = swift_string(&feature.product);
                    writeln!(
                        products,
                        "                .product(name: {product}, package: {identity}),"
                    )?;
                }
                if feature_modules.insert(&feature.module) {
                    writeln!(imports, "import {}", feature.module)?;
                }
                registrars.push(format!("{}.{}.self", feature.module, feature.registrar));
            }
            let names = features
                .iter()
                .map(|name| swift_string(name))
                .collect::<Vec<_>>()
                .join(", ");
            let registrars = registrars.join(", ");
            writeln!(
                calls,
                "        {}.{class}.register(with: host, enabled: [{names}], registrars: [{registrars}])",
                plugin.module
            )?;
        } else {
            writeln!(
                calls,
                "        {}.{class}.register(with: host)",
                plugin.module
            )?;
        }
    }
    for entry in fs::read_dir(&aliases)? {
        let entry = entry?;
        if entry.file_type()?.is_symlink()
            && !inputs
                .projects
                .iter()
                .any(|plugin| entry.file_name() == plugin.package.as_str())
        {
            fs::remove_file(entry.path())?;
        }
    }
    let platform = if target == "ios" {
        ".iOS(.v15)"
    } else {
        ".macOS(.v13)"
    };
    write(
        &package.join("Package.swift"),
        &format!(
            r#"// swift-tools-version: 5.9
import PackageDescription

let package = Package(
    name: "ImpastoGeneratedPlugins",
    platforms: [{platform}],
    products: [.library(name: "ImpastoGeneratedPlugins", targets: ["ImpastoGeneratedPlugins"])],
    dependencies: [
{packages}    ],
    targets: [
        .target(
            name: "ImpastoGeneratedPlugins",
            dependencies: [
{products}            ]
        ),
    ]
)
"#
        ),
    )?;
    let install = if target == "ios" {
        "\n@_silgen_name(\"impasto_install_app_plugins\")\nprivate func installRustPlugins() -> Bool\n"
    } else {
        ""
    };
    let prepare = if target == "ios" {
        format!(
            "    public static func prepare() -> Bool {{\n{startup}        return installRustPlugins()\n    }}\n\n"
        )
    } else {
        String::new()
    };
    write(
        &sources.join("GeneratedPluginRegistrant.swift"),
        &format!(
            "{imports}{install}\n@MainActor\npublic enum GeneratedPluginRegistrant {{\n{prepare}    public static func register(with host: ImpastoHost) {{\n{calls}    }}\n}}\n"
        ),
    )?;
    let (bundle_id, build_number, signing) = if target == "ios" {
        (
            crate::platforms::ios::bundle_id(app),
            app.ios.build_number.unwrap_or(1),
            "",
        )
    } else {
        (app.macos_id(), 1, "CODE_SIGN_IDENTITY = -\n")
    };
    write(
        &dir.join("Generated.xcconfig"),
        &format!(
            "PRODUCT_BUNDLE_IDENTIFIER = {bundle_id}\nMARKETING_VERSION = {}\nCURRENT_PROJECT_VERSION = {build_number}\n{signing}",
            app.version,
        ),
    )
}

/// Mirror the editable shell for a flavored build so Xcode can resolve its
/// local Swift package and configs without changing the checked-in project.
pub(crate) fn darwin_build_project(app: &App, platform: &str, build: &Path) -> Result<PathBuf> {
    let original = app.root.join(platform);
    if app.flavor.is_none() {
        return Ok(original);
    }
    let shell = build.join("shell");
    fs::create_dir_all(&shell)?;
    let glue = app.generated_dir().join("darwin").join(platform);
    let relative_to_root: PathBuf = shell
        .strip_prefix(&app.root)?
        .components()
        .map(|_| "..")
        .collect();
    let source_package = format!("../.impasto/darwin/{platform}/ImpastoGeneratedPlugins");
    let package = relative_to_root
        .join(glue.strip_prefix(&app.root)?)
        .join("ImpastoGeneratedPlugins");
    let package = serde_json::to_string(&package)?;
    for entry in fs::read_dir(&original)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == "Runner.xcodeproj" {
            let project = shell.join(&name);
            crate::workflow::build::copy_tree(&entry.path(), &project, &["xcuserdata"])?;
            let file = project.join("project.pbxproj");
            let text = fs::read_to_string(&file)?
                .replace(&format!("\"{source_package}\""), &package)
                .replace(&source_package, &package);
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
                        &format!("../../.impasto/darwin/{platform}/"),
                        &format!("{}/", glue.display()),
                    );
                    write(&path, &text)?;
                }
            }
        } else if !shell.join(&name).exists() {
            symlink(&entry.path(), &shell.join(&name))?;
        }
    }
    Ok(shell)
}

fn swift_string(value: &str) -> String {
    let escaped = value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r");
    format!("\"{escaped}\"")
}

#[cfg(unix)]
fn symlink(source: &Path, alias: &Path) -> Result<()> {
    if fs::read_link(alias)
        .as_deref()
        .is_ok_and(|current| current == source)
    {
        return Ok(());
    }
    if fs::symlink_metadata(alias).is_ok() {
        fs::remove_file(alias)?;
    }
    std::os::unix::fs::symlink(source, alias)?;
    Ok(())
}

#[cfg(windows)]
fn symlink(source: &Path, alias: &Path) -> Result<()> {
    if fs::read_link(alias)
        .as_deref()
        .is_ok_and(|current| current == source)
    {
        return Ok(());
    }
    if fs::symlink_metadata(alias).is_ok() {
        fs::remove_dir(alias)?;
    }
    std::os::windows::fs::symlink_dir(source, alias)?;
    Ok(())
}
