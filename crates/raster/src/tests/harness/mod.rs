use std::{
    collections::BTreeMap,
    sync::Arc,
    time::{Duration, Instant},
};

use engine::scene::SceneDelta;
use serde_json::{Value, json};

use super::{ImagePixels, LayerTree, PixelSize, p0::output};
use crate::compositor::OutputFormat;

mod alloc;
#[cfg(feature = "bench-alloc")]
pub(crate) use alloc::gpu_allocations;
pub(super) mod assets;
pub(super) mod golden;
pub(super) mod scene_builder;
pub(super) mod workloads;

#[derive(Clone, Copy, Default)]
pub(super) enum BenchTier {
    #[default]
    X1,
    X2,
    X4,
}

impl BenchTier {
    pub fn from_env() -> Self {
        match std::env::var("IMPASTO_BENCH_TIER").as_deref() {
            Ok("1x") | Err(std::env::VarError::NotPresent) => Self::X1,
            Ok("2x") => Self::X2,
            Ok("4x") => Self::X4,
            other => panic!("invalid benchmark tier: {other:?}"),
        }
    }

    pub fn scale(self) -> u16 {
        match self {
            Self::X1 => 1,
            Self::X2 => 2,
            Self::X4 => 4,
        }
    }

    fn label(self) -> String {
        format!("{}x", self.scale())
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) enum PresentModeKind {
    #[default]
    DirectEncode,
    LateAcquireSurface,
}

impl PresentModeKind {
    pub fn encode(
        self,
        raster: &mut Rasterizer,
        view: &wgpu::TextureView,
        format: OutputFormat,
        size: PixelSize,
    ) -> Result<(), crate::Status> {
        match self {
            Self::DirectEncode => raster.encode_and_submit(view, format, size),
            Self::LateAcquireSurface => {
                let prepared = raster.prepare_surface_frame(format, size)?;
                raster.submit_surface_frame(view, prepared)
            }
        }
    }
}

pub(super) struct BenchConfig<'a> {
    pub name: &'a str,
    pub suite: &'static str,
    pub tier: BenchTier,
    pub frames: u32,
    pub warmup_frames: u32,
    pub size: PixelSize,
    pub dpr: f32,
    pub format: wgpu::TextureFormat,
    pub color_space: wgpu::SurfaceColorSpace,
    pub present: PresentModeKind,
    pub prepare_budget: Option<Duration>,
    pub golden_frames: &'static [u32],
}

impl<'a> BenchConfig<'a> {
    pub fn micro(name: &'a str, frames: u32, size: PixelSize) -> Self {
        Self {
            name,
            suite: "micro",
            tier: BenchTier::X1,
            frames,
            warmup_frames: 1,
            size,
            dpr: 1.0,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            color_space: wgpu::SurfaceColorSpace::Srgb,
            present: PresentModeKind::DirectEncode,
            prepare_budget: None,
            golden_frames: &[],
        }
    }

    pub fn output_format(&self) -> OutputFormat {
        OutputFormat::surface(&wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format: self.format,
            width: self.size.width,
            height: self.size.height,
            present_mode: wgpu::PresentMode::Fifo,
            desired_maximum_frame_latency: 2,
            alpha_mode: wgpu::CompositeAlphaMode::PreMultiplied,
            view_formats: Vec::new(),
            color_space: self.color_space,
        })
    }
}

pub(super) enum FrameAction {
    SubmitFull {
        tree: Arc<LayerTree>,
        delta: Option<SceneDelta>,
    },
    SubmitDelta {
        tree: Arc<LayerTree>,
        delta: SceneDelta,
        require_hit: bool,
    },
    SampleTracks {
        epoch: u64,
        target_ms: f64,
    },
    TickRenderClock(f64),
    Resize {
        size: PixelSize,
        dpr: f32,
        tree: Arc<LayerTree>,
    },
}

impl FrameAction {
    pub fn full(tree: Arc<LayerTree>) -> Self {
        Self::SubmitFull { tree, delta: None }
    }

    fn name(&self) -> &'static str {
        match self {
            Self::SubmitFull { .. } => "SubmitFull",
            Self::SubmitDelta { .. } => "SubmitDelta",
            Self::SampleTracks { .. } => "SampleTracks",
            Self::TickRenderClock(_) => "TickRenderClock",
            Self::Resize { .. } => "Resize",
        }
    }
}

pub(super) struct FrameStep {
    pub action: FrameAction,
    pub forget_textures: Vec<String>,
    pub invalidate_pictures: bool,
}

impl From<FrameAction> for FrameStep {
    fn from(action: FrameAction) -> Self {
        Self {
            action,
            forget_textures: Vec::new(),
            invalidate_pictures: false,
        }
    }
}
use crate::{FontLibrary, RasterBackend, RasterOptions, Rasterizer, ValidationMode};

pub(super) struct Headless {
    pub raster: Rasterizer,
    init_us: f64,
}

pub(super) fn headless(fonts: FontLibrary) -> Headless {
    try_headless(fonts, false).expect("benchmark renderer")
}

pub(super) fn try_headless(fonts: FontLibrary, smoke: bool) -> Option<Headless> {
    let backend = match std::env::var("IMPASTO_BENCH_BACKEND").as_deref() {
        Ok("metal") => Some(RasterBackend::Metal),
        Ok("vulkan") => Some(RasterBackend::Vulkan),
        Ok("gles") => Some(RasterBackend::Gles),
        Ok("dx12") => Some(RasterBackend::Dx12),
        Ok("auto") | Err(std::env::VarError::NotPresent) => None,
        other => panic!("invalid benchmark backend: {other:?}"),
    };
    let started = Instant::now();
    let raster = Rasterizer::headless(
        RasterOptions {
            enable_gpu_timing: !smoke && std::env::var("IMPASTO_BENCH_GPU").as_deref() != Ok("0"),
            validation: ValidationMode::AsyncOnly,
            backend,
            ..RasterOptions::default()
        },
        fonts,
    );
    match raster {
        Ok(raster) => Some(Headless {
            raster,
            init_us: started.elapsed().as_secs_f64() * 1_000_000.0,
        }),
        Err(crate::Status::NoDevice(backend))
            if smoke && std::env::var_os("IMPASTO_TEST_GPU").is_none() =>
        {
            eprintln!("headless {backend:?} unavailable");
            None
        }
        Err(error) => panic!("headless renderer: {error}"),
    }
}

pub(super) fn run(
    host: &mut Headless,
    name: &str,
    frames: u32,
    size: PixelSize,
    scene: impl FnMut(u32) -> LayerTree,
) {
    run_with_images(host, name, frames, size, scene, default_image());
}

pub(super) fn default_image() -> ImagePixels<'static> {
    ImagePixels {
        width: 2,
        height: 2,
        rgba: &[
            230, 110, 50, 255, 90, 120, 180, 255, 88, 90, 124, 255, 70, 60, 200, 255,
        ],
    }
}

pub(super) fn run_with_images(
    host: &mut Headless,
    name: &str,
    frames: u32,
    size: PixelSize,
    scene: impl FnMut(u32) -> LayerTree,
    image: ImagePixels<'_>,
) {
    run_in_format(
        host,
        name,
        frames,
        size,
        scene,
        image,
        wgpu::TextureFormat::Rgba8UnormSrgb,
    );
}

pub(super) fn run_in_format(
    host: &mut Headless,
    name: &str,
    frames: u32,
    size: PixelSize,
    mut scene: impl FnMut(u32) -> LayerTree,
    image: ImagePixels<'_>,
    format: wgpu::TextureFormat,
) {
    let mut config = BenchConfig::micro(name, frames, size);
    config.format = format;
    let report = drive(
        host,
        &config,
        |frame| FrameAction::full(Arc::new(scene(frame))).into(),
        |_| {
            Some(ImagePixels {
                width: image.width,
                height: image.height,
                rgba: image.rgba,
            })
        },
    );
    emit(&report);
}

pub(super) fn emit(report: &Value) {
    println!("IMPASTO_BENCH_JSON {report}");
}

pub(super) fn drive<'a>(
    host: &mut Headless,
    config: &BenchConfig<'_>,
    mut script: impl FnMut(u32) -> FrameStep,
    mut resolve: impl FnMut(&str) -> Option<ImagePixels<'a>>,
) -> Value {
    let raster = &mut host.raster;
    let mut size = config.size;
    let mut dpr = config.dpr;
    let format = config.format;
    let output_format = config.output_format();
    raster.set_resource_viewport(Some(size));
    let (wake, ready) = std::sync::mpsc::channel();
    if config.prepare_budget.is_some() {
        raster.set_resource_wake(move || {
            let _ = wake.send(());
        });
    }
    let gpu = raster.device.as_ref().unwrap().gpu.clone();
    let mut target = output(&gpu, format, size);
    let mut view = target.create_view(&Default::default());
    let mut samples = Vec::new();
    let mut metrics: BTreeMap<String, Vec<f64>> = BTreeMap::new();
    let mut alloc_metrics: BTreeMap<String, Vec<u64>> = BTreeMap::new();
    let mut previous_output: Option<Vec<u8>> = None;
    for frame in 0..config.frames {
        let frame_id = u64::from(frame) + 1;
        let step = script(frame);
        let action = step.action.name();
        if let FrameAction::Resize {
            size: new_size,
            dpr: new_dpr,
            ..
        } = &step.action
        {
            if *new_size != size {
                size = *new_size;
                target = output(&gpu, format, size);
                view = target.create_view(&Default::default());
            }
            dpr = *new_dpr;
            raster.set_resource_viewport(Some(size));
        }
        if step.invalidate_pictures {
            raster.invalidate_pictures();
        }
        for source in &step.forget_textures {
            raster.forget_texture(source);
        }
        raster.begin_gpu_frame(raster.options.enable_gpu_timing.then_some(frame_id));
        let prepare = Instant::now();
        raster.set_resource_prepare_deadline(config.prepare_budget.map(|budget| prepare + budget));
        let (delta_applied, submit_allocs) = alloc::measure(|| {
            let mut hit = false;
            match &step.action {
                FrameAction::SubmitFull { tree, delta } => {
                    raster
                        .submit_scene(Arc::clone(tree), dpr, delta.as_ref(), &mut resolve)
                        .unwrap();
                }
                FrameAction::Resize { tree, .. } => {
                    raster
                        .submit_shared_layers(Arc::clone(tree), dpr, &mut resolve)
                        .unwrap();
                }
                FrameAction::SubmitDelta {
                    tree,
                    delta,
                    require_hit,
                } => {
                    hit = raster
                        .submit_layer_delta(tree, dpr, delta)
                        .unwrap()
                        .is_some();
                    assert!(hit || !require_hit, "frame {frame}: layer delta fell back");
                    if !hit {
                        raster
                            .submit_scene(Arc::clone(tree), dpr, Some(delta), &mut resolve)
                            .unwrap();
                    }
                }
                FrameAction::SampleTracks { epoch, target_ms } => {
                    raster.sample_compositor_tracks(*epoch, *target_ms).unwrap();
                }
                FrameAction::TickRenderClock(target_ms) => raster.set_render_time_ms(*target_ms),
            }
            raster.collect_resources();
            hit
        });
        let scene_install = prepare.elapsed();
        let before = Instant::now();
        let (encoded, encode_allocs) =
            alloc::measure(|| config.present.encode(raster, &view, output_format, size));
        let first_encode = before.elapsed();
        let pending = encoded == Err(crate::Status::ResourcesPending);
        let mut retries = 0;
        let mut retry_allocs = None;
        if pending && config.prepare_budget.is_some() {
            if let Some(previous) = &previous_output {
                let untouched = crate::surface::read_rgba(&gpu, &target, size).unwrap();
                assert_eq!(
                    &untouched, previous,
                    "pending glyphs must preserve the previous output"
                );
            }
            // A burst may take several batches. Keep the same installed scene
            // until all visible glyphs are ready and the frame can be submitted.
            raster.set_resource_prepare_deadline(None);
            let cutoff = Instant::now() + Duration::from_secs(20);
            loop {
                while !raster.collect_resources() {
                    ready
                        .recv_timeout(cutoff.saturating_duration_since(Instant::now()))
                        .expect("raster resource wake");
                }
                retries += 1;
                let (encoded, allocs) =
                    alloc::measure(|| config.present.encode(raster, &view, output_format, size));
                retry_allocs = alloc::sum(retry_allocs, allocs);
                match encoded {
                    Err(crate::Status::ResourcesPending) if Instant::now() < cutoff => {}
                    result => {
                        result.unwrap();
                        break;
                    }
                }
            }
        } else {
            encoded.unwrap();
        }
        let stats = raster.submit_stats();
        // Use a steady single in-flight submission. The wait and readback are
        // outside all CPU metrics, and each sample has the same queue depth.
        wait_for_gpu(&gpu);
        if frame == 0
            && config.warmup_frames != 0
            && let Some(device) = &mut raster.device
        {
            device.compositor.wait_for_pipeline_warmers();
        }
        let output_ready = prepare.elapsed();
        let mut readback = raster.drain_gpu_timings().pop();
        if raster.gpu_timings_pending() {
            // Metal queues the resolve after the rendered frame completes.
            wait_for_gpu(&gpu);
            readback = raster.drain_gpu_timings().pop();
        }
        assert!(!raster.gpu_timings_pending());
        let status = readback
            .as_ref()
            .map_or(raster.gpu_sample().status, |u| u.sample.status);
        let timing = readback.and_then(|u| {
            assert_eq!(u.sample.frame_id, frame_id);
            u.timing
        });
        let times = [
            ("picture_prepare_us", stats.picture_prepare),
            ("mask_raster_us", stats.atlas.mask_raster),
            ("glyph_prepare_us", stats.glyph_prepare),
            ("compose_us", stats.compose),
            ("encode_us", stats.encode),
            ("flush_us", stats.flush),
            ("queue_submit_us", stats.queue_submit),
            ("scene_install_us", scene_install),
            ("output_ready_us", output_ready),
        ]
        .map(|(name, time)| (name, time.as_secs_f64() * 1_000_000.0));
        let mut by_kind = BTreeMap::new();
        let gpu_passes =
            timing.as_ref().map(|gpu| {
                gpu.passes.iter().map(|pass| {
                let kind = format!("{:?}", pass.kind);
                *by_kind.entry(kind.clone()).or_insert(0.0) += pass.duration_us;
                json!({ "kind": kind, "draws": pass.draws, "duration_us": pass.duration_us })
            }).collect::<Vec<_>>()
            });
        // The first frame is the cold sample. Report its counters and timing
        // but exclude it from the steady-state distribution.
        if frame >= config.warmup_frames {
            for (name, value) in times {
                metrics.entry(name.into()).or_default().push(value);
            }
            if let Some(gpu) = &timing {
                for (name, value) in [
                    ("gpu_frame_span_us", gpu.frame_span_us),
                    ("gpu_passes_sum_us", gpu.passes_sum_us),
                ] {
                    metrics.entry(name.into()).or_default().push(value);
                }
                for (kind, value) in by_kind {
                    metrics
                        .entry(format!("gpu_{kind}_sum_us"))
                        .or_default()
                        .push(value);
                }
            }
        }
        let allocs = submit_allocs.zip(alloc::sum(encode_allocs, retry_allocs)).map(|(submit, encode)| {
            if frame >= config.warmup_frames {
                for (name, value) in [
                    ("encode_thread_allocs", encode.thread_allocs),
                    ("encode_thread_reallocs", encode.thread_reallocs),
                    ("encode_thread_bytes", encode.thread_bytes),
                    ("wgpu_encode_thread_allocs", encode.wgpu_thread_allocs),
                    ("outside_wgpu_encode_thread_allocs", encode.thread_allocs - encode.wgpu_thread_allocs),
                    ("submit_thread_allocs", submit.thread_allocs),
                    (
                        "total_process_allocs",
                        submit.process_allocs + encode.process_allocs,
                    ),
                    (
                        "total_process_bytes",
                        submit.process_bytes + encode.process_bytes,
                    ),
                ] {
                    alloc_metrics.entry(name.into()).or_default().push(value);
                }
            }
            json!({ "submit": submit.json(), "encode": encode.json(), "total": submit.add(encode).json() })
        });
        let r = stats.render;
        let mut counters = json!({
                "delta_applied": delta_applied && stats.delta_applied,
                "picture_rebuilt": stats.picture_rebuilt,
                "picture_reused": stats.picture_reused,
                "layers": stats.layer_count,
                "atlas_evictions": stats.atlas.evictions,
                "atlas_uploads": stats.atlas.uploads,
                "main_passes": r.main_passes, "canvas_msaa_passes": r.canvas_msaa_passes,
                "clip_mask_passes": r.clip_mask_passes, "backdrop_passes": r.backdrop_passes,
                "shader_effect_passes": r.shader_effect_passes,
                "resident_draws": r.resident_draws, "streamed_draws": r.streamed_draws,
                "picture_workers": stats.picture_workers,
                "prerasterized_glyphs": stats.atlas.prerasterized,
                "atlas_misses": stats.atlas.misses,
                "atlas_upload_calls": stats.atlas.upload_calls,
                "texture_entries": stats.textures,
                "atlas_region_reclaims": stats.atlas.region_reclaims,
                "occluded_siblings": r.occluded_siblings,
                "damage_pct": stats.damage.fraction(size) * 100.0,
                "draws": r.draws, "passes": r.passes, "offscreen_passes": r.offscreen_passes,
                "compute_passes": r.compute_passes, "direct_present": r.direct_present,
                "buffers_created": r.buffers_created, "bind_groups_created": r.bind_groups_created,
                "vertex_bytes": r.vertex_bytes, "uniform_bytes": r.uniform_bytes,
                "stop_bytes": r.stop_bytes, "extra_bytes": r.extra_bytes, "mesh_upload_bytes": r.mesh_upload_bytes,
                "atlas_upload_bytes": r.atlas_upload_bytes,
                "copy_pixels": r.copy_pixels,
                "blur_pixels": r.blur_pixels, "offscreen_alloc_bytes": r.offscreen_alloc_bytes,
                "offscreen_peak_bytes": r.offscreen_peak_bytes, "pooled_texture_bytes": r.pooled_texture_bytes,
                "synchronous_pipeline_compiles": r.synchronous_pipeline_compiles,
                "transient_bytes": r.transient_bytes,
        });
        counters["clip_masks"] = json!(r.clip_masks);
        let pixel_sha256 = config.golden_frames.contains(&frame).then(|| {
            let pixels = crate::surface::read_rgba(&gpu, &target, size).unwrap();
            let digest = golden::digest(&pixels);
            if config.prepare_budget.is_some() {
                previous_output = Some(pixels);
            }
            digest
        });
        samples.push(json!({
            "frame": frame_id,
            "action": action,
            "viewport": [size.width, size.height],
            "dpr": dpr,
            "resources_pending": pending,
            "prepare_retries": retries,
            "first_encode_us": first_encode.as_secs_f64() * 1_000_000.0,
            "pixel_sha256": pixel_sha256,
            "allocs": allocs,
            "cpu_us": times.into_iter().collect::<BTreeMap<_, _>>(),
            "gpu_status": status.name(),
            "gpu_passes": gpu_passes,
            "gpu_frame_span_us": timing.as_ref().map(|gpu| gpu.frame_span_us),
            "gpu_passes_sum_us": timing.as_ref().map(|gpu| gpu.passes_sum_us),
            "image_upload": {
                "source_bytes": stats.image_upload.source_bytes, "temporary_bytes": stats.image_upload.temporary_bytes,
                "resident_bytes": stats.image_upload.resident_bytes, "render_passes": stats.image_upload.render_passes,
            },
            "counters": counters,
        }));
    }
    let percentiles = metrics
        .into_iter()
        .map(|(name, mut samples)| {
            samples.sort_by(f64::total_cmp);
            let percentile = |p: usize| samples[(samples.len() * p).div_ceil(100) - 1];
            (
                name,
                json!({
                    "samples": samples.len(),
                    "p50": percentile(50),
                    "p95": percentile(95),
                    "p99": percentile(99),
                    "max": percentile(100),
                }),
            )
        })
        .collect::<BTreeMap<String, Value>>();
    let info = gpu.adapter.get_info();
    json!({
        "schema": 2,
        "scene": config.name,
        "suite": config.suite,
        "tier": config.tier.label(),
        "warmup_frames": config.warmup_frames,
        "viewport": [config.size.width, config.size.height],
        "output_format": format!("{format:?}"),
        "dpr": config.dpr,
        "color_space": format!("{:?}", config.color_space),
        "present_mode": format!("{:?}", config.present),
        "environment": {
            "git_sha": std::env::var("IMPASTO_BENCH_GIT_SHA").unwrap_or_else(|_| {
                let output = std::process::Command::new("git").args(["rev-parse", "HEAD"]).output();
                output.ok().filter(|out| out.status.success()).map_or_else(
                    || "unknown".into(),
                    |out| String::from_utf8_lossy(&out.stdout).trim().to_owned(),
                )
            }),
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "adapter": info.name,
            "driver": info.driver,
            "driver_info": info.driver_info,
            "backend": format!("{:?}", info.backend),
            "gpu_tier": format!("{:?}", gpu.caps.tier),
            "adapter_timestamp_query": gpu.caps.adapter_features.contains(wgpu::Features::TIMESTAMP_QUERY),
            "device_timestamp_query": gpu.caps.has_timestamp_query,
            "gpu_timing_requested": raster.options.enable_gpu_timing,
            "validation_mode": "AsyncOnly",
            "debug_assertions": cfg!(debug_assertions),
            "in_flight": 1,
            "bench_alloc_enabled": cfg!(feature = "bench-alloc"),
        },
        "steady_state_us": percentiles,
        "steady_state_allocs": cfg!(feature = "bench-alloc").then(|| alloc_metrics.into_iter().map(|(name, mut values)| {
            values.sort_unstable();
            let p = |p: usize| values[(values.len() * p).div_ceil(100) - 1];
            (name, json!({"samples": values.len(), "p50": p(50), "p95": p(95), "p99": p(99), "max": p(100)}))
        }).collect::<BTreeMap<_, _>>()),
        "raster_init_us": host.init_us,
        "samples": samples,
    })
}

pub(super) fn wait_for_gpu(gpu: &crate::Gpu) {
    gpu.device
        .poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: Some(Duration::from_secs(30)),
        })
        .unwrap();
}
