use crate::{
    platforms::ios,
    project::app::{App, validate_name},
    project::branding::{self, NativeAssetsSpec},
    project::sync,
    project::toolchain,
    workflow::build::{copy_tree, escape_xml},
};
use anyhow::{Context, Result, bail};
use std::{collections::BTreeSet, fmt::Write as _, fs, path::Path};

const TSCONFIG: &str = "{\n  \"extends\": \"./.impasto/tsconfig.generated.json\"\n}\n";
const DEFAULT_ORG: &str = "dev.impasto";
const DEFAULT_PLATFORMS: [&str; 3] = ["macos", "android", "ios"];
const DEFAULT_LOGO_PNG: &[u8] = include_bytes!("../../templates/app/logo.png");

/// Options for scaffolding a new Impasto application.
pub(crate) struct CreateOptions<'a> {
    pub(crate) with_rust: bool,
    pub(crate) org: &'a str,
    pub(crate) platforms: &'a [String],
}

pub(crate) fn create(parent: &Path, name: &str, options: CreateOptions<'_>) -> Result<()> {
    validate_name(name)?;
    validate_org(options.org)?;
    let platforms = normalize_platforms(options.platforms)?;
    let root = parent.join(name);
    let root = root.as_path();
    if root.exists() {
        bail!("{} already exists", root.display());
    }
    fs::create_dir(root)?;
    fs::create_dir(root.join("src"))?;
    fs::create_dir(root.join("tests"))?;
    fs::create_dir(root.join("assets"))?;
    fs::write(root.join("assets/logo.png"), DEFAULT_LOGO_PNG)?;
    fs::write(
        root.join("app.toml"),
        format_app_manifest(name, options.org, &platforms)?,
    )?;
    fs::write(
        root.join("src/main.tsx"),
        include_str!("../../templates/app/main.tsx"),
    )?;
    fs::write(
        root.join("src/App.tsx"),
        include_str!("../../templates/app/blank.tsx"),
    )?;
    fs::write(
        root.join("tests/app.test.tsx"),
        include_str!("../../templates/app/app.test.tsx"),
    )?;
    let app = App::load(root)?;
    if options.with_rust {
        rust_crate(&app)?;
    }
    let app = App::load(root)?;
    scaffold(&app)?;
    sync::sync(&app, None)
}

fn validate_org(org: &str) -> Result<()> {
    if !org.contains('.')
        || !org.split('.').all(|part| {
            part.starts_with(|ch: char| ch.is_ascii_lowercase())
                && part
                    .chars()
                    .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit())
        })
    {
        bail!(
            "--org must be a lowercase reverse-domain identifier (for example, com.example): {org:?}"
        );
    }
    Ok(())
}

fn normalize_platforms(platforms: &[String]) -> Result<Vec<String>> {
    let selected: Vec<String> = if platforms.is_empty() {
        DEFAULT_PLATFORMS.into_iter().map(str::to_owned).collect()
    } else {
        platforms.to_vec()
    };
    let unique: BTreeSet<&str> = selected.iter().map(String::as_str).collect();
    if unique.len() != selected.len()
        || unique
            .iter()
            .any(|name| !matches!(*name, "ios" | "android" | "macos"))
    {
        bail!("--platforms expects unique values from ios, android, and macos");
    }
    Ok(selected)
}

fn format_app_manifest(name: &str, org: &str, platforms: &[String]) -> Result<String> {
    let mut manifest = format!("name = \"{name}\"\nversion = \"0.1.0\"\ntargets = {platforms:?}\n");
    if org != DEFAULT_ORG {
        let android_id = format!("{org}.{}", name.replace('-', "_"));
        let apple_id = format!("{org}.{}", name.replace('_', "-"));
        if platforms.iter().any(|target| target == "android") {
            writeln!(manifest, "\n[android]\napplication_id = \"{android_id}\"")?;
        }
        if platforms.iter().any(|target| target == "ios") {
            writeln!(manifest, "\n[ios]\nbundle_id = \"{apple_id}\"")?;
        }
        if platforms.iter().any(|target| target == "macos") {
            writeln!(manifest, "\n[macos]\nbundle_id = \"{apple_id}\"")?;
        }
    }
    manifest.push_str("\n[dependencies]\n");
    Ok(manifest)
}

pub fn init_rust_in(root: &Path) -> Result<()> {
    let app = App::in_dir(root)?;
    rust_crate(&app)?;
    sync::sync(&App::load(&app.root)?, None)
}

pub(crate) fn rust_crate(app: &App) -> Result<()> {
    let rust = app.root.join("rust");
    if rust.exists() {
        bail!("{} already exists", rust.display());
    }
    fs::create_dir_all(rust.join("src"))?;
    fs::write(
        rust.join("Cargo.toml"),
        format!(
            "[package]\nname = {:?}\nversion = {:?}\nedition = \"2024\"\npublish = false\n\n[dependencies]\nimpasto = {{ version = {:?}, registry = \"impasto\" }}\n",
            format!("{}-native", app.name),
            app.version,
            impasto::VERSION
        ),
    )?;
    fs::write(
        rust.join("src/lib.rs"),
        format!(
            "#[impasto::module(name = \"App\", specifier = \"@app/{}/native\")]\nstruct App;\n\n#[impasto::export]\nimpl App {{\n    pub fn greet() -> String {{\n        \"Hello from Rust\".into()\n    }}\n}}\n\npub fn register(registrar: &mut impasto::PluginRegistrar) {{\n    registrar.add(App::plugin());\n}}\n",
            app.name,
        ),
    )?;
    Ok(())
}

pub(crate) fn scaffold(app: &App) -> Result<()> {
    let _lock = ios::lock_directory(&app.shared_generated_dir().join("scaffold"))?;
    let framework = toolchain::framework()?;
    write_new(
        &app.root.join(".gitignore"),
        "node_modules/\n.impasto/\n.cargo/config.toml\nrust/Cargo.lock\nbuild/\n.gradle/\n.kotlin/\nlocal.properties\nxcuserdata/\n",
    )?;
    write_new(&app.root.join("tsconfig.json"), TSCONFIG)?;
    let needs_android =
        app.targets.iter().any(|target| target == "android") && !app.root.join("android").is_dir();
    let needs_ios =
        app.targets.iter().any(|target| target == "ios") && !app.root.join("ios").is_dir();
    let needs_macos =
        app.targets.iter().any(|target| target == "macos") && !app.root.join("macos").is_dir();
    if !(needs_android || needs_ios || needs_macos) {
        return Ok(());
    }
    let assets = load_scaffold_assets(app)?;
    if needs_android {
        android(app, &framework, &assets)?;
    }
    if needs_ios {
        darwin(app, "ios", &framework, &assets)?;
    }
    if needs_macos {
        darwin(app, "macos", &framework, &assets)?;
    }
    Ok(())
}

fn load_scaffold_assets(app: &App) -> Result<NativeAssetsSpec> {
    let candidate = app
        .branding
        .source()
        .unwrap_or(Path::new("assets/logo.png"));
    if app.root.join(candidate).is_file()
        && let Ok(spec) =
            NativeAssetsSpec::from_path(&app.root, candidate, "#ffffff", "#ffffff", "#121212")
    {
        return Ok(spec);
    }
    NativeAssetsSpec::from_png_bytes(DEFAULT_LOGO_PNG)
}

fn android(app: &App, framework: &Path, assets: &NativeAssetsSpec) -> Result<()> {
    let root = app.root.join("android");
    let template = framework.join("crates/embedder/android/apk");
    if root.is_dir() {
        return Ok(());
    }
    let namespace = app.android_id();
    let package_dir = namespace.replace('.', "/");
    let registrant_import = if namespace == "dev.impasto.runner" {
        "\n"
    } else {
        "import dev.impasto.runner.GeneratedPluginRegistrant\n\n"
    };

    fs::create_dir(&root)?;
    write_new(
        &root.join(".gitignore"),
        include_str!("../../templates/android/gitignore"),
    )?;
    for name in ["gradlew", "gradlew.bat", "gradle.properties"] {
        let target = root.join(name);
        fs::create_dir_all(target.parent().context("Missing Android directory")?)?;
        fs::copy(template.join(name), target)?;
    }
    copy_tree(&template.join("gradle"), &root.join("gradle"), &[])?;
    write_new(
        &root.join("build.gradle.kts"),
        include_str!("../../templates/android/build.gradle.kts"),
    )?;
    write_new(
        &root.join("app/build.gradle.kts"),
        &include_str!("../../templates/android/app.build.gradle.kts")
            .replace("@ANDROID_NAMESPACE@", &namespace)
            .replace("@ANDROID_APPLICATION_ID@", &namespace),
    )?;
    write_new(
        &root.join("app/proguard-rules.pro"),
        include_str!("../../templates/android/proguard-rules.pro"),
    )?;
    write_new(
        &root.join("settings.gradle.kts"),
        include_str!("../../templates/android/settings.gradle.kts"),
    )?;
    write_new(
        &root.join(format!("app/src/main/kotlin/{package_dir}/MainActivity.kt")),
        &include_str!("../../templates/android/MainActivity.kt")
            .replace("@ANDROID_NAMESPACE@", &namespace)
            .replace("@REGISTRANT_IMPORT@", registrant_import),
    )?;
    write_new(
        &root.join("app/src/main/AndroidManifest.xml"),
        include_str!("../../templates/android/AndroidManifest.xml"),
    )?;
    write_new(
        &root.join("app/src/debug/AndroidManifest.xml"),
        include_str!("../../templates/android/debug.AndroidManifest.xml"),
    )?;

    let res = root.join("app/src/main/res");
    write_new(
        &res.join("drawable/launch_background.xml"),
        include_str!("../../templates/android/res/drawable/launch_background.xml"),
    )?;
    write_new(
        &res.join("drawable-v21/launch_background.xml"),
        include_str!("../../templates/android/res/drawable-v21/launch_background.xml"),
    )?;
    write_new(
        &res.join("values/styles.xml"),
        include_str!("../../templates/android/res/values/styles.xml"),
    )?;
    write_new(
        &res.join("values-night/styles.xml"),
        include_str!("../../templates/android/res/values-night/styles.xml"),
    )?;
    write_new(
        &res.join("values-v31/styles.xml"),
        include_str!("../../templates/android/res/values-v31/styles.xml"),
    )?;
    branding::write_android_native_assets(&res, assets)
}

fn darwin(app: &App, platform: &str, framework: &Path, assets: &NativeAssetsSpec) -> Result<()> {
    let project = app.root.join(platform);
    let runner = project.join("Runner");
    if project.is_dir() {
        return Ok(());
    }
    let is_ios = platform == "ios";
    let product = if is_ios { "Impasto" } else { app.name.as_str() };
    let runner_children: &str;
    let extra_resources: &str;
    let extra_references: &str;

    fs::create_dir_all(&runner)?;
    write_new(
        &project.join(".gitignore"),
        include_str!("../../templates/darwin/gitignore"),
    )?;

    if is_ios {
        runner_children = "A00000000000000000000021,\n                A00000000000000000000022,";
        extra_resources = "A00000000000000000000023,\n                A00000000000000000000024,";
        extra_references = r#"A00000000000000000000021 = {isa = PBXVariantGroup; children = (A00000000000000000000027); name = LaunchScreen.storyboard; sourceTree = "<group>"; };
        A00000000000000000000027 = {isa = PBXFileReference; lastKnownFileType = file.storyboard; name = Base; path = Base.lproj/LaunchScreen.storyboard; sourceTree = "<group>"; };
        A00000000000000000000022 = {isa = PBXFileReference; lastKnownFileType = text.plist.xml; path = PrivacyInfo.xcprivacy; sourceTree = "<group>"; };
        A00000000000000000000023 = {isa = PBXBuildFile; fileRef = A00000000000000000000021; };
        A00000000000000000000024 = {isa = PBXBuildFile; fileRef = A00000000000000000000022; };"#;

        let host = framework.join("crates/embedder/ios");
        let launch_dst = runner.join("Base.lproj/LaunchScreen.storyboard");
        if let Some(custom_launch) = app.ios.launch_storyboard.as_ref() {
            fs::create_dir_all(
                launch_dst
                    .parent()
                    .context("Missing LaunchScreen directory")?,
            )?;
            fs::copy(app.root.join(custom_launch), &launch_dst)?;
        } else {
            write_new(
                &launch_dst,
                include_str!("../../templates/darwin/LaunchScreen.storyboard"),
            )?;
        }
        ios::write_privacy_manifest(
            &host.join("template/PrivacyInfo.xcprivacy"),
            app.ios
                .privacy_manifest
                .as_ref()
                .map(|path| app.root.join(path))
                .as_deref(),
            &runner.join("PrivacyInfo.xcprivacy"),
        )?;
        write_new(&runner.join("Info.plist"), &ios::app_plist(app, &host)?)?;
        write_new(
            &runner.join("App.swift"),
            include_str!("../../templates/darwin/ios.swift"),
        )?;
        branding::write_ios_native_assets(&runner.join("Assets.xcassets"), assets)?;
    } else {
        runner_children = "A00000000000000000000021,\n                A00000000000000000000022,";
        extra_resources = "";
        extra_references = r#"A00000000000000000000021 = {isa = PBXFileReference; lastKnownFileType = text.plist.entitlements; path = DebugProfile.entitlements; sourceTree = "<group>"; };
        A00000000000000000000022 = {isa = PBXFileReference; lastKnownFileType = text.plist.entitlements; path = Release.entitlements; sourceTree = "<group>"; };"#;

        let display_name = app.display_name.as_deref().unwrap_or(&app.name);
        let mac_plist = include_str!("../../templates/darwin/macos.Info.plist")
            .replace("@DISPLAY_NAME@", &escape_xml(display_name))
            .replace(
                "<!-- @USAGE_DESCRIPTIONS@ -->",
                &crate::platforms::darwin::info_plist::usage_descriptions_xml(
                    &app.macos.usage_descriptions,
                ),
            );
        write_new(&runner.join("Info.plist"), &mac_plist)?;

        let mut debug_entries = String::from(
            "\n  <key>com.apple.security.network.server</key>\n  <true/>\n  <key>com.apple.security.network.client</key>\n  <true/>\n",
        );
        let mut release_entries = String::new();
        for (key, value) in &app.macos.entitlements {
            if !matches!(
                key.as_str(),
                "com.apple.security.network.server" | "com.apple.security.network.client"
            ) {
                let _ = writeln!(debug_entries, "  <key>{key}</key>\n  <{value}/>");
            }
            let _ = writeln!(release_entries, "  <key>{key}</key>\n  <{value}/>");
        }
        write_new(
            &runner.join("DebugProfile.entitlements"),
            &ios::plist_xml(&debug_entries),
        )?;
        write_new(
            &runner.join("Release.entitlements"),
            &ios::plist_xml(&release_entries),
        )?;
        write_new(
            &runner.join("App.swift"),
            include_str!("../../templates/darwin/macos.swift"),
        )?;
        branding::write_macos_native_assets(&runner.join("Assets.xcassets"), assets)?;
    }

    let pbx = include_str!("../../templates/darwin/project.pbxproj")
        .replace("@PRODUCT@", product)
        .replace("@PLATFORM@", platform)
        .replace("@SDK@", if is_ios { "iphoneos" } else { "macosx" })
        .replace("@RUNNER_CHILDREN@", runner_children)
        .replace("@EXTRA_REFERENCES@", extra_references)
        .replace("@EXTRA_RESOURCES@", extra_resources);
    let xcode = project.join("Runner.xcodeproj");
    write_new(&xcode.join("project.pbxproj"), &pbx)?;
    write_new(
        &xcode.join("xcshareddata/xcschemes/Runner.xcscheme"),
        &include_str!("../../templates/darwin/Runner.xcscheme").replace("@PRODUCT@", product),
    )?;

    let platform_info = if is_ios {
        "SUPPORTED_PLATFORMS = iphoneos iphonesimulator\nIPHONEOS_DEPLOYMENT_TARGET = 15.0\n"
    } else {
        "MACOSX_DEPLOYMENT_TARGET = 13.0\nEXECUTABLE_NAME = impasto\n"
    };
    write_new(
        &project.join("Config/AppInfo.xcconfig"),
        &format!(
            "PRODUCT_NAME = {product}\nINFOPLIST_FILE = Runner/Info.plist\nASSETCATALOG_COMPILER_APPICON_NAME = AppIcon\nSWIFT_VERSION = 5.0\nALWAYS_SEARCH_USER_PATHS = NO\nENABLE_USER_SCRIPT_SANDBOXING = NO\n{platform_info}"
        ),
    )?;
    for config in ["Debug", "Release"] {
        let entitlements_line = if is_ios {
            ""
        } else if config == "Debug" {
            "CODE_SIGN_ENTITLEMENTS = Runner/DebugProfile.entitlements\n"
        } else {
            "CODE_SIGN_ENTITLEMENTS = Runner/Release.entitlements\n"
        };
        write_new(
            &project.join(format!("Config/{config}.xcconfig")),
            &format!(
                "#include \"AppInfo.xcconfig\"\n{entitlements_line}#include \"../../.impasto/darwin/{platform}/Generated.xcconfig\"\n#include? \"../../.impasto/darwin/{platform}/{config}.xcconfig\"\n"
            ),
        )?;
    }
    Ok(())
}

fn write_new(path: &Path, content: &str) -> Result<()> {
    if !path.exists() {
        fs::create_dir_all(path.parent().context("Missing template output directory")?)?;
        fs::write(path, content)?;
    }
    Ok(())
}

pub(crate) fn plugin(parent: &Path, name: &str, platforms: &[String]) -> Result<()> {
    validate_name(name)?;
    let platforms = normalize_platforms(platforms)?;
    let root = parent.join(name);
    let root = root.as_path();
    if root.exists() {
        bail!("{} already exists", root.display());
    }
    fs::create_dir(root)?;
    let package = format!("@plugins/{name}");
    let crate_name = crate::plugins::crate_name(&package);
    let swift_module = format!(
        "Impasto{}",
        name.split(['-', '_'])
            .map(|part| {
                let mut chars = part.chars();
                chars.next().map_or_else(String::new, |first| {
                    format!("{}{}", first.to_ascii_uppercase(), chars.as_str())
                })
            })
            .collect::<String>()
    );
    let android_package = format!("dev.impasto.plugins.{}", name.replace('-', "_"));
    let mut manifest = format!(
        "[plugin]\nplatforms = {platforms:?}\nmin_impasto_version = {:?}\n\n[rust]\npath = \"rust\"\n",
        impasto::VERSION
    );
    for target in &platforms {
        if target == "android" {
            writeln!(
                manifest,
                "\n[android]\npath = \"android\"\npackage = {android_package:?}\nplugin_class = \"Plugin\""
            )?;
            plugin_android(root, &android_package)?;
        } else {
            writeln!(
                manifest,
                "\n[{target}]\npath = {target:?}\npackage = {swift_module:?}\nmodule = {swift_module:?}\nplugin_class = \"Plugin\""
            )?;
            plugin_swift(root, target, &swift_module, &package)?;
        }
    }
    write_new(&root.join("plugin.toml"), &manifest)?;
    write_new(
        &root.join("package.json"),
        &serde_json::to_string_pretty(&serde_json::json!({
            "name": package, "version": "0.1.0", "type": "module", "exports": { ".": "./src/index.ts" },
        }))?,
    )?;
    write_new(
        &root.join(".gitignore"),
        ".impasto/\n.cargo/config.toml\nrust/Cargo.lock\nbuild/\n.gradle/\n.build/\nlocal.properties\n",
    )?;
    write_new(
        &root.join("tsconfig.json"),
        r#"{
  "extends": "./.impasto/tsconfig.plugin.json",
  "include": ["src/**/*", "tests/**/*"]
}
"#,
    )?;
    write_new(
        &root.join("rust/Cargo.toml"),
        &format!(
            "[package]\nname = {crate_name:?}\nversion = \"0.1.0\"\nedition = \"2024\"\npublish = false\n\n[dependencies]\nimpasto = {{ version = {:?}, registry = \"impasto\" }}\n",
            impasto::VERSION,
        ),
    )?;
    write_new(
        &root.join("rust/src/lib.rs"),
        &format!(
            "#[impasto::module(name = \"{swift_module}\", specifier = \"{package}/native\")]\nstruct Plugin;\n\n#[impasto::export]\nimpl Plugin {{\n    pub fn greet() -> String {{\n        \"Hello from {name}\".into()\n    }}\n}}\n\npub fn register(registrar: &mut impasto::PluginRegistrar) {{\n    registrar.add(Plugin::plugin());\n}}\n"
        ),
    )?;
    write_new(
        &root.join("src/index.ts"),
        &format!("export {{ greet }} from \"{package}/native\";\n"),
    )?;
    write_new(
        &root.join("tests/plugin.test.ts"),
        &format!(
            "import {{ assert, test }} from \"impasto:test\";\nimport {{ greet }} from \"../src/index.ts\";\n\ntest(\"native greet\", () => assert.equal(greet(), \"Hello from {name}\"));\n"
        ),
    )?;
    sync::sync(&App::for_plugin(root.to_path_buf())?, None)?;
    plugin_example(root, name, &package, &platforms)
}

fn plugin_example(root: &Path, name: &str, package: &str, platforms: &[String]) -> Result<()> {
    let example = root.join("example");
    fs::create_dir(&example)?;
    fs::create_dir(example.join("src"))?;
    fs::create_dir(example.join("tests"))?;
    fs::create_dir(example.join("assets"))?;
    fs::write(example.join("assets/logo.png"), DEFAULT_LOGO_PNG)?;
    fs::write(
        example.join("app.toml"),
        format!(
            "name = \"{name}-example\"\nversion = \"0.1.0\"\ntargets = {platforms:?}\n\n[dependencies]\n{package:?} = {{ path = \"..\" }}\n"
        ),
    )?;
    fs::write(
        example.join("src/main.tsx"),
        include_str!("../../templates/app/main.tsx"),
    )?;
    fs::write(
        example.join("src/App.tsx"),
        format!(
            r#"import {{ Image, signal, Text, View }} from "impasto";
import {{ greet }} from {package:?};
import logo from "../assets/logo.png";

export function App() {{
  const message = signal(greet());
  const calls = signal(1);

  const callPlugin = () => {{
    calls.update((count) => count + 1);
    message.set(greet());
  }};

  return (
    <View class="flex-1 items-center justify-center gap-3 p-4">
      <Image accessibilityLabel="Impasto" source={{logo}} style={{{{ width: 72, height: 72 }}}} />
      <Text class="text-lg">{{message()}}</Text>
      <Text>{{`Calls: ${{calls()}}`}}</Text>
      <View
        class="rounded-md bg-blue-600 px-4 py-2"
        role="button"
        focusable
        onClick={{callPlugin}}
      >
        <Text class="text-white">Call greet()</Text>
      </View>
    </View>
  );
}}
"#
        ),
    )?;
    fs::write(
        example.join("tests/app.test.tsx"),
        format!(
            r#"import {{ expect, fire, screen, test }} from "impasto:test";
import {{ App }} from "../src/App.tsx";

test("renders plugin greeting and invokes native export", async () => {{
  await screen.mount(App);
  expect(await screen.byLabel("Impasto")).toBeVisible();
  expect(await screen.byText("Hello from {name}")).toBeVisible();
  expect(await screen.byText("Calls: 1")).toBeVisible();

  await fire.click(await screen.byRole("button", {{ name: "Call greet()" }}));
  expect(await screen.byText("Calls: 2")).toBeVisible();
}});
"#
        ),
    )?;
    let app = App::load(&example)?;
    scaffold(&app)?;
    sync::sync(&app, None)
}

fn plugin_swift(root: &Path, target: &str, module: &str, package: &str) -> Result<()> {
    let platform = if target == "ios" {
        ".iOS(.v15)"
    } else {
        ".macOS(.v13)"
    };
    let root = root.join(target);
    write_new(
        &root.join("Package.swift"),
        &format!(
            r#"// swift-tools-version: 5.9
import Foundation
import PackageDescription

let host = ProcessInfo.processInfo.environment["IMPASTO_ROOT"].map {{
    "\($0)/crates/embedder/{target}/ImpastoHost"
}} ?? "../ImpastoHost"

let package = Package(
    name: "{module}",
    platforms: [{platform}],
    products: [.library(name: "{module}", targets: ["{module}"])],
    dependencies: [.package(name: "ImpastoHost", path: host)],
    targets: [
        .target(name: "{module}", dependencies: [.product(name: "ImpastoHost", package: "ImpastoHost")])
    ]
)
"#
        ),
    )?;
    write_new(
        &root.join(format!("Sources/{module}/Plugin.swift")),
        &format!(
            "import ImpastoHost\n\n@MainActor\npublic final class Plugin: ImpastoPlugin {{\n    public let identifier = {package:?}\n\n    public static func register(with host: ImpastoHost) {{\n        host.registerPlugin(Plugin())\n    }}\n}}\n"
        ),
    )
}

fn plugin_android(root: &Path, package: &str) -> Result<()> {
    let root = root.join("android");
    write_new(
        &root.join("settings.gradle.kts"),
        include_str!("../../templates/plugin/android/settings.gradle.kts"),
    )?;
    write_new(
        &root.join("build.gradle.kts"),
        &include_str!("../../templates/plugin/android/build.gradle.kts")
            .replace("@PACKAGE@", package),
    )?;
    write_new(&root.join("consumer-rules.pro"), "")?;
    write_new(&root.join("src/main/AndroidManifest.xml"), "<manifest />\n")?;
    write_new(
        &root.join(format!(
            "src/main/kotlin/{}/Plugin.kt",
            package.replace('.', "/")
        )),
        &format!(
            "package {package}\n\nimport dev.impasto.host.ImpastoAndroidPlugin\nimport dev.impasto.host.ImpastoHost\n\nobject Plugin : ImpastoAndroidPlugin {{\n    override fun register(host: ImpastoHost) {{}}\n}}\n"
        ),
    )
}
