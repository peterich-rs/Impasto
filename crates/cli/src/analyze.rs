use crate::{app::App, plugins, toolchain};
use anyhow::{Context as _, Result, bail};
use std::{
    collections::BTreeMap,
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

pub(crate) fn standard(tsc: Option<&Path>) -> Result<()> {
    let tsc = crate::typescript::ensure(tsc)?;
    let sandbox = tempfile::tempdir()?;
    let declarations = sandbox.path().join("standard.d.ts");
    let fixture = sandbox.path().join("standard.ts");
    fs::write(
        &declarations,
        javascript::standard::StandardProfile::new().declarations(),
    )?;
    fs::write(
        &fixture,
        concat!(
            include_str!("../../javascript/tests/fixtures/standard.ts"),
            "\nfunction checkHostPackages() {\n",
            "  // @ts-expect-error AbortSignal uses the controller or its factory.\n",
            "  new AbortSignal();\n",
            "  // @ts-expect-error fetch lives in @impasto/http.\n",
            "  fetch('https://example.test/');\n",
            "  // @ts-expect-error WebSocket lives in @impasto/websocket.\n",
            "  new WebSocket('wss://example.test/');\n",
            "}\n",
        ),
    )?;
    let mut command = Command::new(tsc);
    command
        .args([
            "--strict", "--noEmit", "--target", "es2022", "--lib", "es2022",
        ])
        .args([declarations, fixture]);
    toolchain::run(command, "JavaScript 标准库 TypeScript 检查")
}

/// Type-checks all public framework exports and the framework's consumer fixtures.
pub fn framework(tsc: Option<&Path>) -> Result<()> {
    let framework = toolchain::framework()?;
    let packages = framework.join("packages");
    let sandbox = tempfile::tempdir()?;

    let mut registrar = impasto::PluginRegistrar::default();
    impasto_bundled_plugins::register(&mut registrar);
    impasto_camera::register(&mut registrar);
    let mut native = BTreeMap::new();
    for (index, module) in registrar.describe()?.into_iter().enumerate() {
        let declaration = sandbox.path().join(format!("native-{index}.d.ts"));
        fs::write(&declaration, module.typescript)?;
        native.insert(module.specifier.to_owned(), declaration);
    }

    let mut exports = BTreeMap::new();
    for package in fs::read_dir(&packages)? {
        let root = package?.path();
        let manifest = root.join("package.json");
        if !manifest.is_file() {
            continue;
        }
        let manifest: PackageExports = serde_json::from_slice(&fs::read(&manifest)?)
            .with_context(|| format!("读取 {}", manifest.display()))?;
        for (subpath, entry) in manifest.exports {
            let suffix = if subpath == "." {
                ""
            } else {
                subpath
                    .strip_prefix('.')
                    .context("无效的 package exports 子路径")?
            };
            let name = format!("{}{suffix}", manifest.name);
            anyhow::ensure!(
                exports.insert(name.clone(), root.join(entry)).is_none(),
                "重复导出 {name}"
            );
        }
    }

    let entry = sandbox.path().join("framework.ts");
    let mut imports = String::new();
    let mut paths = BTreeMap::from([
        (
            "solid-js".to_owned(),
            [packages.join("reactive/src/api.d.ts")],
        ),
        (
            "solid-js/jsx-runtime".to_owned(),
            [packages.join("solid-renderer/src/jsx.ts")],
        ),
    ]);
    let mut files = vec![
        entry.clone(),
        packages.join("reactive/src/modules.d.ts"),
        packages.join("solid-renderer/src/jsx.ts"),
        framework.join("crates/testing/src/test.d.ts"),
        framework.join("crates/bundler/assets.d.ts"),
    ];
    for (name, path) in exports {
        anyhow::ensure!(path.is_file(), "导出 {name} 缺少文件 {}", path.display());
        if native.contains_key(&name) {
            // The native declaration describes the application ABI. Check the fallback source too.
            files.push(path);
        } else {
            paths.insert(name, [path]);
        }
    }
    paths.extend(native.into_iter().map(|(name, path)| (name, [path])));
    for name in paths
        .keys()
        .filter(|name| name.as_str() != "solid-js/jsx-runtime")
    {
        writeln!(imports, "import {};", serde_json::to_string(name)?)?;
    }
    fs::write(entry, imports)?;
    let config = sandbox.path().join("tsconfig.json");
    fs::write(
        &config,
        serde_json::to_vec_pretty(&serde_json::json!({
            "extends": packages.join("solid-ui/tsconfig.types.json"),
            "compilerOptions": {
                "target": "ES2022", "module": "ESNext", "moduleResolution": "Bundler",
                "jsx": "preserve", "jsxImportSource": "solid-js", "allowImportingTsExtensions": true,
                "strict": true, "noEmit": true, "noUncheckedSideEffectImports": true,
                "types": [], "paths": paths,
            },
            "files": files,
        }))?,
    )?;
    let mut command = Command::new(crate::typescript::ensure(tsc)?);
    command.arg("--project").arg(config).arg("--noEmit");
    toolchain::run(command, "框架 TypeScript 检查")
}

#[derive(serde::Deserialize)]
struct PackageExports {
    name: String,
    exports: BTreeMap<String, String>,
}

pub fn analyze(
    platform: Option<&str>,
    tsc: Option<&Path>,
    all_targets: bool,
    deny_warnings: bool,
    flavor: Option<&str>,
) -> Result<()> {
    let root = std::env::current_dir()?;
    let plugin = !root.join("app.toml").is_file() && root.join("plugin.toml").is_file();
    let app = if plugin {
        anyhow::ensure!(flavor.is_none(), "--flavor 只适用于应用");
        App::for_plugin(root)?
    } else {
        App::current_flavor(flavor)?
    };
    let targets = if all_targets {
        app.targets.iter().map(String::as_str).collect::<Vec<_>>()
    } else {
        vec![
            platform
                .or_else(|| app.targets.first().map(String::as_str))
                .context("没有分析目标")?,
        ]
    };
    let tsc = crate::typescript::ensure(tsc)?;
    let framework = toolchain::framework()?;
    let compiler_cache = bundler::ModuleCache::default();
    let config = app.root.join("tsconfig.json");
    let config = if config.is_file() && app.flavor.is_none() {
        config
    } else if plugin {
        app.generated_dir().join("tsconfig.plugin.json")
    } else {
        app.generated_dir().join("tsconfig.generated.json")
    };
    let plugin_entry = if plugin {
        let package: serde_json::Value =
            serde_json::from_slice(&fs::read(app.root.join("package.json"))?)?;
        Some(
            app.root
                .join(package["exports"]["."].as_str().context("插件缺少主导出")?),
        )
    } else {
        None
    };
    let mut errors = Vec::new();
    let mut checked_rust = false;
    if app.enforce_dependencies {
        let mut sources = Vec::new();
        for directory in ["src", "tests"] {
            collect_sources(&app.root.join(directory), &mut sources)?;
        }
        sources.sort();
        for source in sources {
            if let Err(error) = bundler::validate_package_imports(&source, &app.dependencies) {
                errors.push(format!("{error:#}"));
            }
        }
    }
    for target in targets {
        let native = match app
            .require(target)
            .and_then(|()| plugins::prepare(&app, target, false))
        {
            Ok(native) => native,
            Err(error) => {
                errors.push(format!("{target}: {error:#}"));
                continue;
            }
        };
        if !checked_rust && let Some(local) = &app.native {
            let mut cargo = Command::new("cargo");
            cargo
                .current_dir(&app.root)
                .args(["check", "--all-targets", "--manifest-path"])
                .arg(app.root.join(&local.path).join("Cargo.toml"))
                .env("CARGO_TARGET_DIR", app.build_dir().join("analysis/target"));
            if app.flavor.is_some() {
                cargo
                    .arg("--config")
                    .arg(native.workspace.join(".cargo/config.toml"))
                    .arg("--config")
                    .arg(native.workspace.join("Cargo.toml"));
            }
            if let Err(error) = toolchain::run(cargo, "Rust 检查") {
                errors.push(format!("Rust: {error:#}"));
            }
            checked_rust = true;
        }
        let mut command = Command::new(&tsc);
        command
            .current_dir(&app.root)
            .arg("--project")
            .arg(&config)
            .arg("--noEmit");
        if let Err(error) = toolchain::run(command, "TypeScript 检查") {
            errors.push(format!("{target}: {error:#}"));
        }
        match bundler::bundle_with_cache(
            bundler::BundleOptions {
                root: app.root.clone(),
                assets_dir: Some(app.assets().to_path_buf()),
                entry: plugin_entry
                    .clone()
                    .unwrap_or_else(|| app.entry_for(Some(target))),
                framework: framework.clone(),
                plugins: Some(native.linker_manifest()),
                defines: app.defines(&Default::default()),
                declared_packages: app.enforce_dependencies.then(|| app.dependencies.clone()),
                ..Default::default()
            },
            Some(&compiler_cache),
        ) {
            Ok(linked) => {
                let warnings = linked
                    .warnings
                    .iter()
                    .filter(|warning| {
                        let Some(source) = warning.lines().next().map(Path::new) else {
                            return true;
                        };
                        !source.starts_with(&framework) || source.starts_with(&app.root)
                    })
                    .collect::<Vec<_>>();
                for warning in &warnings {
                    eprintln!("{target}: {warning}");
                }
                if deny_warnings && !warnings.is_empty() {
                    errors.push(format!("{target}: {} 条编译警告", warnings.len()));
                }
            }
            Err(error) => errors.push(format!("{target}: {error:#}")),
        }
    }
    if !errors.is_empty() {
        bail!("{}", errors.join("\n"));
    }
    Ok(())
}

fn collect_sources(directory: &Path, sources: &mut Vec<PathBuf>) -> Result<()> {
    if !directory.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            if !entry.file_name().to_string_lossy().starts_with('.')
                && entry.file_name() != "node_modules"
            {
                collect_sources(&entry.path(), sources)?;
            }
        } else if entry
            .path()
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| {
                matches!(extension, "js" | "jsx" | "ts" | "tsx" | "mts" | "cts")
            })
        {
            sources.push(entry.path());
        }
    }
    Ok(())
}
