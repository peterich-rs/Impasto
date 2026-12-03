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
    app::App,
    plugins::{self, Platform, write},
};

pub(crate) const ANDROID_PERMISSIONS_MODULE: &str = "impasto-generated-permissions";

pub(crate) fn android_has_generated_manifest(app: &App, inputs: &Platform) -> bool {
    !inputs.android_permissions.is_empty()
        || !app.android.permissions.is_empty()
        || !app.android.deep_links.is_empty()
        || crate::branding::android_icon(app).is_some()
        || crate::branding::android_theme(app).starts_with("@style/")
}

pub fn run(platform: Option<&str>, flavor: Option<&str>) -> Result<()> {
    let root = std::env::current_dir()?;
    if !root.join("app.toml").is_file() && root.join("plugin.toml").is_file() {
        anyhow::ensure!(flavor.is_none(), "--flavor 只适用于应用");
        return sync(&App::for_plugin(root)?, platform);
    }
    let app = App::current_flavor(flavor)?;
    crate::create::scaffold(&app)?;
    sync(&app, platform)
}

pub(crate) fn sync(app: &App, target: Option<&str>) -> Result<()> {
    if let Some(target) = target {
        app.require(target)?;
        plugins::prepare(app, target, false)?;
    } else {
        for target in &app.targets {
            plugins::prepare(app, target, false)?;
        }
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
    paths.insert(
        "solid-js".into(),
        json!([packages.join("reactive/src/api.d.ts")]),
    );
    paths.insert(
        "solid-js/jsx-runtime".into(),
        json!([packages.join("solid-renderer/src/jsx.ts")]),
    );
    paths.extend(
        entries
            .iter()
            .map(|(name, path)| (name.clone(), json!([path]))),
    );
    let [token_types, i18n_types, shader_types, define_types] = development_types(app)?;
    let generated = app.generated_dir();
    let shader_root = generated.join("types/shaders");
    let files = types
        .iter()
        .cloned()
        .chain([
            packages.join("reactive/src/modules.d.ts"),
            packages.join("solid-renderer/src/jsx.ts"),
            framework.join("crates/testing/src/test.d.ts"),
            framework.join("crates/bundler/assets.d.ts"),
            shader_types,
            token_types,
            i18n_types,
            define_types,
        ])
        .collect::<Vec<_>>();
    let config = json!({
        "compilerOptions": {
            "target": "ES2022", "module": "ESNext", "moduleResolution": "Bundler",
            "jsx": "preserve", "jsxImportSource": "solid-js", "noEmit": true,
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

pub(crate) fn refresh_development_types(app: &App, paths: &[PathBuf]) -> Result<()> {
    let root = &app.root;
    let types = app.generated_dir().join("types");
    let theme = paths.iter().any(|path| path == &root.join("src/theme.ts"));
    let locales = paths
        .iter()
        .any(|path| path.starts_with(root.join("locales")));
    let shaders = paths.iter().any(|path| {
        path.extension()
            .is_some_and(|extension| extension == "wgsl")
    });
    if theme || locales || shaders {
        fs::create_dir_all(&types)?;
    }
    if theme {
        write(&types.join("tokens.d.ts"), &theme_types(root)?)?;
    }
    if locales {
        write(
            &types.join("i18n.d.ts"),
            &bundler::i18n::declarations(root)?,
        )?;
    }
    if shaders {
        write_shader_types(root, &types)?;
    }
    Ok(())
}

fn development_types(app: &App) -> Result<[PathBuf; 4]> {
    let types = app.generated_dir().join("types");
    fs::create_dir_all(&types)?;
    let token_types = types.join("tokens.d.ts");
    let i18n_types = types.join("i18n.d.ts");
    write(&token_types, &theme_types(&app.root)?)?;
    write(&i18n_types, &bundler::i18n::declarations(&app.root)?)?;
    Ok([
        token_types,
        i18n_types,
        write_shader_types(&app.root, &types)?,
        write_defines_dts(app, &types)?,
    ])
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

fn theme_types(app: &Path) -> Result<String> {
    let tokens = bundler::ThemeTokens::load(app)?;
    let mut output = r#"// Generated by Impasto.
import type { Theme } from "@impasto/solid-ui";
type Keys<T> = Extract<keyof T, string>;
type ThemeColors = Record<Keys<Theme["color"]> | "foreground" | "white" | "black" | "transparent", true>;
type ThemeLengths = Record<
  `space.${Keys<Theme["space"]>}` | `shape.${Keys<Theme["shape"]>}`
  | `typography.${Keys<Theme["typography"]>}.size`
  | `radius.${"none" | "sm" | "md" | "lg" | "xl" | "2xl" | "full"}`
  | `text.${"xs" | "sm" | "base" | "lg" | "xl" | "2xl" | "3xl" | "4xl"}`, true>;
declare global {
"#
    .to_owned();
    for (kind, base, names) in [
        ("Color", "ThemeColors", tokens.colors),
        ("Length", "ThemeLengths", tokens.lengths),
    ] {
        writeln!(output, "  interface Impasto{kind}Tokens extends {base} {{")?;
        for name in names {
            writeln!(output, "    {}: true;", serde_json::to_string(&name)?)?;
        }
        output.push_str("  }\n");
    }
    output.push_str("}\n");
    Ok(output)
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
        } else if path.to_string_lossy().ends_with(".d.wgsl.ts")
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
        _ => anyhow::bail!("未知平台 {target}"),
    }
}

fn android(app: &App, framework: &Path, inputs: &Platform) -> Result<()> {
    let directory = app.generated_dir().join("android");
    fs::create_dir_all(directory.join("kotlin"))?;
    crate::branding::android(app, &directory)?;
    let theme = crate::branding::android_theme(app);
    if theme.starts_with("@style/") {
        let gradle = app.root.join("android/app/build.gradle.kts");
        let manifest = app.root.join("android/app/src/main/AndroidManifest.xml");
        if gradle.is_file() && manifest.is_file() {
            anyhow::ensure!(
                fs::read_to_string(&gradle)?.contains("impastoLaunchTheme")
                    && fs::read_to_string(&manifest)?.contains("${impastoLaunchTheme}"),
                "Android 壳需要在 app/build.gradle.kts 声明 impastoLaunchTheme placeholder，并在主 Activity 的 android:theme 引用"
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
        let name = format!(":{ANDROID_PERMISSIONS_MODULE}");
        let project = directory.join("permissions");
        let manifest = project.join("src/main");
        fs::create_dir_all(&manifest)?;
        write(
            &project.join("build.gradle.kts"),
            r#"plugins { id("com.android.library") }
android {
    namespace = "dev.impasto.generated.permissions"
    compileSdk = 35
    defaultConfig { minSdk = 24 }
    sourceSets.getByName("main").res.srcDir("../branding")
}
"#,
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
            framework.to_str().context("SDK 路径需要 UTF-8")?.to_owned(),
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
    let local = app.root.join("android/local.properties");
    if local.parent().is_some_and(Path::is_dir) {
        let mut lines = match fs::read_to_string(&local) {
            Ok(text) => text
                .lines()
                .filter(|line| !line.starts_with("impasto.sdk="))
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
                sdk.to_string_lossy().replace('\\', "\\\\")
            ));
        }
        lines.push(format!(
            "impasto.sdk={}",
            framework.display().to_string().replace('\\', "\\\\")
        ));
        write(&local, &(lines.join("\n") + "\n"))?;
    }
    Ok(())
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
    let icon = crate::branding::android_icon(app);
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
                        format!(" android:pathPrefix=\"{}\"", crate::build::escape_xml(path))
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
    let package = dir.join("ImpastoGeneratedPlugins");
    let sources = package.join("Sources/ImpastoGeneratedPlugins");
    fs::create_dir_all(&sources)?;
    let aliases = dir.join("packages");
    fs::create_dir_all(&aliases)?;
    let host = framework
        .join("crates/embedder")
        .join(target)
        .join("ImpastoHost");
    let host_path = swift_string(host.to_str().context("SwiftPM 宿主路径需要 UTF-8")?);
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
        let path = swift_string(alias.to_str().context("SwiftPM 插件路径需要 UTF-8")?);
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
            .context("缺少 Swift 插件注册类")?;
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
            crate::ios::bundle_id(app),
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
            crate::build::copy_tree(&entry.path(), &project, &["xcuserdata"])?;
            let file = project.join("project.pbxproj");
            let text = fs::read_to_string(&file)?
                .replace(&format!("\"{source_package}\""), &package)
                .replace(&source_package, &package);
            write(&file, &text)?;
        } else if name == "Config" {
            let configs = shell.join(&name);
            crate::build::copy_tree(&entry.path(), &configs, &[])?;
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
