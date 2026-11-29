use std::sync::Arc;

use engine::scene::{LayerId, LayerKind, LayerTree, SceneDelta};
use serde_json::Value;

use super::harness::{
    self, BenchConfig, BenchTier, FrameAction, FrameStep, PresentModeKind,
    assets::{ImageLibrary, sans},
    scene_builder::patch,
};
use crate::{ParleyShaper, PixelSize};

mod effects;
mod graphics;
mod ui;

const BUDGETS: &str = include_str!("../../../../../tools/raster-bench-budgets.json");

#[derive(Clone, Copy)]
struct Run {
    smoke: bool,
    tier: BenchTier,
}

impl Run {
    fn new(smoke: bool) -> Self {
        Self {
            smoke,
            tier: if smoke {
                BenchTier::X1
            } else {
                BenchTier::from_env()
            },
        }
    }

    fn dynamic_start(self) -> u32 {
        if self.smoke { 3 } else { 4 }
    }

    fn count(self, x1: u16, smoke: u16) -> u16 {
        if self.smoke {
            smoke
        } else {
            x1 * self.tier.scale()
        }
    }

    fn config(
        self,
        name: &'static str,
        frames: u32,
        [width, height]: [u32; 2],
        dpr: f32,
        late: bool,
    ) -> BenchConfig<'static> {
        let size = if self.smoke {
            PixelSize::new(width.min(640), height.min(480))
        } else {
            PixelSize::new(width, height)
        };
        BenchConfig {
            name,
            size,
            dpr: if self.smoke { 1.0 } else { dpr },
            frames: if self.smoke { 5 } else { frames },
            warmup_frames: self.dynamic_start(),
            tier: self.tier,
            suite: "mega",
            present: if late {
                PresentModeKind::LateAcquireSurface
            } else {
                PresentModeKind::DirectEncode
            },
            golden_frames: if self.smoke { &[0, 4] } else { &[] },
            ..BenchConfig::micro(name, frames, size)
        }
    }

    fn execute<S: FnMut(u32) -> FrameStep>(
        self,
        config: &BenchConfig<'_>,
        make: impl FnOnce(&mut ParleyShaper) -> (ImageLibrary, S),
    ) {
        let (fonts, mut shaper) = sans();
        let Some(mut host) = harness::try_headless(fonts, self.smoke) else {
            return;
        };
        let (images, script) = make(&mut shaper);
        let report = harness::drive(&mut host, config, script, |key| images.get(key));
        if self.smoke {
            check_smoke(&report);
        } else {
            harness::emit(&report);
        }
    }
}

fn full(scene: &Arc<LayerTree>) -> FrameStep {
    FrameAction::full(Arc::clone(scene)).into()
}

fn delta(scene: &Arc<LayerTree>, update: SceneDelta) -> FrameStep {
    FrameAction::SubmitDelta {
        tree: Arc::clone(scene),
        delta: update,
        require_hit: true,
    }
    .into()
}

fn shift(scene: &mut Arc<LayerTree>, id: LayerId, x: f32, y: f32) -> FrameStep {
    let tree = Arc::make_mut(scene);
    tree.layers[id.0 as usize].kind = LayerKind::Offset { x, y };
    let update = patch(tree, vec![id], []);
    delta(scene, update)
}

fn check_smoke(report: &Value) {
    let contracts: Value = serde_json::from_str(BUDGETS).unwrap();
    assert_eq!(contracts["schema"], 1);
    let name = report["scene"].as_str().unwrap();
    let budget = &contracts["scenes"][name]["smoke"];
    let samples = report["samples"].as_array().unwrap();
    assert_eq!(samples.len(), 5);
    assert_ne!(samples[0]["pixel_sha256"], Value::Null);
    assert_ne!(samples[4]["pixel_sha256"], Value::Null);
    let warmup = usize::try_from(report["warmup_frames"].as_u64().unwrap()).unwrap();
    for sample in &samples[warmup..] {
        let counters = &sample["counters"];
        assert!(counters["draws"].as_u64().unwrap() > 0, "{name}: {sample}");
        for (key, cap) in budget["counters_max"].as_object().unwrap() {
            assert!(
                counters[key].as_u64().unwrap() <= cap.as_u64().unwrap(),
                "{name}: {key} exceeded {cap}: {sample}"
            );
        }
        for (key, floor) in budget["counters_min"].as_object().unwrap() {
            assert!(
                counters[key].as_u64().unwrap() >= floor.as_u64().unwrap(),
                "{name}: {key} below {floor}: {sample}"
            );
        }
        if budget["require_delta"] == true && sample["frame"] == 5 {
            assert_eq!(counters["delta_applied"], true, "{name}: {sample}");
        }
        if cfg!(feature = "bench-alloc") {
            let cap = budget["encode_thread_allocs_max"].as_u64().unwrap();
            let allocs = sample["allocs"]["encode"]["thread_allocs"]
                .as_u64()
                .unwrap();
            assert!(
                allocs <= cap,
                "{name}: allocations {allocs}, cap {cap}: {sample}"
            );
        }
        if std::env::var_os("IMPASTO_BENCH_SMOKE_JSON").is_some() {
            eprintln!("SMOKE {name} {sample}");
        }
    }
}

macro_rules! scenarios {
    ($($name:ident, $module:ident::$implementation:ident),+ $(,)?) => {
        $(
            #[test]
            #[ignore = "GPU mega benchmark"]
            fn $name() {
                $module::$implementation(Run::new(false));
            }
        )+
        mod smoke {
            $(
                #[test]
                fn $name() {
                    super::$module::$implementation(super::Run::new(true));
                }
            )+
        }
    };
}

scenarios!(
    mega_ide_devtools_frame,
    ui::ide,
    mega_superapp_feed_scroll,
    ui::feed,
    mega_vector_map_cad,
    graphics::cad,
    mega_effect_stack_torture,
    effects::stack,
    mega_atlas_and_memory_thrash,
    effects::atlas,
    mega_state_interleave_breaker,
    graphics::interleave,
    mega_overdraw_clip_depth,
    graphics::overdraw,
    mega_cold_frame_and_resize_storm,
    effects::resize,
);
