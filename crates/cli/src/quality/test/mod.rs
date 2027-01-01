use crate::{plugins, project::app::App, project::toolchain};
use anyhow::{Context, Result, bail};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

pub(crate) struct Options {
    pub trace: bool,
    pub gpu: bool,
    pub update: bool,
    pub watch: bool,
    pub filter: Option<String>,
}

pub fn test(
    project_root: &Path,
    bundle: Option<PathBuf>,
    framework_suite: bool,
    platform: Option<&str>,
    options: Options,
) -> Result<()> {
    if framework_suite {
        if crate::bundled_plugins().is_none() {
            bail!("`impasto test --framework` requires the workspace `impasto-dev` runner");
        }
        let root = toolchain::framework()?;
        let descriptions = module_descriptions()?;
        let manifest = framework_plugin_manifest(&root, &descriptions)?;
        return run_project(&root, &root, None, Some(&manifest), &options, None, None);
    }
    let bundle = bundle.map(|path| project_root.join(path));
    let app =
        if !project_root.join("app.toml").is_file() && project_root.join("plugin.toml").is_file() {
            App::for_plugin(project_root.to_path_buf())?
        } else {
            App::in_dir(project_root)?
        };
    let snapshots = options.gpu.then(|| crate::testing::SnapshotOptions {
        root: app.root.join("tests/__snapshots__"),
        update: options.update,
    });
    if options.gpu && !cfg!(feature = "headless-gpu") {
        bail!("impasto test --gpu requires the headless-gpu feature");
    }
    if let Some(bundle) = bundle.as_ref() {
        if bundle
            .extension()
            .is_some_and(|extension| extension == "bin")
        {
            if options.watch || options.filter.is_some() {
                bail!("--watch and --filter require test sources");
            }
            return run_bytecode(bundle);
        }
        if bundle
            .extension()
            .is_some_and(|extension| extension == "js")
        {
            if options.watch {
                bail!("--watch requires a test entry");
            }
            let code = fs::read_to_string(bundle)?;
            let sandbox = tempfile::tempdir()?;
            let report = crate::testing::run_filtered_with_modules(
                &code,
                &bundle.to_string_lossy(),
                |runtime| modules(sandbox.path(), runtime.clone()),
                snapshots,
                Some(app.assets().to_path_buf()),
                options.filter,
            )?;
            print_report(bundle, &report, options.trace);
            return Ok(());
        }
    }
    let framework = toolchain::framework()?;
    let target = platform
        .or_else(|| app.targets.first().map(String::as_str))
        .context("no test target")?;
    app.require(target)?;
    let native = plugins::prepare(&app, target, false)?;
    run_project(
        &app.root,
        &framework,
        Some((&app, &native)),
        None,
        &options,
        snapshots.as_ref(),
        bundle,
    )
}

fn entries(root: &Path, app: Option<&App>, single: Option<&Path>) -> Result<Vec<PathBuf>> {
    if let Some(entry) = single {
        return Ok(vec![root.join(entry)]);
    }
    let mut entries = Vec::new();
    if let Some(app) = app {
        collect(&root.join("src"), &mut entries)?;
        collect(&root.join("tests"), &mut entries)?;
        if entries.is_empty() {
            entries.push(app.entry.clone());
        }
    } else {
        for package in fs::read_dir(root.join("packages"))? {
            let package = package?;
            if package.file_type()?.is_dir() {
                collect(&package.path(), &mut entries)?;
            }
        }
    }
    entries.sort();
    Ok(entries)
}

type Inputs = BTreeMap<PathBuf, BTreeSet<PathBuf>>;
type TestLinkers = Mutex<BTreeMap<PathBuf, javascript::bundler::WatchLinker>>;

fn run_project(
    root: &Path,
    framework: &Path,
    native: Option<(&App, &plugins::NativeBuild)>,
    framework_plugins: Option<&javascript::bundler::PluginManifest>,
    options: &Options,
    snapshots: Option<&crate::testing::SnapshotOptions>,
    single: Option<PathBuf>,
) -> Result<()> {
    let app = native.map(|(app, _)| app);
    let native = native.map(|(_, native)| native);
    let runner = native
        .map(|native| native.test_runner(framework, snapshots.is_some()))
        .transpose()?
        .flatten();
    let compiler_cache = javascript::bundler::ModuleCache::default();
    let linkers = options.watch.then(TestLinkers::default);
    let mut changes = Vec::new();
    let mut inputs = Inputs::new();
    let mut known = entries(root, app, single.as_deref())?;
    let mut selected = known.clone();
    let scope = |inputs: &Inputs| {
        let mut scope = crate::workflow::watch::Scope::new(
            root,
            if app.is_some() {
                &["src", "tests"]
            } else {
                &["src", "tests", "assets", "packages"]
            },
            &["tsconfig.json", "app.toml"],
        );
        scope.extend(inputs.values().flatten().chain(single.iter()));
        scope.extend(app.map(|app| app.assets().to_path_buf()).iter());
        scope
    };
    let mut watch = if options.watch {
        let (events, rx) = crate::workflow::dev::events()?;
        Some((
            crate::workflow::watch::ProjectWatch::new(scope(&inputs), events)?,
            rx,
        ))
    } else {
        None
    };
    loop {
        if let Err(error) = run_sources(
            &TestBatch {
                root,
                framework,
                app,
                native,
                framework_plugins,
                runner: runner.as_deref(),
                options,
                snapshots,
                compiler_cache: &compiler_cache,
                linkers: linkers.as_ref(),
                changes: &changes,
            },
            &selected,
            &mut inputs,
        ) {
            if !options.watch {
                return Err(error);
            }
            eprintln!("{error:#}");
        }
        let Some((watcher, events)) = &mut watch else {
            return Ok(());
        };
        watcher.set_scope(scope(&inputs))?;

        selected.clear();
        while selected.is_empty() {
            let changed = match events.recv()? {
                crate::workflow::dev::Event::Files(batch) => watcher.reconcile(batch)?,
                crate::workflow::dev::Event::Warning(message) => {
                    eprintln!("impasto: {message}");
                    continue;
                }
                crate::workflow::dev::Event::Shutdown => return Ok(()),
                _ => continue,
            };
            if changed.is_empty() {
                continue;
            }
            let rescan_all = changed.iter().any(|path| {
                path.file_name()
                    .is_some_and(|name| matches!(name.to_str(), Some("app.toml" | "tsconfig.json")))
            });
            let all = entries(root, app, single.as_deref())?;
            inputs.retain(|entry, _| all.contains(entry));
            selected.extend(
                all.iter()
                    .filter(|entry| {
                        rescan_all
                            || !known.contains(entry)
                            || changed.contains(entry)
                            || inputs
                                .get(*entry)
                                .is_none_or(|deps| changed.iter().any(|path| deps.contains(path)))
                    })
                    .cloned(),
            );
            known = all;
            changes = changed;
        }
    }
}

struct TestBatch<'a> {
    root: &'a Path,
    framework: &'a Path,
    native: Option<&'a plugins::NativeBuild>,
    framework_plugins: Option<&'a javascript::bundler::PluginManifest>,
    app: Option<&'a App>,
    runner: Option<&'a Path>,
    options: &'a Options,
    snapshots: Option<&'a crate::testing::SnapshotOptions>,
    compiler_cache: &'a javascript::bundler::ModuleCache,
    linkers: Option<&'a TestLinkers>,
    changes: &'a [PathBuf],
}

fn run_sources(batch: &TestBatch<'_>, entries: &[PathBuf], inputs: &mut Inputs) -> Result<()> {
    let TestBatch {
        root,
        framework,
        app,
        native,
        framework_plugins,
        runner,
        options,
        snapshots,
        compiler_cache,
        linkers,
        changes,
    } = *batch;
    let trace = options.trace;
    let workers = if snapshots.is_some() {
        1
    } else {
        std::thread::available_parallelism().map_or(1, |parallel| parallel.get().min(4))
    }
    .min(entries.len());
    let next = AtomicUsize::new(0);
    let results = std::thread::scope(|scope| {
        let workers = (0..workers)
            .map(|_| {
                let next = &next;
                scope.spawn(move || {
                    let mut reports = Vec::new();
                    while let Some(entry) = entries.get(next.fetch_add(1, Ordering::Relaxed)) {
                        let mut dependencies = None;
                        let mut test = || {
                            let sandbox = tempfile::tempdir()?;
                            let entry = root.join(entry);
                            let external_specifiers =
                                if runner.is_some() || framework_plugins.is_some() {
                                    Default::default()
                                } else {
                                    module_specifiers()?
                                };
                            let mut link_options = javascript::bundler::BundleOptions {
                                root: root.to_path_buf(),
                                assets_dir: app.map(|app| app.assets().to_path_buf()),
                                defines: app.map_or_else(Default::default, |app| {
                                    app.defines(&Default::default())
                                }),
                                declared_packages: app
                                    .filter(|app| app.enforce_dependencies)
                                    .map(|app| app.dependencies.clone()),
                                entry: entry.clone(),
                                framework: framework.to_path_buf(),
                                plugins: native
                                    .map(plugins::NativeBuild::linker_manifest)
                                    .or_else(|| framework_plugins.cloned()),
                                externals: external_specifiers,
                                ..Default::default()
                            };
                            crate::testing::install(&mut link_options);
                            link_options
                                .externals
                                .insert("impasto:test/fixtures".to_owned());
                            let linked = if let Some(linkers) = linkers {
                                let mut linker = linkers
                                    .lock()
                                    .map_err(|_| anyhow::anyhow!("test linkers unavailable"))?
                                    .remove(&entry)
                                    .unwrap_or_default();
                                linker.set_changes(Some(changes.to_vec()));
                                let result =
                                    linker.bundle_with_cache(link_options, Some(compiler_cache));
                                linkers
                                    .lock()
                                    .map_err(|_| anyhow::anyhow!("test linkers unavailable"))?
                                    .insert(entry.clone(), linker);
                                result?
                            } else {
                                javascript::bundler::bundle_with_cache(
                                    link_options,
                                    Some(compiler_cache),
                                )?
                            };
                            dependencies = Some(
                                linked
                                    .inputs
                                    .into_iter()
                                    .filter(|path| path.is_absolute())
                                    .collect(),
                            );
                            let code = linked.code;
                            let snapshots = snapshots.cloned().map(|mut options| {
                                if let Ok(relative) = entry.strip_prefix(root) {
                                    options.root.push(relative);
                                } else if let Some(file) = entry.file_name() {
                                    options.root.push(file);
                                }
                                options
                            });
                            if let Some(runner) = runner {
                                let script = sandbox.path().join("test.js");
                                fs::write(&script, code)?;
                                let mut command = Command::new(runner);
                                command.arg(root).arg(&entry).arg(script).arg(if trace {
                                    "trace"
                                } else {
                                    "plain"
                                });
                                if let Some(snapshot) = snapshots {
                                    command.arg(snapshot.root).arg(if snapshot.update {
                                        "update"
                                    } else {
                                        "compare"
                                    });
                                }
                                command.env_remove("IMPASTO_TEST_FILTER");
                                command.env_remove("IMPASTO_TEST_ASSETS");
                                if let Some(app) = app {
                                    command.env("IMPASTO_TEST_ASSETS", app.assets());
                                }
                                if let Some(filter) = &options.filter {
                                    command.env("IMPASTO_TEST_FILTER", filter);
                                }
                                let output = command.output().context(
                                    "Run the headless test host for the app's Rust code",
                                )?;
                                if !output.status.success() {
                                    bail!("{}", String::from_utf8_lossy(&output.stderr).trim());
                                }
                                return Ok(String::from_utf8(output.stdout)?.trim_end().to_owned());
                            }
                            let sandbox_path = sandbox.path().to_path_buf();
                            let entry_for_modules = entry.clone();
                            let report = crate::testing::run_filtered_with_modules(
                                &code,
                                &entry.to_string_lossy(),
                                move |runtime| {
                                    let mut modules = modules(&sandbox_path, runtime.clone())?;
                                    modules.push(crate::testing::fixture_module(
                                        root,
                                        &entry_for_modules,
                                    )?);
                                    Ok::<_, anyhow::Error>(modules)
                                },
                                snapshots,
                                app.map(|app| app.assets().to_path_buf()),
                                options.filter.clone(),
                            )?;
                            Ok(crate::testing::format_report(&entry, &report, trace))
                        };
                        let report = test();
                        reports.push((entry, dependencies, report));
                    }
                    reports
                })
            })
            .collect::<Vec<_>>();
        let mut results = Vec::new();
        for worker in workers {
            results.extend(
                worker
                    .join()
                    .map_err(|_| anyhow::anyhow!("test worker panicked"))?,
            );
        }
        Ok::<_, anyhow::Error>(results)
    })?;
    let mut results = results;
    results.sort_by_key(|(entry, _, _)| *entry);
    let mut failures = Vec::new();
    for (entry, dependencies, result) in results {
        if let Some(dependencies) = dependencies {
            inputs.insert(entry.clone(), dependencies);
        } else {
            inputs.remove(entry);
        }
        match result {
            Ok(report) => println!("{report}"),
            Err(error) => failures.push(format!("{}: {error:#}", entry.display())),
        }
    }
    if !failures.is_empty() {
        bail!("{}", failures.join("\n"));
    }
    println!("{} headless test entries passed", entries.len());
    Ok(())
}

fn register_bundled_plugins(registrar: &mut impasto::PluginRegistrar) {
    if let Some(register) = crate::bundled_plugins() {
        register(registrar);
    }
}

#[derive(serde::Deserialize)]
struct PackageExports {
    name: String,
    exports: BTreeMap<String, String>,
}

fn module_descriptions() -> Result<Vec<impasto::ModuleDescriptor>> {
    let mut registrar = impasto::PluginRegistrar::default();
    register_bundled_plugins(&mut registrar);
    registrar
        .describe()
        .map_err(|error| anyhow::anyhow!("{error}"))
}

fn framework_plugin_manifest(
    framework: &Path,
    descriptions: &[impasto::ModuleDescriptor],
) -> Result<javascript::bundler::PluginManifest> {
    let packages_dir = framework.join("packages").canonicalize()?;
    let native_specifiers: BTreeSet<&str> = descriptions.iter().map(|d| d.specifier).collect();
    let mut package_dirs = Vec::new();
    for entry in fs::read_dir(&packages_dir)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() && path.join("plugin.toml").is_file() {
            package_dirs.push(path);
        }
    }
    package_dirs.sort();
    let mut entries = BTreeMap::new();
    for pkg_dir in package_dirs {
        let pkg_dir = pkg_dir.canonicalize()?;
        anyhow::ensure!(
            pkg_dir.starts_with(&packages_dir),
            "framework package resolved outside {}: {}",
            packages_dir.display(),
            pkg_dir.display()
        );
        let manifest_path = pkg_dir.join("package.json");
        let manifest: PackageExports = serde_json::from_slice(
            &fs::read(&manifest_path)
                .with_context(|| format!("read {}", manifest_path.display()))?,
        )
        .with_context(|| format!("parse {}", manifest_path.display()))?;
        for (subpath, target_rel) in manifest.exports {
            let specifier = if subpath == "." {
                manifest.name.clone()
            } else if let Some(rest) = subpath.strip_prefix("./") {
                format!("{}/{rest}", manifest.name)
            } else {
                bail!(
                    "unexpected export key {subpath:?} in {}",
                    manifest_path.display()
                );
            };
            // Keep native stub specifiers out of `entries` so `manifest.modules` resolves them as externals.
            if native_specifiers.contains(specifier.as_str()) {
                continue;
            }
            let target = pkg_dir.join(&target_rel).canonicalize().with_context(|| {
                format!(
                    "resolve export {specifier} at {}",
                    pkg_dir.join(&target_rel).display()
                )
            })?;
            anyhow::ensure!(
                target.starts_with(&pkg_dir) && target.is_file(),
                "framework export {specifier} resolved outside {}: {}",
                pkg_dir.display(),
                target.display()
            );
            anyhow::ensure!(
                entries.insert(specifier.clone(), target).is_none(),
                "duplicate framework export {specifier}"
            );
        }
    }
    let native_modules = descriptions.iter().map(|desc| {
        (
            desc.specifier.to_owned(),
            desc.exports.iter().map(|name| (*name).to_owned()).collect(),
        )
    });
    Ok(javascript::bundler::PluginManifest::new(
        "framework-test".to_owned(),
        entries,
        BTreeSet::new(),
        native_modules,
    ))
}

fn module_specifiers() -> Result<BTreeSet<String>> {
    Ok(module_descriptions()?
        .into_iter()
        .map(|entry| entry.specifier.to_owned())
        .collect())
}

fn modules(root: &Path, runtime: impasto::Runtime) -> Result<Vec<impasto::session::Module>> {
    let mut registrar = impasto::PluginRegistrar::default();
    register_bundled_plugins(&mut registrar);
    let context =
        impasto::PluginContext::new_unhosted(runtime, impasto::AppPaths::isolated(root)?, |_| {
            false
        });
    registrar
        .build(&context)
        .map_err(|error| anyhow::anyhow!("{error}"))
}

fn print_report(path: &Path, report: &crate::testing::Report, trace: bool) {
    println!("{}", crate::testing::format_report(path, report, trace));
}

fn collect(path: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    if !path.exists() {
        return Ok(());
    }
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        if entry.file_type()?.is_dir()
            && !["build", "node_modules", "target", ".impasto"]
                .iter()
                .any(|name| entry.file_name() == *name)
        {
            collect(&entry.path(), out)?;
        } else if entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.ends_with(".test.ts") || name.ends_with(".test.tsx"))
        {
            out.push(entry.path());
        }
    }
    Ok(())
}
#[expect(
    unsafe_code,
    reason = "loads a trusted local build artifact selected by the caller"
)]
fn run_bytecode(bundle: &Path) -> Result<()> {
    let bytes = fs::read(bundle)?;
    let sandbox = tempfile::tempdir()?;
    let config = impasto::session::ModuleConfig {
        registry: impasto::session::ModuleRegistry::new(modules(
            sandbox.path(),
            impasto::Runtime::default(),
        )?)
        .into(),
        ..impasto::session::ModuleConfig::disconnected()
    };
    let name = bundle.to_string_lossy();
    let log: javascript::session::ConsoleLog = Box::new(|level, line| {
        if level >= 3 {
            eprintln!("{line}");
        }
    });
    // SAFETY: the caller supplies an unmodified locally compiled IQJS file.
    let trusted = unsafe { javascript::runtime::TrustedBytecode::from_bytes(&bytes) };
    let mut session = javascript::session::open_trusted_bytecode(
        trusted,
        &name,
        impasto::ui::text::MonoShaper::default(),
        log,
        config,
    )?;
    session.metrics(&impasto::session::Metrics::new(360.0, 640.0, 2.0));
    for step in 0..4 {
        session.frame(impasto::session::FrameTime::at(f64::from(step) * 16.0));
    }
    if let Some(error) = session
        .take_script_error()
        .filter(|error| error != &impasto::ui::Error::NoRoot.to_string())
    {
        bail!("{error}");
    }
    if let Some(fault) = session
        .take_faults()
        .iter()
        .find(|fault| fault.message != impasto::ui::Error::NoRoot.to_string())
    {
        bail!("{}: {}", fault.source, fault.message);
    }
    Ok(())
}

#[cfg(test)]
mod hot_gallery;

#[cfg(test)]
mod framework_manifest_tests {
    use super::*;

    fn stub_descriptor(
        name: &'static str,
        specifier: &'static str,
        exports: Vec<&'static str>,
    ) -> impasto::ModuleDescriptor {
        impasto::ModuleDescriptor {
            abi_version: impasto::PLUGIN_ABI_VERSION,
            name,
            specifier,
            typescript: String::new(),
            exports,
            export_signatures: BTreeMap::new(),
            selectable_exports: false,
        }
    }

    #[test]
    fn framework_manifest_resolves_cross_package_js_and_native_specifiers() -> Result<()> {
        let framework = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()?;
        let descriptions = vec![
            stub_descriptor(
                "FileSystem",
                "@impasto/file-system/native",
                vec!["isFileSystemHostAvailable", "exists", "openWriter"],
            ),
            stub_descriptor("Http", "@impasto/http/native", vec!["isHttpHostAvailable"]),
        ];
        let manifest = framework_plugin_manifest(&framework, &descriptions)?;

        let sandbox = tempfile::tempdir()?;
        let entry = sandbox.path().join("entry.ts");
        fs::write(
            &entry,
            concat!(
                "import { exists } from \"@impasto/file-system\";\n",
                "import { mockHttp } from \"@impasto/http/testing\";\n",
                "export { exists, mockHttp };\n",
            ),
        )?;

        let without_manifest = javascript::bundler::bundle(javascript::bundler::BundleOptions {
            root: sandbox.path().to_owned(),
            entry: entry.clone(),
            framework: framework.clone(),
            ..Default::default()
        });
        assert!(
            without_manifest.is_err_and(|err| err.to_string().contains("PluginManifest")),
            "production bundling without a manifest must stay rejected"
        );

        let with_manifest = javascript::bundler::bundle(javascript::bundler::BundleOptions {
            root: sandbox.path().to_owned(),
            entry,
            framework,
            plugins: Some(manifest),
            ..Default::default()
        })?;
        assert!(
            with_manifest
                .native_use
                .contains_key("@impasto/file-system/native")
        );
        assert!(
            with_manifest
                .native_use
                .contains_key("@impasto/http/native")
        );
        Ok(())
    }

    #[test]
    fn framework_manifest_rejects_exports_outside_package_and_duplicates() -> Result<()> {
        let root = tempfile::tempdir()?;
        let escape_dir = root.path().join("packages/escape");
        fs::create_dir_all(escape_dir.join("src"))?;
        fs::write(root.path().join("outside.ts"), "export {};\n")?;
        fs::write(escape_dir.join("plugin.toml"), "[plugin]\nplatforms = []\n")?;
        fs::write(
            escape_dir.join("package.json"),
            r#"{"name":"@impasto/escape","exports":{".":"../../outside.ts"}}"#,
        )?;
        let err = framework_plugin_manifest(root.path(), &[]);
        assert!(err.is_err_and(|error| error.to_string().contains("resolved outside")));

        fs::remove_dir_all(root.path().join("packages/escape"))?;
        for dir in ["packages/a", "packages/b"] {
            let pkg = root.path().join(dir);
            fs::create_dir_all(pkg.join("src"))?;
            fs::write(pkg.join("src/index.ts"), "export {};\n")?;
            fs::write(pkg.join("plugin.toml"), "[plugin]\nplatforms = []\n")?;
            fs::write(
                pkg.join("package.json"),
                r#"{"name":"@impasto/dup","exports":{".":"./src/index.ts"}}"#,
            )?;
        }
        let err = framework_plugin_manifest(root.path(), &[]);
        assert!(err.is_err_and(|error| error.to_string().contains("duplicate framework export")));
        Ok(())
    }
}
