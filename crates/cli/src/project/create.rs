use crate::{
    platforms::ios,
    project::app::{App, validate_name},
    project::branding::{self, NativeAssetsSpec},
    project::sync,
    project::toolchain,
    workflow::build::escape_xml,
};
use anyhow::{Context, Result, bail};
use std::{collections::BTreeSet, fmt::Write as _, fs, path::Path};

include!(concat!(env!("OUT_DIR"), "/templates_generated.rs"));

const DEFAULT_ORG: &str = "dev.impasto";
const DEFAULT_PLATFORMS: [&str; 3] = ["macos", "android", "ios"];
const DEFAULT_ANDROID_NAMESPACE: &str = "dev.impasto.runner";
const DEFAULT_PLUGIN_ANDROID_PACKAGE: &str = "dev.impasto.plugins.template";
const DEFAULT_PLUGIN_SWIFT_MODULE: &str = "ImpastoTemplate";
const DEFAULT_PLUGIN_PACKAGE: &str = "@plugins/template";

/// Options for scaffolding a new Impasto application.
pub(crate) struct CreateOptions<'a> {
    pub(crate) with_rust: bool,
    pub(crate) org: &'a str,
    pub(crate) platforms: &'a [String],
}

fn template_file<'a>(files: &'a [TemplateFile], rel: &str) -> Result<&'a TemplateFile> {
    files
        .iter()
        .find(|file| file.path == rel)
        .with_context(|| format!("Missing embedded template file {rel}"))
}

fn template_text(files: &[TemplateFile], rel: &str) -> Result<&'static str> {
    std::str::from_utf8(template_file(files, rel)?.bytes)
        .with_context(|| format!("Template file {rel} is not valid UTF-8"))
}

fn write_bytes_new(path: &Path, bytes: &[u8], executable: bool) -> Result<()> {
    if path.exists() {
        return Ok(());
    }
    fs::create_dir_all(path.parent().context("Missing template output directory")?)?;
    fs::write(path, bytes)?;
    #[cfg(unix)]
    if executable {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(path)?.permissions();
        perms.set_mode(perms.mode() | 0o111);
        fs::set_permissions(path, perms)?;
    }
    #[cfg(not(unix))]
    let _ = executable;
    Ok(())
}

fn render_subtree(
    files: &[TemplateFile],
    prefix: &str,
    dest: &Path,
    mut map_path: impl FnMut(&str) -> Option<String>,
    mut transform: impl FnMut(&str, &[u8]) -> Result<Vec<u8>>,
) -> Result<()> {
    for file in files {
        let Some(rel) = file.path.strip_prefix(prefix) else {
            continue;
        };
        let Some(mapped) = map_path(rel) else {
            continue;
        };
        let target = dest.join(&mapped);
        if target.exists() {
            continue;
        }
        let bytes = transform(rel, file.bytes)?;
        write_bytes_new(&target, &bytes, file.executable)?;
    }
    Ok(())
}

fn rewrite_utf8(rel: &str, bytes: &[u8], f: impl FnOnce(&str) -> String) -> Result<Vec<u8>> {
    let text = std::str::from_utf8(bytes)
        .with_context(|| format!("Template file {rel} is not valid UTF-8"))?;
    Ok(f(text).into_bytes())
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
    render_subtree(
        APP_TEMPLATE,
        "",
        root,
        |rel| {
            matches!(
                rel,
                "src/main.tsx" | "src/App.tsx" | "assets/logo.png" | "tests/app.test.tsx"
            )
            .then(|| rel.to_owned())
        },
        |_rel, bytes| Ok(bytes.to_vec()),
    )?;
    fs::write(
        root.join("app.toml"),
        format_app_manifest(name, options.org, &platforms)?,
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
            .any(|name| !matches!(*name, "ios" | "android" | "macos" | "ohos"))
    {
        bail!("--platforms expects unique values from ios, android, macos, and ohos");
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
        if platforms.iter().any(|target| target == "ohos") {
            writeln!(manifest, "\n[ohos]\nbundle_name = \"{android_id}\"")?;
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
        template_text(APP_TEMPLATE, ".gitignore")?,
    )?;
    write_new(
        &app.root.join("tsconfig.json"),
        template_text(APP_TEMPLATE, "tsconfig.json")?,
    )?;
    let needs_android =
        app.targets.iter().any(|target| target == "android") && !app.root.join("android").is_dir();
    let needs_ios =
        app.targets.iter().any(|target| target == "ios") && !app.root.join("ios").is_dir();
    let needs_macos =
        app.targets.iter().any(|target| target == "macos") && !app.root.join("macos").is_dir();
    let needs_ohos =
        app.targets.iter().any(|target| target == "ohos") && !app.root.join("ohos").is_dir();
    if !(needs_android || needs_ios || needs_macos || needs_ohos) {
        return Ok(());
    }
    let assets = load_scaffold_assets(app)?;
    if needs_android {
        android(app, &assets)?;
    }
    if needs_ios {
        darwin(app, "ios", &framework, &assets)?;
    }
    if needs_macos {
        darwin(app, "macos", &framework, &assets)?;
    }
    if needs_ohos {
        ohos(app, &framework, &assets)?;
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
    NativeAssetsSpec::from_png_bytes(template_file(APP_TEMPLATE, "assets/logo.png")?.bytes)
}

fn ohos(app: &App, framework: &Path, assets: &NativeAssetsSpec) -> Result<()> {
    let root = app.root.join("ohos");
    if root.is_dir() {
        return Ok(());
    }
    let bundle_name = app.ohos_bundle_name();
    let version_code = app.ohos.version_code.unwrap_or(1_000_000).to_string();
    let min_api = app
        .ohos
        .min_api_version
        .unwrap_or(crate::platforms::ohos::DEFAULT_OHOS_MIN_API);
    let compatible_sdk = crate::platforms::ohos::format_compatible_sdk_version(min_api)?;
    let display_name = app.display_name.as_deref().unwrap_or(&app.name);
    let display_name_json = serde_json::to_string(display_name)?;
    let host_path = framework
        .join("crates/embedder/ohos/host")
        .to_string_lossy()
        .replace('\\', "/");

    render_subtree(
        APP_TEMPLATE,
        "ohos/",
        &root,
        |rel| Some(rel.to_owned()),
        |rel, bytes| match rel {
            "build-profile.json5" => rewrite_utf8(rel, bytes, |text| {
                text.replace("\"5.0.0(12)\"", &format!("{compatible_sdk:?}"))
                    .replace("../../../../embedder/ohos/host", &host_path)
            }),
            "oh-package.json5" => rewrite_utf8(rel, bytes, |text| {
                text.replace(
                    "Impasto HarmonyOS NEXT application.",
                    &format!("{display_name} HarmonyOS NEXT application."),
                )
            }),
            "AppScope/app.json5" => rewrite_utf8(rel, bytes, |text| {
                text.replace(DEFAULT_ANDROID_NAMESPACE, &bundle_name)
                    .replace("1000000", &version_code)
                    .replace("\"0.1.0\"", &format!("{:?}", app.version))
            }),
            "AppScope/resources/base/element/string.json" => rewrite_utf8(rel, bytes, |text| {
                text.replace("\"Impasto\"", &display_name_json)
            }),
            "entry/oh-package.json5" => rewrite_utf8(rel, bytes, |text| {
                text.replace("\"0.1.0\"", &format!("{:?}", app.version))
                    .replace(
                        "Impasto entry module.",
                        &format!("{display_name} entry module."),
                    )
                    .replace("../../../../../embedder/ohos/host", &host_path)
            }),
            "entry/src/main/resources/base/element/string.json" => {
                let module_desc = serde_json::to_string(&format!("{display_name} entry module"))?;
                rewrite_utf8(rel, bytes, |text| {
                    text.replace("\"Impasto entry module\"", &module_desc)
                        .replace("\"Impasto\"", &display_name_json)
                })
            }
            _ => Ok(bytes.to_vec()),
        },
    )?;
    fs::create_dir_all(root.join("entry/src/main/resources/rawfile"))?;
    branding::write_ohos_native_assets(&root, assets)?;
    Ok(())
}

fn android(app: &App, assets: &NativeAssetsSpec) -> Result<()> {
    let root = app.root.join("android");
    if root.is_dir() {
        return Ok(());
    }
    let namespace = app.android_id();
    let package_dir = namespace.replace('.', "/");
    let registrant_import = if namespace == DEFAULT_ANDROID_NAMESPACE {
        ""
    } else {
        "import dev.impasto.runner.GeneratedPluginRegistrant\n\n"
    };

    render_subtree(
        APP_TEMPLATE,
        "android/",
        &root,
        |rel| {
            if rel == "app/src/main/kotlin/dev/impasto/runner/MainActivity.kt" {
                Some(format!("app/src/main/kotlin/{package_dir}/MainActivity.kt"))
            } else {
                Some(rel.to_owned())
            }
        },
        |rel, bytes| match rel {
            "app/build.gradle.kts" => rewrite_utf8(rel, bytes, |text| {
                text.replace(
                    "namespace = \"dev.impasto.runner\"",
                    &format!("namespace = \"{namespace}\""),
                )
                .replace(
                    "applicationId = \"dev.impasto.runner\"",
                    &format!("applicationId = \"{namespace}\""),
                )
            }),
            "app/src/main/kotlin/dev/impasto/runner/MainActivity.kt" => {
                rewrite_utf8(rel, bytes, |text| {
                    text.replace(
                        "package dev.impasto.runner",
                        &format!("package {namespace}"),
                    )
                    .replace(
                        "class MainActivity :",
                        &format!("{registrant_import}class MainActivity :"),
                    )
                })
            }
            _ => Ok(bytes.to_vec()),
        },
    )?;
    branding::write_android_native_assets(&root.join("app/src/main/res"), assets)
}

fn darwin(app: &App, platform: &str, framework: &Path, assets: &NativeAssetsSpec) -> Result<()> {
    let project = app.root.join(platform);
    let runner = project.join("Runner");
    if project.is_dir() {
        return Ok(());
    }
    let is_ios = platform == "ios";
    let product = if is_ios { "Impasto" } else { app.name.as_str() };
    let display_name = app.display_name.as_deref().unwrap_or(&app.name);
    let prefix = if is_ios { "ios/" } else { "macos/" };
    let host = framework.join("crates/embedder/ios");

    render_subtree(
        APP_TEMPLATE,
        prefix,
        &project,
        |rel| {
            if is_ios
                && (rel == "Runner/Info.plist"
                    || rel == "Runner/PrivacyInfo.xcprivacy"
                    || (rel == "Runner/Base.lproj/LaunchScreen.storyboard"
                        && app.ios.launch_storyboard.is_some()))
            {
                return None;
            }
            if !is_ios
                && !app.macos.entitlements.is_empty()
                && (rel == "Runner/DebugProfile.entitlements"
                    || rel == "Runner/Release.entitlements")
            {
                return None;
            }
            Some(rel.to_owned())
        },
        |rel, bytes| match (is_ios, rel) {
            (false, "Runner/Info.plist") => rewrite_utf8(rel, bytes, |text| {
                text.replace(
                    "<string>Impasto</string>",
                    &format!("<string>{}</string>", escape_xml(display_name)),
                )
                .replace(
                    "<!-- @USAGE_DESCRIPTIONS@ -->",
                    &crate::platforms::darwin::info_plist::usage_descriptions_xml(
                        &app.macos.usage_descriptions,
                    ),
                )
            }),
            (false, "Config/AppInfo.xcconfig") => rewrite_utf8(rel, bytes, |text| {
                text.replace(
                    "PRODUCT_NAME = Impasto",
                    &format!("PRODUCT_NAME = {product}"),
                )
            }),
            (
                false,
                "Runner.xcodeproj/project.pbxproj"
                | "Runner.xcodeproj/xcshareddata/xcschemes/Runner.xcscheme",
            ) => rewrite_utf8(rel, bytes, |text| {
                text.replace("Impasto.app", &format!("{product}.app"))
            }),
            _ => Ok(bytes.to_vec()),
        },
    )?;

    if is_ios {
        if let Some(custom_launch) = app.ios.launch_storyboard.as_ref() {
            let launch_dst = runner.join("Base.lproj/LaunchScreen.storyboard");
            fs::create_dir_all(
                launch_dst
                    .parent()
                    .context("Missing LaunchScreen directory")?,
            )?;
            fs::copy(app.root.join(custom_launch), &launch_dst)?;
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
        branding::write_ios_native_assets(&runner.join("Assets.xcassets"), assets)?;
    } else {
        if !app.macos.entitlements.is_empty() {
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
        }
        branding::write_macos_native_assets(&runner.join("Assets.xcassets"), assets)?;
    }
    Ok(())
}

fn write_new(path: &Path, content: &str) -> Result<()> {
    write_bytes_new(path, content.as_bytes(), false)
}

pub(crate) fn plugin(parent: &Path, name: &str, platforms: &[String]) -> Result<()> {
    validate_name(name)?;
    let platforms = normalize_platforms(platforms)?;
    let framework = toolchain::framework()?;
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
        match target.as_str() {
            "android" => {
                writeln!(
                    manifest,
                    "\n[android]\npath = \"android\"\npackage = {android_package:?}\nplugin_class = \"Plugin\""
                )?;
                plugin_android(root, &android_package)?;
            }
            "ios" | "macos" => {
                writeln!(
                    manifest,
                    "\n[{target}]\npath = {target:?}\npackage = {swift_module:?}\nmodule = {swift_module:?}\nplugin_class = \"Plugin\""
                )?;
                plugin_swift(root, target, &swift_module, &package)?;
            }
            "ohos" => {
                writeln!(
                    manifest,
                    "\n[ohos]\npath = \"ohos\"\npackage = \"{package}-ohos\"\nplugin_class = \"Plugin\""
                )?;
                plugin_ohos(root, &framework, &package)?;
            }
            other => bail!("Unsupported plugin platform {other:?}"),
        }
    }
    render_subtree(
        PLUGIN_TEMPLATE,
        "",
        root,
        |rel| {
            matches!(
                rel,
                ".gitignore"
                    | "package.json"
                    | "tsconfig.json"
                    | "rust/Cargo.toml"
                    | "rust/src/lib.rs"
                    | "src/index.ts"
                    | "tests/plugin.test.ts"
            )
            .then(|| rel.to_owned())
        },
        |rel, bytes| match rel {
            "package.json" | "src/index.ts" => rewrite_utf8(rel, bytes, |text| {
                text.replace(DEFAULT_PLUGIN_PACKAGE, &package)
            }),
            "tests/plugin.test.ts" => rewrite_utf8(rel, bytes, |text| {
                text.replace("Hello from template", &format!("Hello from {name}"))
            }),
            "rust/Cargo.toml" => rewrite_utf8(rel, bytes, |text| {
                text.replace("impasto-plugin-template", &crate_name)
                    .replace(
                        "impasto = { version = \"0.1.0\", registry = \"impasto\" }",
                        &format!(
                            "impasto = {{ version = {:?}, registry = \"impasto\" }}",
                            impasto::VERSION
                        ),
                    )
            }),
            "rust/src/lib.rs" => rewrite_utf8(rel, bytes, |text| {
                text.replace(DEFAULT_PLUGIN_SWIFT_MODULE, &swift_module)
                    .replace(DEFAULT_PLUGIN_PACKAGE, &package)
                    .replace("Hello from template", &format!("Hello from {name}"))
            }),
            _ => Ok(bytes.to_vec()),
        },
    )?;
    write_new(&root.join("plugin.toml"), &manifest)?;
    sync::sync(&App::for_plugin(root.to_path_buf())?, None)?;
    plugin_example(root, name, &package, &platforms)
}

fn plugin_example(root: &Path, name: &str, package: &str, platforms: &[String]) -> Result<()> {
    let example = root.join("example");
    fs::create_dir(&example)?;
    fs::create_dir(example.join("src"))?;
    fs::create_dir(example.join("tests"))?;
    fs::create_dir(example.join("assets"))?;
    fs::write(
        example.join("assets/logo.png"),
        template_file(APP_TEMPLATE, "assets/logo.png")?.bytes,
    )?;
    fs::write(
        example.join("app.toml"),
        format!(
            "name = \"{name}-example\"\nversion = \"0.1.0\"\ntargets = {platforms:?}\n\n[dependencies]\n{package:?} = {{ path = \"..\" }}\n"
        ),
    )?;
    fs::write(
        example.join("src/main.tsx"),
        template_text(APP_TEMPLATE, "src/main.tsx")?,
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
    let prefix = format!("{target}/");
    render_subtree(
        PLUGIN_TEMPLATE,
        &prefix,
        &root.join(target),
        |rel| {
            let mapped = rel.replace(DEFAULT_PLUGIN_SWIFT_MODULE, module);
            Some(mapped)
        },
        |rel, bytes| match rel {
            "Package.swift" => rewrite_utf8(rel, bytes, |text| {
                text.replace(DEFAULT_PLUGIN_SWIFT_MODULE, module)
            }),
            _ if rel.ends_with("/Plugin.swift") => rewrite_utf8(rel, bytes, |text| {
                text.replace(DEFAULT_PLUGIN_PACKAGE, package)
            }),
            _ => Ok(bytes.to_vec()),
        },
    )
}

fn plugin_android(root: &Path, package: &str) -> Result<()> {
    let package_dir = package.replace('.', "/");
    render_subtree(
        PLUGIN_TEMPLATE,
        "android/",
        &root.join("android"),
        |rel| {
            if rel == "src/main/kotlin/dev/impasto/plugins/template/Plugin.kt" {
                Some(format!("src/main/kotlin/{package_dir}/Plugin.kt"))
            } else {
                Some(rel.to_owned())
            }
        },
        |rel, bytes| match rel {
            "build.gradle.kts" | "src/main/kotlin/dev/impasto/plugins/template/Plugin.kt" => {
                rewrite_utf8(rel, bytes, |text| {
                    text.replace(DEFAULT_PLUGIN_ANDROID_PACKAGE, package)
                })
            }
            _ => Ok(bytes.to_vec()),
        },
    )
}

fn plugin_ohos(root: &Path, framework: &Path, package: &str) -> Result<()> {
    let host_path = framework
        .join("crates/embedder/ohos/host")
        .to_string_lossy()
        .replace('\\', "/");
    let module_name = format!(
        "impasto_{}_ohos",
        package
            .trim_start_matches("@plugins/")
            .trim_start_matches("@impasto/")
            .replace(['-', '/'], "_")
    );
    render_subtree(
        PLUGIN_TEMPLATE,
        "ohos/",
        &root.join("ohos"),
        |rel| Some(rel.to_owned()),
        |rel, bytes| match rel {
            "oh-package.json5" => rewrite_utf8(rel, bytes, |text| {
                text.replace(DEFAULT_PLUGIN_PACKAGE, package)
                    .replace("../../../../embedder/ohos/host", &host_path)
            }),
            "src/main/module.json5" => rewrite_utf8(rel, bytes, |text| {
                text.replace("impasto_plugin_template", &module_name)
            }),
            "src/main/ets/Plugin.ets" => rewrite_utf8(rel, bytes, |text| {
                text.replace(DEFAULT_PLUGIN_PACKAGE, package)
            }),
            _ => Ok(bytes.to_vec()),
        },
    )
}
