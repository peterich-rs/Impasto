//! Full-stack interaction and headless rendering checks driving `examples/workflow-studio`.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use anyhow::{Context as _, Result, bail};
use engine::{
    input::{Button, Buttons, Phase, PointerEvent, PointerKind},
    js::JsSession,
    semantics::SemanticsRole,
    session::{FrameTime, InputEvent, Metrics, ModuleConfig, ScriptExecution, Session},
    text::MonoShaper,
};

fn repo_root() -> Result<PathBuf> {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .context("locate Impasto repository root")
}

fn bundle_studio(tier: &str, mode: &str) -> Result<String> {
    let framework = repo_root()?;
    let root = framework.join("examples/workflow-studio");
    let bundle = bundler::bundle(bundler::BundleOptions {
        root: root.clone(),
        entry: root.join("src/main.tsx"),
        framework,
        release: true,
        defines: BTreeMap::from([
            (
                "__STUDIO_INITIAL_TIER__".to_owned(),
                serde_json::to_string(tier)?,
            ),
            (
                "__STUDIO_INITIAL_MODE__".to_owned(),
                serde_json::to_string(mode)?,
            ),
        ]),
        ..Default::default()
    })?;
    Ok(bundle.code)
}

fn drain_errors(session: &mut JsSession) -> Result<()> {
    if let Some(error) = session.take_script_error() {
        bail!("script error: {error}");
    }
    if let Some(fault) = session.take_faults().into_iter().next() {
        bail!("{}: {}\n{}", fault.source, fault.message, fault.stack);
    }
    Ok(())
}

fn find_semantic_center(
    session: &mut JsSession,
    role: Option<SemanticsRole>,
    label_prefix: &str,
) -> Option<(f32, f32)> {
    let tree = session.semantics()?;
    tree.nodes
        .iter()
        .find(|node| {
            role.is_none_or(|expected| node.role == expected)
                && node.label.starts_with(label_prefix)
                && node.rect.w > 0.0
                && node.rect.h > 0.0
        })
        .map(|node| {
            (
                node.rect.x + node.rect.w * 0.5,
                node.rect.y + node.rect.h * 0.5,
            )
        })
}

fn dispatch_click(session: &mut JsSession, x: f32, y: f32, now_ms: f64) {
    session.pointer(PointerEvent::new(Phase::Down, x, y, now_ms));
    let mut up = PointerEvent::new(Phase::Up, x, y, now_ms + 8.0);
    up.buttons = Buttons::empty();
    session.pointer(up);
}

fn dispatch_drag_step(session: &mut JsSession, phase: Phase, x: f32, y: f32, now_ms: f64) {
    let mut event = PointerEvent::new(phase, x, y, now_ms);
    event.kind = PointerKind::Mouse;
    if phase == Phase::Up {
        event.buttons = Buttons::empty();
        event.button = Button::None;
    } else if phase == Phase::Move {
        event.button = Button::None;
    }
    session.pointer(event);
}

#[test]
fn workflow_studio_mounts_and_handles_full_interactions() -> Result<()> {
    let code = bundle_studio("1x", "interactive")?;
    let mut session = JsSession::open_with(
        &code,
        "workflow-studio/main.js",
        MonoShaper::default(),
        Box::new(|level, line| {
            if level >= 3 {
                eprintln!("{line}");
            }
        }),
        ModuleConfig {
            script_execution: ScriptExecution::HeadlessTest,
            ..ModuleConfig::disconnected()
        },
    )?;
    session.metrics(&Metrics::new(1440.0, 900.0, 2.0));
    session.set_counters(true);

    let first = session.frame(FrameTime::at(0.0));
    drain_errors(&mut session)?;
    let first_trace = first.phases.context("missing first frame phases")?.trace;
    assert!(first_trace.nodes_created > 150, "{first_trace:?}");
    assert!(first_trace.canvas_ops > 50, "{first_trace:?}");
    assert!(first_trace.text_shaped > 20, "{first_trace:?}");

    // Drag a node card on the stage.
    let (card_x, card_y) =
        find_semantic_center(&mut session, None, "Node card 2").context("missing Node card 2")?;
    dispatch_drag_step(&mut session, Phase::Down, card_x, card_y, 8.0);
    for step in 1..=5u16 {
        let delta = f32::from(step) * 8.0;
        dispatch_drag_step(
            &mut session,
            Phase::Move,
            card_x + delta,
            card_y + delta * 0.5,
            8.0 + f64::from(step) * 4.0,
        );
    }
    dispatch_drag_step(&mut session, Phase::Up, card_x + 40.0, card_y + 20.0, 32.0);
    session.pointer(PointerEvent::wheel(420.0, 420.0, 34.0, 0.0, -120.0));

    // Focus the inspector Field and commit text replacement.
    let (field_x, field_y) = find_semantic_center(
        &mut session,
        Some(SemanticsRole::TextField),
        "Node title field",
    )
    .context("missing Node title field")?;
    dispatch_click(&mut session, field_x, field_y, 40.0);
    session.frame(FrameTime {
        interval_ms: 8.333,
        ..FrameTime::at(48.0)
    });
    drain_errors(&mut session)?;
    session.input(InputEvent::Replace {
        text: "Cubic Remap Master".to_owned(),
        start: 18,
        end: 18,
        compose_start: -1,
        compose_end: -1,
    });

    // Toggle compact typography density to trigger Taffy reflow.
    let (toggle_x, toggle_y) = find_semantic_center(
        &mut session,
        Some(SemanticsRole::Button),
        "Toggle compact text",
    )
    .context("missing Toggle compact text")?;
    dispatch_click(&mut session, toggle_x, toggle_y, 56.0);

    // Switch to Tour choreography and step 8 frames.
    let (tour_x, tour_y) =
        find_semantic_center(&mut session, Some(SemanticsRole::Button), "Mode Tour")
            .context("missing Mode Tour")?;
    dispatch_click(&mut session, tour_x, tour_y, 64.0);

    let mut total_redraws = 0u32;
    let mut total_layouts = 0u32;
    for idx in 1..=8 {
        let out = session.frame(FrameTime {
            interval_ms: 8.333,
            ..FrameTime::at(64.0 + f64::from(idx) * 8.333)
        });
        drain_errors(&mut session)?;
        if let Some(phases) = out.phases {
            total_redraws += phases.trace.canvas_redraws;
            total_layouts += phases.trace.layout_passes;
        }
    }
    assert!(total_redraws > 0, "expected canvas redraws during tour");
    assert!(
        total_layouts > 0,
        "expected layout passes during interactions"
    );
    Ok(())
}

#[cfg(feature = "headless-gpu")]
mod gpu_tests {
    use super::*;
    use std::collections::HashMap;
    use std::fs;
    use std::io::BufReader;

    use engine::session::FramePhases;
    use raster::{
        FontLibrary, HeadlessTarget, ImagePixels, ParleyShaper, PixelSize, RasterOptions,
        Rasterizer, Status,
    };

    const SANS_TTF: &[u8] = include_bytes!("../../embedder/android/assets/fonts/Sans.ttf");

    struct DecodedImages(HashMap<String, (u32, u32, Vec<u8>)>);

    impl DecodedImages {
        fn load(assets_dir: &Path) -> Result<Self> {
            let mut map = HashMap::new();
            for name in [
                "render-preview.png",
                "lut-wheel.png",
                "uv-grid.png",
                "portrait-card.png",
            ] {
                let path = assets_dir.join(name);
                let file = fs::File::open(&path)
                    .with_context(|| format!("open asset {}", path.display()))?;
                let mut decoder = png::Decoder::new(BufReader::new(file)).read_info()?;
                let info = decoder.info().clone();
                let mut buf = vec![0; decoder.output_buffer_size().context("png buffer size")?];
                let frame = decoder.next_frame(&mut buf)?;
                let mut rgba = buf[..frame.buffer_size()].to_vec();
                if info.color_type == png::ColorType::Rgb {
                    let mut expanded = Vec::with_capacity((rgba.len() / 3) * 4);
                    for &[r, g, b] in rgba.as_chunks::<3>().0 {
                        expanded.extend_from_slice(&[r, g, b, 255]);
                    }
                    rgba = expanded;
                }
                map.insert(name.to_owned(), (info.width, info.height, rgba));
            }
            Ok(Self(map))
        }

        fn get(&self, source: &str) -> Option<ImagePixels<'_>> {
            let name = source.strip_prefix("asset:").unwrap_or(source);
            let (width, height, rgba) = self.0.get(name)?;
            Some(ImagePixels {
                geometry: Default::default(),
                width: *width,
                height: *height,
                rgba,
            })
        }
    }

    fn open_headless_raster(fonts: FontLibrary) -> Result<Option<Rasterizer>> {
        match Rasterizer::headless(RasterOptions::default(), fonts) {
            Ok(raster) => Ok(Some(raster)),
            Err(Status::NoDevice(backend)) if std::env::var_os("IMPASTO_TEST_GPU").is_none() => {
                eprintln!("headless {backend:?} unavailable");
                Ok(None)
            }
            Err(error) => bail!("headless rasterizer init failed: {error}"),
        }
    }

    #[test]
    fn workflow_studio_renders_headless_gpu() -> Result<()> {
        let framework = repo_root()?;
        let images = DecodedImages::load(&framework.join("examples/workflow-studio/assets"))?;
        let fonts = FontLibrary::new();
        let mut shaper = ParleyShaper::new(fonts.clone());
        if !shaper.register("Sans", SANS_TTF) {
            bail!("failed to register Sans.ttf");
        }
        let Some(mut raster) = open_headless_raster(fonts)? else {
            return Ok(());
        };

        let code = bundle_studio("1x", "tour")?;
        let mut session = JsSession::open_with(
            &code,
            "workflow-studio/main.js",
            shaper,
            Box::new(|level, line| {
                if level >= 3 {
                    eprintln!("{line}");
                }
            }),
            ModuleConfig {
                script_execution: ScriptExecution::HeadlessTest,
                ..ModuleConfig::disconnected()
            },
        )?;
        let logical_w = 960.0;
        let logical_h = 600.0;
        let dpr = 1.0;
        session.metrics(&Metrics::new(logical_w, logical_h, dpr));
        session.set_counters(true);

        let pixels = PixelSize::new(960, 600);
        let mut target: Option<HeadlessTarget> = None;
        let mut last_phases = FramePhases::default();

        for frame_idx in 0..6u32 {
            let target_ms = f64::from(frame_idx) * 8.333;
            let output = session.frame(FrameTime {
                interval_ms: 8.333,
                ..FrameTime::at(target_ms)
            });
            drain_errors(&mut session)?;
            last_phases = output.phases.unwrap_or_default();

            if let Some(tree) = output.layers {
                let mut used_delta = false;
                if frame_idx > 0
                    && let Some(delta) = &output.scene_delta
                    && raster.submit_layer_delta(&tree, dpr, delta)?.is_some()
                {
                    used_delta = true;
                }
                if !used_delta {
                    raster.submit_scene(tree, dpr, output.scene_delta.as_ref(), |source| {
                        images.get(source)
                    })?;
                }
            }
            raster.set_render_time_ms(target_ms);
            raster.render_offscreen(&mut target, pixels, true)?;

            let failures = raster.take_effect_failures();
            if !failures.is_empty() {
                bail!("unexpected shader effect failures: {failures:?}");
            }
        }

        let slot = target.as_ref().context("missing headless render target")?;
        let rgba = raster.read_offscreen_rgba(slot)?;
        let last_stats = raster.submit_stats();

        assert!(
            rgba.as_chunks::<4>()
                .0
                .iter()
                .any(|px| px[0] > 20 || px[1] > 20 || px[2] > 20),
            "expected non-black rendered frame"
        );
        assert!(last_stats.render.draws > 10, "{:?}", last_stats.render);
        assert!(
            last_stats.render.backdrop_passes >= 1,
            "{:?}",
            last_stats.render
        );
        assert!(last_phases.trace.canvas_ops > 50, "{:?}", last_phases.trace);
        Ok(())
    }
}
