//! Synchronizes generated platform imports and TypeScript contracts for an app.

use std::{
    collections::BTreeMap,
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
        || app.branding.has_launch_color()
}

pub fn run_with_policy_in(
    root: &Path,
    platform: Option<&str>,
    flavor: Option<&str>,
    mode: crate::workflow::plan::BuildMode,
    policy: crate::workflow::request::ResolutionPolicy,
) -> Result<()> {
    crate::workflow::assemble::ensure_not_in_assemble("sync")?;
    if !root.join("app.toml").is_file() && root.join("plugin.toml").is_file() {
        anyhow::ensure!(flavor.is_none(), "--flavor applies only to applications");
        return sync_with_options(
            &App::for_plugin_with_policy(root.to_path_buf(), policy)?,
            platform,
            mode,
            policy,
        );
    }
    let app = App::in_dir_flavor_with_policy(root, flavor, policy)?;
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
    policy: crate::workflow::request::ResolutionPolicy,
) -> Result<()> {
    crate::project::toolchain::with_network_policy(policy.network, || {
        sync_with_options_inner(app, target, mode, policy)
    })
}

fn sync_with_options_inner(
    app: &App,
    target: Option<&str>,
    mode: crate::workflow::plan::BuildMode,
    policy: crate::workflow::request::ResolutionPolicy,
) -> Result<()> {
    let targets: Vec<String> = if let Some(target) = target {
        app.require(target)?;
        vec![target.to_owned()]
    } else {
        app.targets.clone()
    };
    let active_target = target
        .or_else(|| app.targets.first().map(String::as_str))
        .context("Project declares no targets")?;
    let sdk = crate::project::sdk::resolve_with_policy(policy.network)?;
    let fingerprint = crate::workflow::plan::sdk_fingerprint(&sdk);
    let is_app = app.root.join("app.toml").is_file();

    for target in &targets {
        let native = plugins::prepare_with_active_target(app, target, active_target, false)?;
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
                let bundle_options = javascript::bundler::BundleOptions {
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
                let linked = javascript::bundler::bundle(bundle_options)?;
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
        let plan_ref = crate::workflow::plan::publish_plan(app, &sdk, &graph, &descriptors, &plan)?;
        if matches!(
            target_platform,
            plugins::graph::TargetPlatform::Ios | plugins::graph::TargetPlatform::Macos
        ) {
            let darwin_platform = crate::platforms::darwin::DarwinPlatform::parse(target)?;
            let dir = app.generated_dir().join("darwin").join(target);
            let entitlements = if darwin_platform == crate::platforms::darwin::DarwinPlatform::Ios {
                crate::platforms::darwin::info_plist::write_ios_entitlements(&dir, &app.ios)?
            } else {
                None
            };
            let toolchain = crate::platforms::darwin::xcconfig::ToolchainPaths::detect()?;
            crate::platforms::darwin::xcconfig::write_sync_xcconfigs(
                &crate::platforms::darwin::xcconfig::SyncXcconfigOptions {
                    app,
                    platform: darwin_platform,
                    sdk_root: &sdk.framework,
                    plan_view_path: &plan_ref.view_path,
                    toolchain: &toolchain,
                    entitlements_path: entitlements.as_deref(),
                },
                &dir,
            )?;
        }
    }
    Ok(())
}

pub(crate) fn typescript(
    app: &App,
    framework: &Path,
    target: &str,
    active_target: &str,
    entries: &BTreeMap<String, PathBuf>,
    types: &[PathBuf],
) -> Result<()> {
    let mut paths = Map::new();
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
    let target_dir = type_root.join(target);
    fs::create_dir_all(&target_dir)?;
    let target_config = json!({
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
    write(
        &target_dir.join("tsconfig.target.json"),
        &serde_json::to_string_pretty(&target_config)?,
    )?;
    let file = if app.root.join("plugin.toml").is_file() && !app.root.join("app.toml").is_file() {
        "tsconfig.plugin.json"
    } else {
        "tsconfig.generated.json"
    };
    let generated_config = json!({
        "extends": format!("./types/{active_target}/tsconfig.target.json"),
    });
    write(
        &generated.join(file),
        &serde_json::to_string_pretty(&generated_config)?,
    )
}

pub(crate) fn write_builtin_types(types: &Path) -> Result<Map<String, Value>> {
    use std::collections::BTreeSet;

    let impasto_dir = types.join("impasto");
    fs::create_dir_all(&impasto_dir)?;
    let mut written = BTreeSet::new();
    for (file, content) in javascript::session::type_definitions() {
        let dest = types.join(file);
        write(&dest, &content)?;
        if let Ok(canon) = dest.canonicalize() {
            written.insert(canon);
        }
    }
    for entry in fs::read_dir(&impasto_dir)? {
        let entry = entry?;
        let path = entry.path();
        if !path.is_file() || path.extension().and_then(|ext| ext.to_str()) != Some("ts") {
            continue;
        }
        let is_current = path
            .canonicalize()
            .is_ok_and(|canon| written.contains(&canon));
        if !is_current {
            fs::remove_file(&path)?;
        }
    }
    Ok(Map::from_iter([
        (
            "impasto".to_owned(),
            json!([impasto_dir.join("index.d.ts")]),
        ),
        (
            "impasto/motion".to_owned(),
            json!([impasto_dir.join("motion.d.ts")]),
        ),
        (
            "impasto/canvas".to_owned(),
            json!([impasto_dir.join("canvas.d.ts")]),
        ),
        (
            "impasto/debug".to_owned(),
            json!([impasto_dir.join("debug.d.ts")]),
        ),
        ("impasto/*".to_owned(), json!([impasto_dir.join("*")])),
    ]))
}

pub(crate) fn builtin_type_files(types: &Path, framework: &Path) -> [PathBuf; 4] {
    [
        types.join("impasto/globals.d.ts"),
        types.join("impasto/jsx-runtime.d.ts"),
        framework.join("crates/cli/src/testing/test.d.ts"),
        framework.join("crates/javascript/assets.d.ts"),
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
        let ty = javascript::bundler::define_type(&expression);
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
    let shaders = javascript::bundler::shader_types(app)?;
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
        "ohos" => ohos(app, framework, inputs),
        _ => anyhow::bail!("Unknown platform {target}"),
    }
}

fn ohos(app: &App, framework: &Path, inputs: &Platform) -> Result<()> {
    let generated = app.generated_dir().join("ohos");
    fs::create_dir_all(&generated)?;
    let host_src = framework.join("crates/embedder/ohos/host");
    let host_link = generated.join("host");
    if host_src.is_dir() {
        let _ = fs::remove_file(&host_link);
        if host_link.is_dir() {
            let _ = fs::remove_dir_all(&host_link);
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(host_src.canonicalize().unwrap_or(host_src), &host_link)?;
        #[cfg(not(unix))]
        crate::workflow::build::copy_tree(&host_src, &host_link, &[])?;
    }
    let mut imports = String::new();
    let mut calls = String::new();
    let mut manifest = Vec::new();
    for plugin in &inputs.projects {
        manifest.push(json!({
            "package": plugin.package,
            "module": plugin.module,
            "path": plugin.path,
            "pluginClass": plugin.plugin_class,
        }));
        if let Some(class) = &plugin.plugin_class {
            let _ = writeln!(imports, "import {{ {class} }} from {:?};", plugin.package);
            let _ = writeln!(calls, "  runtime.registerPlugin(new {class}());");
        }
    }
    let registrant = format!(
        "// Generated by impasto sync --platform ohos.\nimport {{ ImpastoRuntime }} from '@impasto/host';\n{imports}\nexport function registerGeneratedPlugins(runtime: ImpastoRuntime): void {{\n{calls}}}\n"
    );
    write(
        &generated.join("GeneratedPluginRegistrant.ets"),
        &registrant,
    )?;
    let deep_links: Vec<Value> = app
        .ohos
        .deep_links
        .iter()
        .map(|link| {
            json!({
                "scheme": link.scheme,
                "host": link.host,
                "pathPrefix": link.path_prefix,
            })
        })
        .collect();
    write(
        &generated.join("plugins.json"),
        &serde_json::to_string_pretty(&json!({
            "bundleName": app.ohos_bundle_name(),
            "plugins": manifest,
            "permissions": app.ohos.permissions,
            "deepLinks": deep_links,
        }))?,
    )?;
    let app_registrant = app
        .root
        .join("ohos/entry/src/main/ets/generated/GeneratedPluginRegistrant.ets");
    if app_registrant.parent().is_some_and(Path::is_dir) {
        write(&app_registrant, &registrant)?;
    }
    Ok(())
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
    if app.branding.has_launch_color() {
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
                    "        {}.{class}.register(runtime, enabled = setOf({features}))",
                    plugin.package
                )?;
            } else {
                writeln!(
                    calls,
                    "        {}.{class}.register(runtime)",
                    plugin.package
                )?;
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
            "package dev.impasto.runner\n\nimport dev.impasto.host.ImpastoRuntime\n\ninternal object GeneratedPluginRegistrant {{\n    @Suppress(\"UNUSED_PARAMETER\")\n    fun register(runtime: ImpastoRuntime) {{\n{calls}    }}\n}}\n"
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
            let target_activity = resolve_android_main_activity(app);
            writeln!(
                xml,
                r#"        <activity-alias android:name="dev.impasto.runner.DeepLinkActivity"
            android:targetActivity="{target_activity}" android:exported="true">"#
            )?;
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

fn resolve_android_main_activity(app: &App) -> String {
    let manifest_path = app.root.join("android/app/src/main/AndroidManifest.xml");
    let gradle_path = app.root.join("android/app/build.gradle.kts");
    let namespace = fs::read_to_string(&gradle_path)
        .ok()
        .and_then(|text| parse_gradle_namespace(&text));
    if let Ok(manifest) = fs::read_to_string(&manifest_path)
        && let Some(name) = parse_manifest_main_activity(&manifest)
    {
        if name.starts_with('.') {
            if let Some(ns) = namespace {
                return format!("{ns}{name}");
            }
            return format!("{}{name}", app.android_id());
        }
        return name;
    }
    namespace.map_or_else(
        || "dev.impasto.runner.MainActivity".to_owned(),
        |ns| format!("{ns}.MainActivity"),
    )
}

fn parse_gradle_namespace(gradle: &str) -> Option<String> {
    for line in gradle.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("namespace") {
            let rest = rest.trim_start();
            if let Some(rest) = rest.strip_prefix('=') {
                let value = rest.trim().trim_matches('"');
                if !value.is_empty() {
                    return Some(value.to_owned());
                }
            }
        }
    }
    None
}

fn parse_manifest_main_activity(manifest: &str) -> Option<String> {
    let activity_pos = manifest.find("<activity")?;
    let after = &manifest[activity_pos..];
    let tag_end = after.find('>')?;
    let tag = &after[..tag_end];
    let attr = "android:name=\"";
    let start = tag.find(attr)? + attr.len();
    let end = tag[start..].find('"')?;
    let name = &tag[start..start + end];
    (!name.is_empty()).then(|| name.to_owned())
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
    let platform = crate::platforms::darwin::DarwinPlatform::parse(target)?;
    let sdk_host_dir = framework.join("crates/embedder").join(target);
    crate::platforms::darwin::swiftpm::generate_plugins_package(
        platform,
        &inputs.projects,
        dir,
        &crate::platforms::darwin::swiftpm::PluginsPackageOptions {
            host_mode: crate::platforms::darwin::swiftpm::SwiftHostMode::SourceMirror {
                sdk_host_dir,
            },
            linker_flags: Vec::new(),
            copy_plugin_sources: false,
            package_at_root: false,
        },
    )?;
    let entitlements = if platform == crate::platforms::darwin::DarwinPlatform::Ios {
        crate::platforms::darwin::info_plist::write_ios_entitlements(dir, &app.ios)?
    } else {
        None
    };
    let toolchain = crate::platforms::darwin::xcconfig::ToolchainPaths::detect()?;
    let plan_view_path = crate::workflow::plan::view_pointer_path(
        &app.shared_generated_dir(),
        platform.target_platform(),
        app.flavor.as_deref(),
        crate::workflow::plan::BuildMode::Debug,
    );
    crate::platforms::darwin::xcconfig::write_sync_xcconfigs(
        &crate::platforms::darwin::xcconfig::SyncXcconfigOptions {
            app,
            platform,
            sdk_root: framework,
            plan_view_path: &plan_view_path,
            toolchain: &toolchain,
            entitlements_path: entitlements.as_deref(),
        },
        dir,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typescript_isolates_per_target_configs_and_preserves_active_target() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().join("app");
        fs::create_dir_all(root.join("src"))?;
        fs::write(root.join("src/main.tsx"), "")?;
        fs::write(
            root.join("app.toml"),
            r#"
name = "ts-views"
version = "0.1.0"
targets = ["ios", "android"]
"#,
        )?;
        let app = App::load(&root)?;
        let framework = crate::project::toolchain::framework()?;

        let ios_dts = app.generated_dir().join("types/ios/module-0.d.ts");
        let android_dts = app.generated_dir().join("types/android/module-0.d.ts");
        fs::create_dir_all(ios_dts.parent().context("ios parent")?)?;
        fs::create_dir_all(android_dts.parent().context("android parent")?)?;
        fs::write(&ios_dts, "declare module '@test/ios' {}\n")?;
        fs::write(&android_dts, "declare module '@test/android' {}\n")?;

        let ios_entries = BTreeMap::from([("@test/ios".to_owned(), ios_dts.clone())]);
        let android_entries = BTreeMap::from([("@test/android".to_owned(), android_dts.clone())]);

        // Syncing all platforms in order: active_target stays app.targets[0] ("ios").
        typescript(
            &app,
            &framework,
            "ios",
            "ios",
            &ios_entries,
            std::slice::from_ref(&ios_dts),
        )?;
        typescript(
            &app,
            &framework,
            "android",
            "ios",
            &android_entries,
            std::slice::from_ref(&android_dts),
        )?;

        let ios_cfg: Value = serde_json::from_slice(&fs::read(
            app.generated_dir().join("types/ios/tsconfig.target.json"),
        )?)?;
        let android_cfg: Value = serde_json::from_slice(&fs::read(
            app.generated_dir()
                .join("types/android/tsconfig.target.json"),
        )?)?;
        let generated_cfg: Value = serde_json::from_slice(&fs::read(
            app.generated_dir().join("tsconfig.generated.json"),
        )?)?;

        assert!(
            ios_cfg["compilerOptions"]["paths"]
                .get("@test/ios")
                .is_some()
        );
        assert!(
            ios_cfg["compilerOptions"]["paths"]
                .get("@test/android")
                .is_none()
        );
        assert!(
            android_cfg["compilerOptions"]["paths"]
                .get("@test/android")
                .is_some()
        );
        assert!(
            android_cfg["compilerOptions"]["paths"]
                .get("@test/ios")
                .is_none()
        );
        assert_eq!(generated_cfg["extends"], "./types/ios/tsconfig.target.json");

        // Explicitly selecting --platform android switches tsconfig.generated.json
        // without clobbering iOS's tsconfig.target.json.
        typescript(
            &app,
            &framework,
            "android",
            "android",
            &android_entries,
            &[android_dts],
        )?;
        let generated_cfg: Value = serde_json::from_slice(&fs::read(
            app.generated_dir().join("tsconfig.generated.json"),
        )?)?;
        assert_eq!(
            generated_cfg["extends"],
            "./types/android/tsconfig.target.json"
        );
        let ios_cfg_after: Value = serde_json::from_slice(&fs::read(
            app.generated_dir().join("types/ios/tsconfig.target.json"),
        )?)?;
        assert_eq!(ios_cfg_after, ios_cfg);
        Ok(())
    }

    #[test]
    fn write_builtin_types_emits_split_modules_and_prunes_stale_dts() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let types = dir.path().join("types");
        let stale = types.join("impasto/legacy.d.ts");
        fs::create_dir_all(stale.parent().context("impasto dir")?)?;
        fs::write(&stale, "export {};\n")?;

        let paths = write_builtin_types(&types)?;
        assert!(!stale.exists(), "stale declaration must be removed");
        for (module, file) in [
            ("impasto", "index.d.ts"),
            ("impasto/motion", "motion.d.ts"),
            ("impasto/canvas", "canvas.d.ts"),
            ("impasto/debug", "debug.d.ts"),
        ] {
            assert!(
                paths.contains_key(module),
                "missing paths entry for {module}"
            );
            assert!(
                types.join("impasto").join(file).is_file(),
                "missing emitted declaration {file}"
            );
        }
        assert!(paths.contains_key("impasto/*"));
        for extra in ["types.d.ts", "jsx-runtime.d.ts", "globals.d.ts"] {
            assert!(
                types.join("impasto").join(extra).is_file(),
                "missing emitted declaration {extra}"
            );
        }
        Ok(())
    }
}
