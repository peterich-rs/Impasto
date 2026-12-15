use crate::{
    platforms::ios,
    project::app::{App, validate_name},
    project::sync,
    project::toolchain,
    workflow::build::copy_tree,
};
use anyhow::{Context, Result, bail};
use std::{fmt::Write as _, fs, path::Path};

const TSCONFIG: &str = "{\n  \"extends\": \"./.impasto/tsconfig.generated.json\"\n}\n";

pub fn create(name: &str, with_rust: bool) -> Result<()> {
    validate_name(name)?;
    let root = Path::new(name);
    if root.exists() {
        bail!("{} already exists", root.display());
    }
    fs::create_dir(root)?;
    fs::create_dir(root.join("src"))?;
    fs::create_dir(root.join("tests"))?;
    fs::create_dir(root.join("assets"))?;
    fs::write(
        root.join("assets/logo.png"),
        include_bytes!("../../templates/app/logo.png"),
    )?;
    fs::write(
        root.join("app.toml"),
        format!(
            "name = \"{name}\"\nversion = \"0.1.0\"\ntargets = [\"macos\", \"android\", \"ios\"]\n\n[branding]\nicon = \"assets/logo.png\"\n\n[dependencies]\n"
        ),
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
    if with_rust {
        rust_crate(&app)?;
    }
    let app = App::load(root)?;
    scaffold(&app)?;
    sync::sync(&app, None)
}

pub fn init_rust() -> Result<()> {
    let app = App::current()?;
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
    if app.targets.iter().any(|target| target == "android") {
        android(app, &framework)?;
    }
    for platform in ["ios", "macos"] {
        if app.targets.iter().any(|target| target == platform) {
            darwin(app, platform, &framework)?;
        }
    }
    Ok(())
}

fn android(app: &App, framework: &Path) -> Result<()> {
    let root = app.root.join("android");
    let template = framework.join("crates/embedder/android/apk");
    if root.is_dir() {
        return Ok(());
    }
    fs::create_dir(&root)?;
    for name in [
        "gradlew",
        "gradlew.bat",
        "gradle.properties",
        "build.gradle.kts",
        "app/build.gradle.kts",
    ] {
        let target = root.join(name);
        fs::create_dir_all(target.parent().context("Missing Android directory")?)?;
        fs::copy(template.join(name), target)?;
    }
    let build = root.join("build.gradle.kts");
    let script = fs::read_to_string(&build)?;
    fs::write(
        build,
        format!(
            "{script}\nval output = rootProject.file(providers.gradleProperty(\"impastoGradleBuildDir\").getOrElse(\"../build/android/gradle\"))\nsubprojects {{ layout.buildDirectory.set(output.resolve(name)) }}\n"
        ),
    )?;
    copy_tree(&template.join("gradle"), &root.join("gradle"), &[])?;
    write_new(
        &root.join("settings.gradle.kts"),
        include_str!("../../templates/android/settings.gradle.kts"),
    )?;
    write_new(
        &root.join("app/src/main/kotlin/dev/impasto/runner/MainActivity.kt"),
        include_str!("../../templates/android/MainActivity.kt"),
    )?;
    let manifest = fs::read_to_string(template.join("app/src/main/AndroidManifest.xml"))?.replace(
        "    <uses-permission android:name=\"android.permission.INTERNET\" />\n",
        "",
    );
    write_new(&root.join("app/src/main/res/.gitkeep"), "")?;
    write_new(&root.join("app/src/main/AndroidManifest.xml"), &manifest)
}

fn darwin(app: &App, platform: &str, framework: &Path) -> Result<()> {
    let project = app.root.join(platform);
    let runner = project.join("Runner");
    if project.is_dir() {
        return Ok(());
    }
    let ios = platform == "ios";
    let product = if ios { "Impasto" } else { app.name.as_str() };
    let mut extra_groups = String::from(", A00000000000000000000020");
    let mut extra_resources = String::new();
    let mut extra_references = String::from(
        "A00000000000000000000020 = {isa = PBXFileReference; lastKnownFileType = text.plist.xml; path = Runner/Info.plist; sourceTree = \"<group>\"; };",
    );
    fs::create_dir_all(&runner)?;
    if ios {
        extra_groups.push_str(", A00000000000000000000021, A00000000000000000000022");
        extra_resources.push_str("A00000000000000000000023, A00000000000000000000024");
        extra_references.push_str(r#"
        A00000000000000000000021 = {isa = PBXFileReference; lastKnownFileType = file.storyboard; path = Runner/LaunchScreen.storyboard; sourceTree = "<group>"; };
        A00000000000000000000022 = {isa = PBXFileReference; lastKnownFileType = text.plist.xml; path = Runner/PrivacyInfo.xcprivacy; sourceTree = "<group>"; };
        A00000000000000000000023 = {isa = PBXBuildFile; fileRef = A00000000000000000000021; };
        A00000000000000000000024 = {isa = PBXBuildFile; fileRef = A00000000000000000000022; };"#);
        let host = framework.join("crates/embedder/ios");
        let launch = app.ios.launch_storyboard.as_ref().map_or_else(
            || host.join("host/LaunchScreen.storyboard"),
            |path| app.root.join(path),
        );
        fs::copy(launch, runner.join("LaunchScreen.storyboard"))?;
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
    } else {
        extra_groups.push_str(", A00000000000000000000021");
        extra_references.push_str(r#"
        A00000000000000000000021 = {isa = PBXFileReference; lastKnownFileType = text.plist.entitlements; path = Runner/Runner.entitlements; sourceTree = "<group>"; };"#);
        let entries = r#"
<key>CFBundleExecutable</key><string>$(EXECUTABLE_NAME)</string>
<key>CFBundleIdentifier</key><string>$(PRODUCT_BUNDLE_IDENTIFIER)</string>
<key>CFBundleName</key><string>$(PRODUCT_NAME)</string>
<key>CFBundleShortVersionString</key><string>$(MARKETING_VERSION)</string>
<key>CFBundleVersion</key><string>$(CURRENT_PROJECT_VERSION)</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>LSMinimumSystemVersion</key><string>$(MACOSX_DEPLOYMENT_TARGET)</string>
<key>NSHighResolutionCapable</key><true/>
"#;
        write_new(&runner.join("Info.plist"), &ios::plist_xml(entries))?;
        let entitlements = app
            .macos
            .entitlements
            .iter()
            .map(|(key, value)| format!("<key>{key}</key><{value}/>\n"))
            .collect::<String>();
        write_new(
            &runner.join("Runner.entitlements"),
            &ios::plist_xml(&entitlements),
        )?;
        write_new(
            &runner.join("App.swift"),
            include_str!("../../templates/darwin/macos.swift"),
        )?;
    }
    let pbx = include_str!("../../templates/darwin/project.pbxproj")
        .replace("@PRODUCT@", product)
        .replace("@PLATFORM@", platform)
        .replace("@SDK@", if ios { "iphoneos" } else { "macosx" })
        .replace("@EXTRA_GROUPS@", &extra_groups)
        .replace("@EXTRA_REFERENCES@", &extra_references)
        .replace("@EXTRA_RESOURCES@", &extra_resources);
    let xcode = project.join("Runner.xcodeproj");
    write_new(&xcode.join("project.pbxproj"), &pbx)?;
    write_new(
        &xcode.join("xcshareddata/xcschemes/Runner.xcscheme"),
        &include_str!("../../templates/darwin/Runner.xcscheme").replace("@PRODUCT@", product),
    )?;
    let platform_settings = if ios {
        "SUPPORTED_PLATFORMS = iphoneos iphonesimulator\nIPHONEOS_DEPLOYMENT_TARGET = 15.0\n"
    } else {
        "MACOSX_DEPLOYMENT_TARGET = 13.0\nEXECUTABLE_NAME = impasto\nCODE_SIGN_ENTITLEMENTS = Runner/Runner.entitlements\n"
    };
    let settings = format!(
        "PRODUCT_NAME = {product}\nINFOPLIST_FILE = Runner/Info.plist\nSWIFT_VERSION = 5.0\nALWAYS_SEARCH_USER_PATHS = NO\nENABLE_USER_SCRIPT_SANDBOXING = NO\n{platform_settings}#include \"../../.impasto/darwin/{platform}/Generated.xcconfig\"\n"
    );
    for config in ["Debug", "Release"] {
        write_new(
            &project.join(format!("Config/{config}.xcconfig")),
            &format!(
                "{settings}#include? \"../../.impasto/darwin/{platform}/{config}.xcconfig\"\n"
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

pub(crate) fn plugin(name: &str, platforms: &[String]) -> Result<()> {
    validate_name(name)?;
    let root = Path::new(name);
    if root.exists() {
        bail!("{} already exists", root.display());
    }
    let defaults = ["ios", "android", "macos"].map(str::to_owned);
    let platforms = if platforms.is_empty() {
        &defaults
    } else {
        platforms
    };
    let unique = platforms
        .iter()
        .map(String::as_str)
        .collect::<std::collections::BTreeSet<_>>();
    if unique.len() != platforms.len()
        || unique
            .iter()
            .any(|name| !matches!(*name, "ios" | "android" | "macos"))
    {
        bail!("--platforms expects unique values from ios, android, and macos");
    }
    let framework = toolchain::framework()?;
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
    for target in platforms {
        if target == "android" {
            writeln!(
                manifest,
                "\n[android]\npath = \"android\"\npackage = {android_package:?}\nplugin_class = \"Plugin\""
            )?;
            plugin_android(root, &android_package, &framework)?;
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
    plugin_example(root, name, &package, platforms)
}

fn plugin_example(root: &Path, name: &str, package: &str, platforms: &[String]) -> Result<()> {
    let example = root.join("example");
    fs::create_dir(&example)?;
    fs::create_dir(example.join("src"))?;
    fs::create_dir(example.join("tests"))?;
    fs::create_dir(example.join("assets"))?;
    fs::write(
        example.join("assets/logo.png"),
        include_bytes!("../../templates/app/logo.png"),
    )?;
    fs::write(
        example.join("app.toml"),
        format!(
            "name = \"{name}-example\"\nversion = \"0.1.0\"\ntargets = {platforms:?}\n\n[branding]\nicon = \"assets/logo.png\"\n\n[dependencies]\n{package:?} = {{ path = \"..\" }}\n"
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
}} ?? "../../crates/embedder/{target}/ImpastoHost"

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

fn plugin_android(root: &Path, package: &str, framework: &Path) -> Result<()> {
    let root = root.join("android");
    let template = framework.join("packages/camera/android");
    for file in ["settings.gradle.kts", "build.gradle.kts"] {
        let original = fs::read_to_string(template.join(file))?;
        let contents = original
            .replace("impasto-camera", "impasto-plugin")
            .replace("dev.impasto.plugins.camera", package);
        write_new(&root.join(file), &contents)?;
    }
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
