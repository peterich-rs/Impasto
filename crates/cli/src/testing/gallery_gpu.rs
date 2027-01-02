//! Mounts the Gallery with the production JSX compiler and host runtime.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

use anyhow::{Context as _, Result, bail, ensure};
use impasto::session::{
    FrameOutput, FrameTime, Method, Metrics, Module, ModuleConfig, ModuleExports, ModuleRegistry,
    PluginValue, ScriptExecution, Session,
};
use impasto::ui::{
    semantics::{SemanticsAction, SemanticsRole},
    text::{MonoShaper, Shaper},
};
use javascript::session::JsSession;

pub(crate) fn gallery_plugin_manifest(
    framework: &Path,
    modules: &[Module],
) -> Result<javascript::bundler::PluginManifest> {
    let gallery_dir = framework.join(crate::GALLERY_DIR);
    let packages_dir = framework.join("packages").canonicalize()?;
    let app_toml_path = gallery_dir.join("app.toml");
    let app_toml: toml::Value = toml::from_str(
        &fs::read_to_string(&app_toml_path)
            .with_context(|| format!("read {}", app_toml_path.display()))?,
    )
    .with_context(|| format!("parse {}", app_toml_path.display()))?;
    let deps = app_toml
        .get("dependencies")
        .and_then(toml::Value::as_table)
        .with_context(|| format!("missing [dependencies] in {}", app_toml_path.display()))?;
    let native_specifiers: BTreeSet<&str> = modules.iter().map(|module| module.specifier).collect();
    let mut entries = BTreeMap::new();
    for (dep_name, dep_value) in deps {
        let rel_path = dep_value
            .get("path")
            .and_then(toml::Value::as_str)
            .with_context(|| {
                format!(
                    "expected explicit path dependency for {dep_name} in {}",
                    app_toml_path.display()
                )
            })?;
        let pkg_dir = gallery_dir.join(rel_path).canonicalize().with_context(|| {
            format!(
                "resolve {dep_name} at {}",
                gallery_dir.join(rel_path).display()
            )
        })?;
        ensure!(
            pkg_dir.starts_with(&packages_dir),
            "{dep_name} resolved outside {}: {}",
            packages_dir.display(),
            pkg_dir.display()
        );
        let pkg_json_path = pkg_dir.join("package.json");
        let pkg_json: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(&pkg_json_path)
                .with_context(|| format!("read {}", pkg_json_path.display()))?,
        )
        .with_context(|| format!("parse {}", pkg_json_path.display()))?;
        let exports = pkg_json
            .get("exports")
            .and_then(serde_json::Value::as_object)
            .with_context(|| format!("missing exports map in {}", pkg_json_path.display()))?;
        for (subpath, target_value) in exports {
            let target_rel = target_value.as_str().with_context(|| {
                format!(
                    "expected string export target for {dep_name} {subpath} in {}",
                    pkg_json_path.display()
                )
            })?;
            let specifier = if subpath == "." {
                dep_name.clone()
            } else if let Some(rest) = subpath.strip_prefix("./") {
                format!("{dep_name}/{rest}")
            } else {
                bail!(
                    "unexpected export key {subpath:?} in {}",
                    pkg_json_path.display()
                );
            };
            // Skip native stub entries so `manifest.modules` resolves them as externals.
            if native_specifiers.contains(specifier.as_str()) {
                continue;
            }
            let target = pkg_dir.join(target_rel).canonicalize().with_context(|| {
                format!(
                    "resolve export {specifier} at {}",
                    pkg_dir.join(target_rel).display()
                )
            })?;
            entries.insert(specifier, target);
        }
    }
    let native_modules = modules.iter().map(|module| {
        (
            module.specifier.to_owned(),
            module
                .methods
                .iter()
                .map(|method| method.name.to_owned())
                .collect(),
        )
    });
    Ok(javascript::bundler::PluginManifest::new(
        "headless".to_owned(),
        entries,
        BTreeSet::new(),
        native_modules,
    ))
}

fn open_gallery(shaper: impl Shaper + 'static) -> Result<JsSession> {
    let framework = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()?;
    let root = framework.join("examples/gallery");
    let modules = vec![
        Module {
            name: "Storage",
            specifier: "@impasto/storage/native",
            methods: vec![
                Method::sync("openStorage", |_| Err("unlinked scene".into())),
                Method::sync("openSecureStorage", |_| Err("unlinked scene".into())),
                Method::sync("openTestStorage", |_| Err("unlinked scene".into())),
                Method::sync("deleteStorage", |_| Ok(PluginValue::Bool(false))),
                Method::sync("deleteSecureStorage", |_| Ok(PluginValue::Bool(false))),
                Method::sync("isSecureHostAvailable", |_| Ok(PluginValue::Bool(false))),
                Method::sync("secureGet", |_| Err("unlinked scene".into())),
                Method::sync("secureSet", |_| Err("unlinked scene".into())),
                Method::sync("secureRemove", |_| Err("unlinked scene".into())),
                Method::sync("secureContains", |_| Err("unlinked scene".into())),
                Method::sync("secureClear", |_| Err("unlinked scene".into())),
            ],
            exports: ModuleExports::default(),
        },
        Module {
            name: "Linking",
            specifier: "@impasto/linking/native",
            methods: vec![Method::sync("getInitialURL", |_| Ok(PluginValue::Null))],
            exports: ModuleExports {
                object: true,
                ..Default::default()
            },
        },
        Module {
            name: "Clipboard",
            specifier: "@impasto/clipboard/native",
            methods: Vec::new(),
            exports: ModuleExports {
                object: true,
                ..Default::default()
            },
        },
        Module {
            name: "Devtools",
            specifier: "@impasto/devtools/native",
            methods: vec![
                Method::sync("enabled", |_| Ok(PluginValue::Bool(false))),
                Method::sync("openSource", |_| Ok(PluginValue::Bool(false))),
            ],
            exports: ModuleExports::default(),
        },
    ];
    let plugins = gallery_plugin_manifest(&framework, &modules)?;
    let code = javascript::bundler::bundle(javascript::bundler::BundleOptions {
        entry: root.join("src/quotes.tsx"),
        root,
        framework,
        plugins: Some(plugins),
        ..Default::default()
    })?
    .code;
    let mut session = JsSession::open_with(
        &code,
        "gallery.js",
        shaper,
        Box::new(|level, line| {
            if level >= 3 {
                eprintln!("{line}");
            }
        }),
        ModuleConfig {
            registry: ModuleRegistry::new(modules).into(),
            script_execution: ScriptExecution::HeadlessTest,
            ..ModuleConfig::disconnected()
        },
    )?;
    session.metrics(&Metrics::new(430.0, 932.0, 1.0));
    session.set_semantics_enabled(true);
    Ok(session)
}

fn advance(session: &mut JsSession, start: u32, end: u32) -> Result<FrameOutput> {
    let mut rendered = None;
    for tick in start..end {
        let frame = session.frame(FrameTime::at(f64::from(tick) * 16.0));
        let faults = session.take_faults();
        ensure!(faults.is_empty(), "Gallery script faults: {faults:?}");
        if let Some(error) = session.take_script_error() {
            anyhow::bail!("Gallery script failed: {error}");
        }
        if frame.layers.is_some() {
            rendered = Some(frame);
        }
    }
    rendered.context("Gallery did not record a frame")
}

#[test]
fn gallery_mounts_and_opens_a_stock() -> Result<()> {
    let mut session = open_gallery(MonoShaper::default())?;
    advance(&mut session, 0, 8)?;
    let semantics = session.semantics().context("missing Watchlist semantics")?;
    let tencent = semantics
        .nodes
        .iter()
        .find(|node| node.role == SemanticsRole::Button && node.label == "00700 腾讯控股")
        .context("Watchlist did not mount its Tencent row")?;
    ensure!(
        tencent.rect.w > 0.0 && tencent.rect.h > 0.0,
        "Tencent row has no layout"
    );
    session.semantics_action(SemanticsAction::Activate(tencent.id));
    advance(&mut session, 8, 24)?;
    let detail = session
        .semantics()
        .context("missing stock detail semantics")?;
    ensure!(
        detail.nodes.iter().any(|node| node.label == "买入"),
        "stock order action is missing"
    );
    Ok(())
}

#[cfg(feature = "headless-gpu")]
mod gpu_tests {
    use super::{advance, open_gallery};
    use anyhow::{Context as _, Result, ensure};
    use impasto::raster::{FontLibrary, PixelSize, RasterOptions, Rasterizer, SkiaShaper, Status};

    use crate::testing::{SnapshotOptions, install, run};

    #[test]
    fn snapshot_png_uses_the_current_viewport() -> Result<()> {
        use std::{fs, io::BufReader, path::Path};

        let sandbox = tempfile::tempdir()?;
        let entry = sandbox.path().join("snapshot.tsx");
        fs::write(
            &entry,
            r#"
            import { View } from "impasto";
            import { screen, test } from "impasto:test";
            test("snapshot viewport", async () => {
                await screen.mount(() => <View class="w-8 h-8 bg-red-500" />);
                await screen.viewport(57, 93, 1.5);
                await screen.snapshot("resized");
            });
            "#,
        )?;
        let mut options = javascript::bundler::BundleOptions {
            root: sandbox.path().to_owned(),
            entry,
            framework: Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."),
            ..Default::default()
        };
        install(&mut options);
        let bundle = javascript::bundler::bundle(options)?;
        let snapshots = SnapshotOptions {
            root: sandbox.path().to_owned(),
            update: true,
        };
        let report = run(&bundle.code, "snapshot.js", Vec::new(), Some(snapshots));
        let report = match report {
            Err(error)
                if std::env::var_os("IMPASTO_TEST_GPU").is_none()
                    && format!("{error:#}").contains("no graphics device:") =>
            {
                eprintln!("{error:#}");
                return Ok(());
            }
            result => result?,
        };
        assert_eq!(report.passed, 1);
        let file = fs::File::open(sandbox.path().join("resized.png"))?;
        let png = png::Decoder::new(BufReader::new(file)).read_info()?;
        assert_eq!((png.info().width, png.info().height), (86, 140));
        Ok(())
    }

    #[test]
    fn gallery_renders_headless_gpu() -> Result<()> {
        let fonts = FontLibrary::new();
        let mut shaper = SkiaShaper::new(fonts.clone());
        ensure!(
            shaper.register("Sans", impasto::raster::DEFAULT_SANS_FONT),
            "failed to register the Gallery smoke-test font"
        );
        let mut raster = match Rasterizer::headless(RasterOptions::default(), fonts) {
            Ok(raster) => raster,
            Err(Status::NoDevice(backend)) if std::env::var_os("IMPASTO_TEST_GPU").is_none() => {
                eprintln!("headless {backend:?} unavailable");
                return Ok(());
            }
            Err(error) => return Err(error.into()),
        };
        let mut session = open_gallery(shaper)?;
        let frame = advance(&mut session, 0, 12)?;
        let scene = frame.layers.context("Gallery has no layer tree")?;
        raster.submit_scene(scene, 1.0, None, |_| None)?;
        let mut target = None;
        let size = PixelSize::new(430, 932);
        raster.render_offscreen(&mut target, size, true)?;
        let rgba =
            raster.read_offscreen_rgba(target.as_ref().context("missing offscreen target")?)?;
        let pixels = rgba.as_chunks::<4>().0;
        let first = pixels.first().context("empty GPU readback")?;
        ensure!(
            pixels.iter().any(|pixel| pixel != first),
            "Gallery frame is a uniform color"
        );
        let stats = raster.submit_stats();
        ensure!(
            stats.render.draws > 10,
            "Gallery drew too few batches: {:?}",
            stats.render
        );
        Ok(())
    }
}
