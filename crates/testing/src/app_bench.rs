//! Full-stack E2E benchmarks and integration checks driving `examples/workflow-studio`.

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
    use std::time::Instant;

    use engine::session::FramePhases;
    use raster::{
        FontLibrary, HeadlessTarget, ImagePixels, ParleyShaper, PixelSize, RasterOptions,
        Rasterizer, Status,
    };
    use serde_json::json;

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
                width: *width,
                height: *height,
                rgba,
            })
        }
    }

    fn open_headless_raster(fonts: FontLibrary) -> Result<Option<Rasterizer>> {
        let mut options = RasterOptions::default();
        if std::env::var("IMPASTO_BENCH_GPU").as_deref() != Ok("0") {
            options.enable_gpu_timing = true;
        }
        match Rasterizer::headless(options, fonts) {
            Ok(raster) => Ok(Some(raster)),
            Err(Status::NoDevice(backend)) if std::env::var_os("IMPASTO_TEST_GPU").is_none() => {
                eprintln!("headless {backend:?} unavailable");
                Ok(None)
            }
            Err(error) => bail!("headless rasterizer init failed: {error}"),
        }
    }

    fn studio_tier_from_env() -> Result<&'static str> {
        match std::env::var("IMPASTO_BENCH_TIER").as_deref() {
            Ok("1x") | Err(std::env::VarError::NotPresent) => Ok("1x"),
            Ok("2x") => Ok("2x"),
            Ok("4x") => Ok("4x"),
            Ok(other) => bail!("invalid IMPASTO_BENCH_TIER: {other}"),
            Err(error) => bail!("invalid IMPASTO_BENCH_TIER: {error}"),
        }
    }

    #[derive(Clone, Copy)]
    enum InputScript {
        None,
        BezierDrag,
        CameraWheel,
        TypographyEdit,
    }

    struct E2eConfig {
        name: &'static str,
        tier: &'static str,
        mode: &'static str,
        logical_w: f32,
        logical_h: f32,
        dpr: f32,
        frames: u32,
        warmup: u32,
        script: InputScript,
    }

    struct E2eResult {
        report: serde_json::Value,
        final_rgba: Option<Vec<u8>>,
        last_phases: FramePhases,
        last_stats: raster::SubmitStats,
    }

    fn percentile(sorted: &[f64], p: usize) -> f64 {
        if sorted.is_empty() {
            return 0.0;
        }
        let idx = ((sorted.len() * p).div_ceil(100)).saturating_sub(1);
        sorted[idx.min(sorted.len() - 1)]
    }

    fn summarize_series(series: &[f64]) -> serde_json::Value {
        let mut sorted = series.to_vec();
        sorted.sort_by(f64::total_cmp);
        json!({
            "samples": sorted.len(),
            "p50": percentile(&sorted, 50),
            "p95": percentile(&sorted, 95),
            "p99": percentile(&sorted, 99),
            "max": sorted.last().copied().unwrap_or(0.0),
        })
    }

    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "viewport pixels are bounded positive finite integers"
    )]
    fn run_e2e_scenario(cfg: &E2eConfig, readback_final: bool) -> Result<Option<E2eResult>> {
        let framework = repo_root()?;
        let images = DecodedImages::load(&framework.join("examples/workflow-studio/assets"))?;
        let fonts = FontLibrary::new();
        let mut shaper = ParleyShaper::new(fonts.clone());
        if !shaper.register("Sans", SANS_TTF) {
            bail!("failed to register Sans.ttf");
        }
        let Some(mut raster) = open_headless_raster(fonts)? else {
            return Ok(None);
        };

        let code = bundle_studio(cfg.tier, cfg.mode)?;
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
        session.metrics(&Metrics::new(cfg.logical_w, cfg.logical_h, cfg.dpr));
        session.set_counters(true);

        let phys_w = (cfg.logical_w * cfg.dpr).round() as u32;
        let phys_h = (cfg.logical_h * cfg.dpr).round() as u32;
        let pixels = PixelSize::new(phys_w, phys_h);
        let mut target: Option<HeadlessTarget> = None;

        let mut e2e_cpu_ms = Vec::new();
        let mut ui_total_ms = Vec::new();
        let mut script_ms = Vec::new();
        let mut layout_ms = Vec::new();
        let mut canvas_record_ms = Vec::new();
        let mut record_ms = Vec::new();
        let mut raster_prepare_ms = Vec::new();
        let mut raster_encode_ms = Vec::new();
        let mut gpu_span_ms = Vec::new();
        let mut gpu_passes_ms = Vec::new();

        let mut delta_attempts = 0u32;
        let mut delta_hits = 0u32;
        let mut text_shaped_total = 0u64;
        let mut text_reused_total = 0u64;
        let mut canvas_ops_sum = 0u64;
        let mut draws_sum = 0u64;
        let mut atlas_uploads_total = 0u64;
        let mut steady_samples = 0u64;
        let mut max_main_passes = 0u32;
        let mut max_offscreen_passes = 0u32;
        let mut max_canvas_msaa_passes = 0u32;
        let mut min_backdrop_passes = u32::MAX;

        let mut last_phases = FramePhases::default();
        let mut last_stats = raster::SubmitStats::default();

        let mut drag_center: Option<(f32, f32)> = None;
        let mut field_center: Option<(f32, f32)> = None;
        let mut toggle_center: Option<(f32, f32)> = None;

        for frame_idx in 0..cfg.frames {
            let target_ms = f64::from(frame_idx) * 8.333;
            if frame_idx == 1 {
                drag_center = find_semantic_center(&mut session, None, "Node card 2");
                field_center = find_semantic_center(
                    &mut session,
                    Some(SemanticsRole::TextField),
                    "Node title field",
                );
                toggle_center = find_semantic_center(
                    &mut session,
                    Some(SemanticsRole::Button),
                    "Toggle compact text",
                );
            }
            if frame_idx >= 2 {
                match cfg.script {
                    InputScript::None => {}
                    InputScript::BezierDrag => {
                        if let Some((cx, cy)) = drag_center {
                            let cycle = frame_idx % 24;
                            let angle = f32::from(u16::try_from(frame_idx).unwrap_or(0)) * 0.14;
                            let x = cx + angle.cos() * 28.0;
                            let y = cy + angle.sin() * 18.0;
                            if cycle == 0 {
                                dispatch_drag_step(
                                    &mut session,
                                    Phase::Down,
                                    x,
                                    y,
                                    target_ms - 1.0,
                                );
                            } else if cycle == 23 {
                                dispatch_drag_step(&mut session, Phase::Up, x, y, target_ms - 1.0);
                            } else {
                                dispatch_drag_step(
                                    &mut session,
                                    Phase::Move,
                                    x,
                                    y,
                                    target_ms - 1.0,
                                );
                            }
                        }
                    }
                    InputScript::CameraWheel => {
                        let phase = (f32::from(u16::try_from(frame_idx).unwrap_or(0)) * 0.2).sin();
                        session.pointer(PointerEvent::wheel(
                            cfg.logical_w * 0.4,
                            cfg.logical_h * 0.5,
                            target_ms - 1.0,
                            phase * 18.0,
                            phase * 24.0,
                        ));
                    }
                    InputScript::TypographyEdit => {
                        if frame_idx == 2 {
                            if let Some((fx, fy)) = field_center {
                                dispatch_click(&mut session, fx, fy, target_ms - 2.0);
                            }
                        } else if frame_idx % 8 == 0 {
                            let label = format!("Typeset Stream #{frame_idx:03}");
                            let len = u32::try_from(label.len()).unwrap_or(0);
                            session.input(InputEvent::Replace {
                                text: label,
                                start: len,
                                end: len,
                                compose_start: -1,
                                compose_end: -1,
                            });
                        } else if frame_idx % 10 == 5
                            && let Some((tx, ty)) = toggle_center
                        {
                            dispatch_click(&mut session, tx, ty, target_ms - 1.0);
                        }
                    }
                }
            }

            let ui_started = Instant::now();
            let output = session.frame(FrameTime {
                interval_ms: 8.333,
                ..FrameTime::at(target_ms)
            });
            let ui_elapsed_ms = ui_started.elapsed().as_secs_f64() * 1_000.0;
            drain_errors(&mut session)?;

            let phases = output.phases.unwrap_or_default();
            last_phases = phases;

            let raster_started = Instant::now();
            let mut delta_hit = false;
            if let Some(tree) = output.layers {
                let mut used_delta = false;
                if frame_idx > 0
                    && let Some(delta) = &output.scene_delta
                {
                    delta_attempts += 1;
                    if raster.submit_layer_delta(&tree, cfg.dpr, delta)?.is_some() {
                        used_delta = true;
                        delta_hit = true;
                        delta_hits += 1;
                    }
                }
                if !used_delta {
                    raster.submit_scene(tree, cfg.dpr, output.scene_delta.as_ref(), |source| {
                        images.get(source)
                    })?;
                }
            }
            raster.set_render_time_ms(target_ms);
            raster.begin_gpu_frame(Some(u64::from(frame_idx) + 1));
            raster.render_offscreen(&mut target, pixels, true)?;
            let raster_elapsed_ms = raster_started.elapsed().as_secs_f64() * 1_000.0;

            let failures = raster.take_effect_failures();
            if !failures.is_empty() {
                bail!("unexpected shader effect failures: {failures:?}");
            }

            for update in raster.drain_gpu_timings() {
                if update.sample.frame_id > u64::from(cfg.warmup)
                    && let Some(timing) = update.timing
                {
                    gpu_span_ms.push(timing.frame_span_us / 1_000.0);
                    gpu_passes_ms.push(timing.passes_sum_us / 1_000.0);
                }
            }

            let stats = raster.submit_stats();
            last_stats = stats;

            if frame_idx >= cfg.warmup {
                steady_samples += 1;
                e2e_cpu_ms.push(ui_elapsed_ms + raster_elapsed_ms);
                ui_total_ms.push(ui_elapsed_ms);
                script_ms.push(phases.script_ms);
                layout_ms.push(phases.layout_ms);
                canvas_record_ms.push(phases.trace.canvas_record_ms);
                record_ms.push(phases.record_ms);
                raster_prepare_ms
                    .push((stats.picture_prepare + stats.glyph_prepare).as_secs_f64() * 1_000.0);
                raster_encode_ms.push((stats.encode + stats.flush).as_secs_f64() * 1_000.0);

                text_shaped_total += u64::from(phases.trace.text_shaped);
                text_reused_total += u64::from(phases.trace.text_reused);
                canvas_ops_sum += u64::from(phases.trace.canvas_ops);
                draws_sum += u64::from(stats.render.draws);
                atlas_uploads_total += u64::from(stats.atlas.uploads);
                max_main_passes = max_main_passes.max(stats.render.main_passes);
                max_offscreen_passes = max_offscreen_passes.max(stats.render.offscreen_passes);
                max_canvas_msaa_passes =
                    max_canvas_msaa_passes.max(stats.render.canvas_msaa_passes);
                min_backdrop_passes = min_backdrop_passes.min(stats.render.backdrop_passes);
                let _ = delta_hit;
            }
        }

        let final_rgba = if readback_final {
            let slot = target.as_ref().context("missing headless render target")?;
            Some(raster.read_offscreen_rgba(slot)?)
        } else {
            None
        };

        let delta_hit_ratio = if delta_attempts == 0 {
            0.0
        } else {
            f64::from(delta_hits) / f64::from(delta_attempts)
        };

        let report = json!({
            "schema": 1,
            "scene": cfg.name,
            "tier": cfg.tier,
            "mode": cfg.mode,
            "viewport": [phys_w, phys_h],
            "dpr": cfg.dpr,
            "frames": cfg.frames,
            "warmup_frames": cfg.warmup,
            "steady_ms": {
                "e2e_cpu_ms": summarize_series(&e2e_cpu_ms),
                "ui_total_ms": summarize_series(&ui_total_ms),
                "script_ms": summarize_series(&script_ms),
                "layout_ms": summarize_series(&layout_ms),
                "canvas_record_ms": summarize_series(&canvas_record_ms),
                "record_ms": summarize_series(&record_ms),
                "raster_prepare_ms": summarize_series(&raster_prepare_ms),
                "raster_encode_ms": summarize_series(&raster_encode_ms),
                "gpu_frame_span_ms": summarize_series(&gpu_span_ms),
                "gpu_passes_sum_ms": summarize_series(&gpu_passes_ms),
            },
            "counters": {
                "draws_avg": draws_sum as f64 / steady_samples.max(1) as f64,
                "canvas_ops_avg": canvas_ops_sum as f64 / steady_samples.max(1) as f64,
                "max_main_passes": max_main_passes,
                "max_offscreen_passes": max_offscreen_passes,
                "max_canvas_msaa_passes": max_canvas_msaa_passes,
                "min_backdrop_passes": if min_backdrop_passes == u32::MAX { 0 } else { min_backdrop_passes },
                "delta_attempts": delta_attempts,
                "delta_hits": delta_hits,
                "delta_hit_ratio": delta_hit_ratio,
                "text_shaped_total": text_shaped_total,
                "text_reused_total": text_reused_total,
                "atlas_uploads_total": atlas_uploads_total,
            },
        });

        Ok(Some(E2eResult {
            report,
            final_rgba,
            last_phases,
            last_stats,
        }))
    }

    #[test]
    fn app_bench_smoke() -> Result<()> {
        let cfg = E2eConfig {
            name: "e2e_studio_smoke",
            tier: "1x",
            mode: "tour",
            logical_w: 960.0,
            logical_h: 600.0,
            dpr: 1.0,
            frames: 6,
            warmup: 3,
            script: InputScript::None,
        };
        let Some(result) = run_e2e_scenario(&cfg, true)? else {
            return Ok(());
        };
        let rgba = result.final_rgba.context("smoke readback missing")?;
        assert!(
            rgba.as_chunks::<4>()
                .0
                .iter()
                .any(|px| px[0] > 20 || px[1] > 20 || px[2] > 20),
            "expected non-black rendered frame"
        );
        assert!(
            result.last_stats.render.draws > 10,
            "{:?}",
            result.last_stats.render
        );
        assert!(
            result.last_stats.render.backdrop_passes >= 1,
            "{:?}",
            result.last_stats.render
        );
        assert!(
            result.last_phases.trace.canvas_ops > 50,
            "{:?}",
            result.last_phases.trace
        );
        Ok(())
    }

    fn run_ignored_e2e(name: &'static str, mode: &'static str, script: InputScript) -> Result<()> {
        let tier = studio_tier_from_env()?;
        let cfg = E2eConfig {
            name,
            tier,
            mode,
            logical_w: 1440.0,
            logical_h: 900.0,
            dpr: 2.0,
            frames: 90,
            warmup: 6,
            script,
        };
        let Some(result) = run_e2e_scenario(&cfg, false)? else {
            return Ok(());
        };
        let r = &result.report;
        println!("IMPASTO_APP_BENCH_JSON {}", serde_json::to_string(r)?);
        let s = &r["steady_ms"];
        let c = &r["counters"];
        eprintln!(
            "[{name} tier={tier}] e2e_cpu p50={:.2}ms p95={:.2}ms | ui p50={:.2}ms (layout={:.2}ms canvas_rec={:.2}ms) | raster_prep={:.2}ms enc={:.2}ms | gpu_span p50={:.2}ms | draws={:.0} msaa={} backdrop={} delta_hit={:.0}% shaped={}",
            s["e2e_cpu_ms"]["p50"].as_f64().unwrap_or(0.0),
            s["e2e_cpu_ms"]["p95"].as_f64().unwrap_or(0.0),
            s["ui_total_ms"]["p50"].as_f64().unwrap_or(0.0),
            s["layout_ms"]["p50"].as_f64().unwrap_or(0.0),
            s["canvas_record_ms"]["p50"].as_f64().unwrap_or(0.0),
            s["raster_prepare_ms"]["p50"].as_f64().unwrap_or(0.0),
            s["raster_encode_ms"]["p50"].as_f64().unwrap_or(0.0),
            s["gpu_frame_span_ms"]["p50"].as_f64().unwrap_or(0.0),
            c["draws_avg"].as_f64().unwrap_or(0.0),
            c["max_canvas_msaa_passes"].as_u64().unwrap_or(0),
            c["min_backdrop_passes"].as_u64().unwrap_or(0),
            c["delta_hit_ratio"].as_f64().unwrap_or(0.0) * 100.0,
            c["text_shaped_total"].as_u64().unwrap_or(0),
        );
        Ok(())
    }

    #[test]
    #[ignore = "E2E 2D app benchmark"]
    fn e2e_studio_bezier_node_drag() -> Result<()> {
        run_ignored_e2e(
            "e2e_studio_bezier_node_drag",
            "bezier",
            InputScript::BezierDrag,
        )
    }

    #[test]
    #[ignore = "E2E 2D app benchmark"]
    fn e2e_studio_camera_zoom_pan_text() -> Result<()> {
        run_ignored_e2e(
            "e2e_studio_camera_zoom_pan_text",
            "camera",
            InputScript::CameraWheel,
        )
    }

    #[test]
    #[ignore = "E2E 2D app benchmark"]
    fn e2e_studio_typography_stream_reflow() -> Result<()> {
        run_ignored_e2e(
            "e2e_studio_typography_stream_reflow",
            "typography",
            InputScript::TypographyEdit,
        )
    }

    #[test]
    #[ignore = "E2E 2D app benchmark"]
    fn e2e_studio_full_torture_tour() -> Result<()> {
        run_ignored_e2e("e2e_studio_full_torture_tour", "tour", InputScript::None)
    }
}
