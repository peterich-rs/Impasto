# Impasto `crates/raster` L0–L2 视觉回归与极限压测体系详细设计方案

> **适用范围与前置前提**
> - **适用范围**：[crates/raster](../crates/raster/src/lib.rs)、[crates/engine/src/scene](../crates/engine/src/scene/mod.rs)、[crates/raster/Cargo.toml](../crates/raster/Cargo.toml)、[tools/bench-compare.py](../tools/bench-compare.py)、[justfile](../justfile) 与 [.github/workflows/check.yml](../.github/workflows/check.yml)。
> - **覆盖层级**：本文聚焦五层验证金字塔中的 **L0（视觉矩阵与黄金图）**、**L1（单子系统微观极限压测）**、**L2（重型混合单帧 Mega-Frame 压测）** 与支撑它们的共享帧驱动/堆分配探针/门禁体系；全链路复杂 2D App 综合压测与交互原型见 [examples/workflow-studio](../examples/workflow-studio/src/main.tsx) 与 [crates/testing/src/app_bench.rs](../crates/testing/src/app_bench.rs)（`just bench-app-smoke` / `just bench-app` / `just studio-host`）。
> - **前置基线文档**：[AGENTS.md](../AGENTS.md) · [wgpu 渲染管线](wgpu-rendering-pipeline.md) · [下一阶段渲染、布局、无障碍与低延迟全链路优化方案](rendering-layout-and-latency-optimization-plan.md)。

---

## 实施与使用

- `just raster-golden` 运行 8 组不变量和 3 张共 61 瓦片的黄金图。Canvas 拼版按矩阵排成 5 列 × 4 行。每张 PNG 的尺寸、瓦片名称、色差阈值和 SHA-256 写入 [manifest.json](../crates/raster/src/tests/goldens/manifest.json)。Metal 与 lavapipe 的实测色差只需将 4 个模糊瓦片的 Flat 上限校准为 3–4 LSB，其余瓦片保持 2 LSB。最近邻采样瓦片使用八分之一像素偏移，避开像素中心与纹素边界重合。
- `just bench-micro` 运行 20 个入口。两个 Wave 压测共享一个入口并各自输出报告。两组卡片滚动及 5,000 图层变更各自输出全量和增量报告。
- `just bench-smoke` 在前三帧预热，后两帧执行动态剧本。CI 使用软件 Vulkan，关闭 GPU 计时并检查 [预算文件](../tools/raster-bench-budgets.json) 中的 `smoke` 条目。完整 L2 使用 `just bench-mega`，由 `IMPASTO_BENCH_TIER=1x|2x|4x` 选择负载。
- 用 `just bench-compare <baseline-checkout> <candidate-checkout> --suite all --tier 1x --rounds 3 --strict-suite --out .metrics/raster.json --markdown-out .metrics/raster.md` 比较两个检出目录。`--cpu-only` 关闭 GPU 时间戳。启用 GPU 时间戳时，ShaderEffect 分段会拆分主 Pass，预算文件用 `profiled_counters_max` 表达该场景的主 Pass 上限。`--require-warm-resources` 额外为每个场景严格要求零缓冲区、零绑定组和零同步管线创建。
- 分配探针保留 Raster 线程上完整编码与提交的计数，另外记录 wgpu 命令录制与提交调用里的分配。区间外计数也包含未标记的资源创建调用。稳定场景门禁零 GPU 资源创建，换图、缩放和窗口调整场景采用各自的预算。
- 正常基准同步完成字形准备。背压用例开启 2 ms 截止时间，比较待准备时的目标像素与上一帧，并记录后台资源唤醒后的重试次数。首帧和动态帧可选择输出像素摘要。

---

## 1. 设计目标与工程红线

### 1.1 核心目标

当前 [crates/raster/src/tests/p0/benchmark.rs](../crates/raster/src/tests/harness/mod.rs) 与 [wave.rs](../crates/raster/src/tests/micro/wave.rs) 已具备结构化 JSON 基准输出与硬件时间戳回读能力，但存在五个明显短板：
1. **单品类隔离多，系统性对抗少**：缺少在同一帧内同时交错海量 UI 矩形、解析描边、复杂贝塞尔/矢量复用、多级毛玻璃/模糊、`ShaderEffect` 与高密文字的极限压测。
2. **驱动能力受限**：`benchmark::run` 固定 `dpr = 1.0`、不支持 `submit_layer_delta` 增量路径、不支持 `sample_compositor_tracks`、`set_render_time_ms`、动态 Resize、`late_acquire`（`prepare_surface_frame` + `submit_surface_frame`）与多图资产库。
3. **缺少零噪声 CPU 堆分配观测**：微秒级耗时在 CI 与笔记本热节流环境下抖动较大，热路径新增一次 `Vec::new()` 或 `HashMap` 克隆难以靠时间均值稳定捕获。
4. **结构计数器颗粒度不够**：当前 [RenderStats](../crates/raster/src/compositor.rs#L108-L130) 只有总 `passes` 与 `offscreen_passes`，在无 `TIMESTAMP_QUERY` 的设备（如 CI 使用的 Mesa `lavapipe` 软 Vulkan）上无法直接断言 `canvas_msaa_passes == 0`、`backdrop_passes`、`resident_draws` 命中率或增量 `delta_applied`。
5. **视觉校验停留在抽样单点**：缺乏正交特性矩阵 Contact-Sheet 黄金图与边缘感知比对，难以在合批/裁剪/着色器优化后防止“速度更快但边缘抗锯齿或混合顺序静默画错”。

### 1.2 架构与仓库红线（强制遵守）

1. **绝不为压测破坏单主力路径**：严禁为了刷高某条用例分数引入第二套互斥渲染分支、Early-Z 拆批、空间重排器或新的环境变量开关（[AGENTS.md](../AGENTS.md)）。
2. **严格遵守环境变量门禁（[tools/check-javascript-boundaries.py](../tools/check-javascript-boundaries.py#L19-L41)）**：
   - `check-javascript-boundaries.py` 会扫描 `crates/raster/src/**/*.rs`（**仅排除 `tests.rs` 与路径片段包含 `tests` 的测试模块**）中所有未在 `RASTER_SWITCHES` 注册的 `IMPASTO_*` 环境变量。
   - 因此，L0–L2 引入的 `IMPASTO_GOLDEN_UPDATE`、`IMPASTO_GOLDEN_OUT`、`IMPASTO_BENCH_TIER`、`IMPASTO_BENCH_SUITE` 等测试开关**必须严格放在 `crates/raster/src/tests/` 目录树内部**，严禁进入任何生产模块。
3. **零生产依赖与零锁文件扩张**：
   - 经核对 [Cargo.lock](../Cargo.lock)，`png = "0.18.1"`（及 `flate2`、`fdeflate`）已存在于 workspace 依赖树中；在 [crates/raster/Cargo.toml](../crates/raster/Cargo.toml) 的 `[dev-dependencies]` 中添加 `png = "0.18"` 不会向 `Cargo.lock` 新增外部包，且 [tools/check-javascript-boundaries.py](../tools/check-javascript-boundaries.py#L51-L60) 仅检查 `--edges normal,build`，不影响生产依赖隔离。
   - 分配探针通过 `crates/raster/Cargo.toml` 的空特性 `bench-alloc = []` 控制，默认构建与 `just check` 零额外开销。
4. **遵守 `unsafe_code = "deny"` 与 Clippy Lint**：
   - workspace 级 [Cargo.toml](../Cargo.toml#L92-L105) 禁止 `unsafe_code`、`unwrap_used`、`expect_used`，[clippy.toml](../clippy.toml) 仅对测试放行 `unwrap` / `expect`。
   - 仅测试级全局分配器 `CountingAllocator` 必须同时被 `#[cfg(all(test, feature = "bench-alloc"))]` 门控，并在最小 `unsafe impl GlobalAlloc` 上附带 `#[expect(unsafe_code, reason = "...")]` 与完整 `// SAFETY:` 注释。
5. **跨平台 CI 兼容性**：
   - Linux CI（[.github/workflows/check.yml](../.github/workflows/check.yml#L59-L74)）在 Mesa `lavapipe` 软光栅上运行 `IMPASTO_TEST_GPU=1 cargo test --locked -p raster -- --test-threads=1`。
   - 所有 L0 黄金图测试必须**仅使用仓库内置字体** [Sans.ttf](../crates/embedder/android/assets/fonts/Sans.ttf) 与程序化纹理，避免 macOS CoreText 与 Linux Fontconfig 系统回退字体差异导致误报；重型 120 帧耗时基准保持 `#[ignore]`，CI 默认跑 L0 全量 + L2 5 帧结构冒烟（`*_smoke`）。

### 1.3 总体架构图

```mermaid
flowchart TB
    subgraph HARNESS["共享测试与基准基座 (crates/raster/src/tests/harness)"]
        D["统一帧驱动器\nFull / Delta / Track / Resize / LateAcquire"]
        A["程序化资产与 PRNG\nRGBA 纹理 / 复杂路径 / Builtin Sans.ttf"]
        M["CountingAllocator (bench-alloc)\nRaster 线程 + 全局进程分配计数"]
        G["边缘感知像素比对引擎\n3x3 局部梯度分区 + Diff 图导出"]
    end

    subgraph L0["L0: 视觉正确性与黄金矩阵"]
        T0A["Track A: 跨后端自洽不变量\nDirect vs Opacity / Serial vs Parallel\nCold vs Warm / Delta vs Full / 数学预言机"]
        T0B["Track B: Contact-Sheet 矩阵\nsheet_core_ui (25) / sheet_canvas_2d (20)\nsheet_effects_color (16)"]
    end

    subgraph L1["L1: 单子系统微观极限压测"]
        L1E["现有 10 项迁移升级\nscroll / text / blur / canvas_500 / wave"]
        L1N["新增 10 项缺口压测\nResident / ViewSlot / Backpressure / Stroke20k\nVectorAsset / RectBatch30k / ShaderChain / PoolChurn\nDelta5000 / Tracks64"]
    end

    subgraph L2["L2: 八大重型混合单帧 Mega-Frame"]
        L2F["Tier X1 / X2 / X4 × 3-Phase 生命周期\n1.IDE 工作台  2.3x超级App  3.矢量CAD  4.特效地狱\n5.Atlas颠簸  6.状态打断  7.过绘裁剪  8.冷启Resize风暴"]
    end

    STATS["RenderStats & SubmitStats 细化\npass 分类计数 / resident_draws / delta_applied"]
    GATE["门禁与对比工具\nIMPASTO_BENCH_JSON v2 -> bench-compare.py\n+ raster-bench-budgets.json"]

    STATS --> D
    A --> L0 & L1 & L2
    D --> L0 & L1 & L2
    M --> D
    G --> L0 & L2
    D --> GATE
```

---

## 2. 共享测试与基准基座设计（Shared Harness & Observability）

### 2.1 目录组织与兼容迁移

`crates/raster` 的内部驱动接口（如 `encode_and_submit`、`prepare_surface_frame`、`submit_surface_frame`、`device` 字段，见 [lib.rs](../crates/raster/src/lib.rs#L131-L617)）属于 crate 私有实现。将 L0–L2 基座完全置于 `crates/raster/src/tests/` 下，可以在**不污染任何公共 API** 的前提下直接驱动全管线。

规划目录结构如下（标注 `（规划新增）` 者为待建文件）：

```text
crates/raster/src/
├── tests.rs                                 # [现有] 顶层单元测试 + 子模块挂载
└── tests/
    ├── gpu_extensions.rs                    # [现有] ShaderEffect / GpuView / Track 扩展测试
    ├── p0.rs                                # [现有] 保留公共 helper，逐步将 bench_* 迁入 micro/
    ├── p0/
    │   ├── p1.rs                            # [现有] P1 实验矩阵（可迁至 micro/）
    │   └── p3.rs                            # [现有] P3 增量/并行/效果测试
    ├── harness/                             # （规划新增）共享驱动、分配探针、资产、黄金图比对
    │   ├── mod.rs                           # 统一帧驱动器、BenchConfig、Schema v2 输出
    │   ├── alloc.rs                         # CountingAllocator + AllocScope (feature = "bench-alloc")
    │   ├── assets.rs                        # 确定性 SplitMix64 PRNG、程序化纹理、矢量路径、字体语料
    │   ├── golden.rs                        # 边缘感知比对、Contact-Sheet 拼版、Diff 导出与 manifest
    │   └── scene_builder.rs                 # LayerTree / Picture / Canvas / SceneDelta 流畅构造器
    ├── golden/                              # （规划新增）L0 视觉验证（默认随 cargo test -p raster 运行）
    │   ├── mod.rs
    │   ├── invariants.rs                    # Track A：8 组跨后端无参考图自洽不变量
    │   ├── matrix_core_ui.rs                # Track B：sheet_core_ui (5×5 = 25 tiles)
    │   ├── matrix_canvas_2d.rs              # Track B：sheet_canvas_2d (4×5 = 20 tiles)
    │   └── matrix_effects_color.rs          # Track B：sheet_effects_color (4×4 = 16 tiles)
    ├── goldens/                             # （规划新增）L0 黄金图 PNG 与校验清单（提交 Git）
    │   ├── manifest.json
    │   ├── sheet_core_ui.png
    │   ├── sheet_canvas_2d.png
    │   └── sheet_effects_color.png
    ├── micro/                               # （规划新增）L1 单子系统微观压测（#[ignore]，共 20 项）
    │   ├── mod.rs
    │   ├── migrated.rs                      # 原 p0/p1/p3/wave 10 项基准迁移与 Schema v2 升级
    │   ├── rects_and_uniforms.rs            # Resident 晋升 + ViewUniform 64 槽抖动
    │   ├── text_and_atlas.rs                # 2ms 字形预算背压 + CJK 3x 滚动（JSON v2）
    │   ├── canvas_2d.rs                     # StrokeSegments 20k + Vector.asset 1k + RectBatch 30k
    │   └── compositor_and_delta.rs          # ShaderEffect 链 + AttachmentPool 颠簸 + Delta5k + Tracks64
    └── mega/                                # （规划新增）L2 八大重型混合单帧（#[ignore] 完整基准 + CI Smoke）
        ├── mod.rs                           # 参数化 Tier (X1/X2/X4)、3 阶段帧脚本与 smoke 校验器
        ├── ide_devtools.rs                  # 1. mega_ide_devtools_frame
        ├── superapp_feed.rs                 # 2. mega_superapp_feed_scroll
        ├── vector_map_cad.rs                # 3. mega_vector_map_cad
        ├── effect_stack_torture.rs          # 4. mega_effect_stack_torture
        ├── atlas_memory_thrash.rs           # 5. mega_atlas_and_memory_thrash
        ├── state_interleave_breaker.rs      # 6. mega_state_interleave_breaker
        ├── overdraw_clip_depth.rs           # 7. mega_overdraw_clip_depth
        └── cold_resize_storm.rs             # 8. mega_cold_frame_and_resize_storm

tools/
├── bench-compare.py                         # [现有扩展] 支持 Schema v1/v2、--suite/--tier/--budgets
└── raster-bench-budgets.json                # （规划新增）L1/L2 结构与稳态堆分配门禁契约
```

> **迁移兼容策略**：[tools/bench-compare.py](../tools/bench-compare.py#L22-L25) 当前硬编码了 `tests::p0::bench_` 和 `tests::p0::wave::bench_`。迁移期间可以在 `p0.rs` / `wave.rs` 保留原测试名或同步更新 `bench-compare.py` 的 `SUITES` 映射表，确保 `just bench` 与 `just bench-wave` 不中断。

---

### 2.2 `RenderStats` 与 `SubmitStats` 细化（无需 GPU Timestamp 即可门禁）

在 [compositor.rs](../crates/raster/src/compositor.rs#L108-L130) 与 [lib.rs](../crates/raster/src/lib.rs#L97-L117) 中补充以下**纯 CPU 递增整数计数器**（零额外内存分配、不影响编码性能），使 CI 在不支持 `TIMESTAMP_QUERY` 的硬件或软光栅上也能精准校验渲染路径：

| 结构体 | 新增字段 | 类型 | 精确打点位置（源码路径） | 门禁意义 |
|---|---|---|---|---|
| `RenderStats` | `main_passes` | `u32` | [passes.rs](../crates/raster/src/compositor/passes.rs#L250-L268) `encode_pass()` 当 `kind == GpuPassKind::Main` | 检验主 Pass 是否被毛玻璃/ShaderEffect/Blend 意外撕裂 |
| `RenderStats` | `canvas_msaa_passes` | `u32` | [canvas.rs](../crates/raster/src/compositor/canvas.rs#L361-L378) `resolve_canvas()` 当 `multisample.is_some()` 且 `!mask_target` | 检验直线/折线/虚线/圆角裁剪 Canvas 是否成功留在主 Pass（期望为 `0`） |
| `RenderStats` | `clip_mask_passes` | `u32` | [canvas.rs](../crates/raster/src/compositor/canvas.rs#L372-L374) 与 [effects.rs](../crates/raster/src/compositor/effects.rs#L499) 当 `GpuPassKind::ClipMask` | 校验第 5 层圆角/旋转圆角/复杂路径裁剪是否精确落入遮罩 Pass |
| `RenderStats` | `backdrop_passes` | `u32` | [effects.rs](../crates/raster/src/compositor/effects.rs#L362-L364) (`backdrop == true`) 与 [effects.rs](../crates/raster/src/compositor/effects.rs#L492-L498) (`GpuPassKind::BackdropBlur` 且含 `snapshot` 复制) | 独立统计背景模糊采样与合成代价，不与前景 `PushBlur` 混淆 |
| `RenderStats` | `shader_effect_passes` | `u32` | [runtime_effect.rs](../crates/raster/src/compositor/runtime_effect.rs#L107-L122) 每次 `ShaderEffect` 成功编码（含是否触发 `backdrop` 快照） | 统计 `ShaderEffect` 真实执行次数（不依赖 `capture.is_some()`） |
| `RenderStats` | `resident_draws` | `u32` | [instances.rs](../crates/raster/src/compositor/instances.rs#L53-L88) `record_resident_instances()` 与 [canvas.rs](../crates/raster/src/compositor/canvas.rs#L161-L176) 命中 `MeshBuffer::Resident` | 直接验证两帧晋升后静态 UI `RectRun` 与静态 `Mesh` 是否真正走驻留直通 |
| `RenderStats` | `streamed_draws` | `u32` | [passes.rs](../crates/raster/src/compositor/passes.rs#L123-L158) `record()` 路径 + `direct_mesh()` 未晋升路径 | 与 `resident_draws` 互补，用于核对 `resident_hit_ratio` |
| `SubmitStats` | `delta_applied` | `bool` | [submission.rs](../crates/raster/src/submission.rs#L236-L385) `submit_layer_delta()` 返回 `Ok(Some(...))` 时置 `true` | 硬校验局部增量提交未静默回退为全量 `submit_layers` |

---

### 2.3 统一帧驱动器（`tests/harness/mod.rs`）

现有 [benchmark.rs](../crates/raster/src/tests/harness/mod.rs#L42-L92) 仅支持每帧调用一次 `submit_layers(&tree, 1.0, ...)`。新驱动器必须能完整复现宿主真实调用的 **7 种帧动作** 与 **2 种提交/呈现模式**。

#### 核心数据契约设计

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BenchTier {
    /// 1x：对标移动端 120Hz（8.33ms）或桌面常规工作负载基线
    X1,
    /// 2x：重型桌面工作台 / 复杂多窗口压力
    X2,
    /// 4x：饱和度测试，强制压穿图集/AttachmentPool/Arena Slab 上限
    X4,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PresentModeKind {
    /// 离屏基准默认：直接 encode_and_submit 到测试纹理
    DirectEncode,
    /// 模拟真实窗口晚采集：prepare_surface_frame -> submit_surface_frame
    LateAcquireSurface,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BenchSuite {
    Micro,
    Mega,
}

pub struct BenchConfig {
    pub name: &'static str,
    pub suite: BenchSuite,
    pub tier: BenchTier,
    pub frames: u32,
    /// 预热帧数（包含冷首帧与两帧 Resident 晋升；稳态门禁从 frames[warmup..] 开始）
    pub warmup_frames: u32,
    pub viewport: PixelSize,
    pub dpr: f32,
    pub format: wgpu::TextureFormat,
    pub color_space: wgpu::SurfaceColorSpace,
    pub present_mode: PresentModeKind,
    /// 可选：仅在需要测试 2ms/5ms 预算背压时设置
    pub prepare_budget: Option<std::time::Duration>,
    /// 需要额外回读像素校验的关键帧号（如 [0, 3, 29]）
    pub golden_frames: &'static [u32],
}
```

#### 多形态帧动作剧本（`FrameScript`）

每一帧不再只是一个孤立的 `LayerTree`，而是驱动一个状态机的动作包：

```rust
pub enum FrameAction<'a> {
    /// 全量提交（首帧、拓扑变化或测试故意触发重建）
    SubmitFull {
        tree: Arc<LayerTree>,
        delta: Option<&'a engine::scene::SceneDelta>,
    },
    /// 增量路径：先尝试 submit_layer_delta；若返回 Ok(None) 则记录回退并回退 submit_scene
    SubmitDelta {
        tree: Arc<LayerTree>,
        delta: &'a engine::scene::SceneDelta,
        /// 若为 true，当 submit_layer_delta 返回 Ok(None) 时测试直接 panic
        require_delta_hit: bool,
    },
    /// 合成器轨道直驱（零 UI 帧重录）：直接调用 sample_compositor_tracks
    SampleTracks {
        epoch: u64,
        target_ms: f64,
    },
    /// 仅推进 Raster 时钟（测试 animated = true 的 ShaderEffect）
    TickRenderClock {
        target_ms: f64,
    },
    /// 模拟拖窗口 Resize 风暴
    Resize {
        viewport: PixelSize,
        dpr: f32,
    },
}

pub struct FrameStep<'a> {
    pub action: FrameAction<'a>,
    /// 帧前主动驱逐指定图片或全局 Picture 缓存，用于测冷启动/缓存失效恢复
    pub invalidate_pictures: bool,
    pub forget_textures: &'a [&'a str],
    /// 帧前更新资源准备截止时间（None 表示无限时等待完成）
    pub prepare_deadline: Option<std::time::Duration>,
}
```

**图像解析器（`ImageLibrary`）**：
取代原 `benchmark::run_with_images` 只能传单张 `ImagePixels` 的限制。`ImageLibrary` 内部以 `FxHashMap<String, OwnedImage>` 存储资产，按需实现 `FnMut(&str) -> Option<ImagePixels<'_>>`；并支持动态按帧前缀生成新图（如 `dyn-{frame}-{idx}` 专测解码/Mipmap 上传带宽），在驱动器内通过 `raster.set_resource_viewport(Some(physical_size))` 保证行为与宿主完全一致。

**Smoke 模式开关**：
所有 L2 Mega-Frame 共享同一套场景构建逻辑，提供两个入口函数：
- `#[test] #[ignore = "GPU Mega benchmark"] fn mega_<name>()`：完整跑 `frames`（通常 60–120 帧）并打印 `IMPASTO_BENCH_JSON`。
- `#[test] fn mega_<name>_smoke()`：由 CI 默认执行（跳过 `--release` 计时循环），仅跑 **5 帧**（Frame 0 冷首帧 + Frame 1..2 晋升 Resident + Frame 3..4 局部增量/动态帧），直接断言 `RenderStats`、`delta_applied`、`warm buffers_created == 0` 与（开启 `bench-alloc` 时的）`warm_encode_allocs <= cap`。

---

### 2.4 零生产侵入的每帧堆分配探针（`tests/harness/alloc.rs`）

#### 机制设计

在 [crates/raster/Cargo.toml](../crates/raster/Cargo.toml) 新增：
```toml
[features]
bench-alloc = []
```

在 `crates/raster/src/tests/harness/alloc.rs` 中仅当 `#[cfg(all(test, feature = "bench-alloc"))]` 时注册 `#[global_allocator]`，**不引入任何外部 crate**：

1. **双视角计数模型（为什么不能只用全局原子计数器）**：
   - `raster` 在 `prepare` 和 `glyph_prepare` 阶段会使用 `rayon` 线程池，同时 `libtest` 多线程或后台管线预热线程 `impasto-pipelines` 也可能产生干扰。
   - 因此，探针同时记录**当前驱动线程局部精确计数（`thread_local!` `Cell<u64>`，无原子锁争用）**与**全进程原子计数（`AtomicU64`，捕获 Rayon worker 分配）**。
2. **重入保护**：`thread_local!` 访问在某些极早/极晚线程生命周期可能重入，`CountingAllocator` 在内部直接读/写 `AtomicU64` + 仅当明确处于 `AllocScope` 激活标记时才累加线程局部 `Cell`（通过 `try_with` 防止 TLS 销毁阶段 panic）。

```rust
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AllocSnapshot {
    /// 当前调用线程（Raster 队列主逻辑）的分配次数 / 重分配次数 / 字节数
    pub thread_allocs: u64,
    pub thread_reallocs: u64,
    pub thread_bytes: u64,
    /// 全进程（含 Rayon prepare worker）总分配次数与字节数
    pub process_allocs: u64,
    pub process_bytes: u64,
}
```

#### 分阶段观测区间

单帧内围绕 3 个明确区间各自包一层 `AllocScope::enter()`：
- `submit_allocs`：覆盖 `submit_layers` / `submit_layer_delta` / `sample_compositor_tracks` 与 `collect_resources`（度量场景安装与增量 diff 分配）。
- `encode_allocs`：覆盖 `encode_and_submit`（或 `prepare_surface_frame` + `submit_surface_frame`）的 `encode` + `flush`（**最重要门禁区间**：稳态帧内热点如 `Compositor::encode`、`DrawList`、`FrameArena` 的堆分配理想值为 **0** 或严格有界常量）。
- `total_frame_allocs`：`submit_allocs + encode_allocs`（含 Rayon worker 的 `process_*`）。

> **Lint 合规样板**：`alloc.rs` 顶部使用 `#![cfg(all(test, feature = "bench-alloc"))]`，并在 `unsafe impl GlobalAlloc for CountingAllocator` 上标注：
> `#[expect(unsafe_code, reason = "test-only global allocator measuring per-frame heap allocations")]`
> 以及每处 `System.alloc`/`dealloc`/`realloc` 转发的 `// SAFETY:` 注释，确保 `cargo clippy --workspace --exclude embedder-macos --all-targets --all-features -- -D warnings` 零告警通过。未开启 `bench-alloc` 特性时，`AllocScope` 退化为空操作并返回 `None`，Schema v2 中 `"allocs": null`。

---

### 2.5 确定性程序化资产库（`tests/harness/assets.rs`）

为保证跨平台复现性及零外部大体积素材提交 Git，所有测试资产由代码在内存确定性生成：

| 资产类别 | 生成规格与 API | 核心用途 |
|---|---|---|
| **确定性 PRNG** | `SeededRng(u64)`（SplitMix64 算法），按 `(scene_seed, item_index)` 派生独立种子，禁止依赖全局状态或系统时间 | 保证乱序交错、随机抖动、随机路径与随机颜色在 macOS / Linux / CI 完全一致 |
| **程序化纹理集** | • `checker_hi_freq(w, h)`：高对比黑白/彩色棋盘格（测试双线性/Mipmap 滤波与 UV 边界）<br>• `radial_wheel(w, h)`：平滑 HSV 色轮 + 透明边缘渐变（测试 premultiplied alpha 与 sRGB/P3 转换）<br>• `npot_2049x1537()`：非二次幂大纹理（直接复用原 [p1.rs](../crates/raster/src/tests/p0/p1.rs#L94) 边界尺寸，测多级 Mipmap 生成与纹理池复用）<br>• `nine_slice_frame(w, h, border)`：带清晰 1px 内边框与彩色角标的 9-slice 图（测边角不拉伸）<br>• `avatars_64x64(count=32)`：32 张差异化渐变+几何头像（测多纹理 `Image` BindGroup 缓存与合批） | 覆盖全部图片采样、`Mipmap`、`NineSlice` 与多纹理 BindGroup 压力 |
| **内联 Hash 纹理** | 预置 16 组差异化 `blurhash:...` 与 `thumbhash:...` 字符串（覆盖无透明与带 Alpha 通道） | 校验 `inline_image` GPU 解码管线在多实例复用与首帧爆发下的 Pass/内存表现 |
| **矢量资产目录** | 16 个标准化 `CanvasPath`（`24×24` 规范坐标）：五角星（凹多边形）、`EvenOdd` 嵌套齿轮/圆环、多段三次贝塞尔曲线图标、蝴蝶结自交路径、带洞地图块 | 供 `CanvasOp::Vector { asset, transform, .. }` 与复杂贝塞尔 `CanvasOp::Fill` / `Clip` 复用 |
| **文本与字体语料** | • **L0 黄金图严格通道**：仅注册内置 [Sans.ttf](../crates/embedder/android/assets/fonts/Sans.ttf)，仅使用确定包含字形的 ASCII / Latin 扩展字符与符号，**绝对不触发系统字体回退**<br>• **L1/L2 压测通道**：提供 `cjk_corpus(n)`（`0x4E00..` 汉字）、`mixed_bidi_emoji(n)`（英中混排 + Emoji ZWJ 序列），注册 `Sans.ttf` 并允许系统回退（在不支持某 Emoji 的无头环境优雅降级，不中断基准，但注明不进入跨 OS 像素黄金对比） | 既锁死 L0 跨平台像素零误报，又保住 L1/L2 对复杂字形光栅化、彩色 Emoji 图集页与 Parley 混排的压测强度 |

---

### 2.6 `IMPASTO_BENCH_JSON` Schema v2 与 `tools/bench-compare.py` 扩展

#### JSON Schema v2 规范

保留每行前缀 `IMPASTO_BENCH_JSON `，将 `"schema": 2` 升级为：

```json
{
  "schema": 2,
  "suite": "mega",
  "tier": "1x",
  "scene": "mega_ide_devtools_frame",
  "viewport": [1600, 1000],
  "dpr": 2.0,
  "output_format": "Rgba8UnormSrgb",
  "color_space": "Srgb",
  "present_mode": "DirectEncode",
  "warmup_frames": 4,
  "environment": {
    "git_sha": "...",
    "os": "macos",
    "arch": "aarch64",
    "adapter": "Apple M3 Max",
    "backend": "Metal",
    "gpu_tier": "Full",
    "device_timestamp_query": true,
    "debug_assertions": false,
    "bench_alloc_enabled": true
  },
  "steady_state_us": {
    "picture_prepare_us": { "samples": 116, "p50": 0.0, "p95": 0.0, "p99": 0.0, "max": 0.0 },
    "glyph_prepare_us": { "..." : "..." },
    "compose_us": { "..." : "..." },
    "encode_us": { "..." : "..." },
    "flush_us": { "..." : "..." },
    "queue_submit_us": { "..." : "..." },
    "gpu_frame_span_us": { "..." : "..." }
  },
  "steady_state_allocs": {
    "encode_thread_allocs": { "samples": 116, "p50": 0, "p95": 0, "p99": 0, "max": 0 },
    "encode_thread_bytes": { "samples": 116, "p50": 0, "p95": 0, "p99": 0, "max": 0 },
    "submit_thread_allocs": { "..." : "..." },
    "total_process_allocs": { "..." : "..." }
  },
  "samples": [
    {
      "frame": 1,
      "action": "SubmitFull",
      "cpu_us": { "encode_us": 0.0, "..." : "..." },
      "allocs": {
        "submit": { "thread_allocs": 12, "thread_reallocs": 0, "thread_bytes": 1024, "process_allocs": 14, "process_bytes": 2048 },
        "encode": { "thread_allocs": 0, "thread_reallocs": 0, "thread_bytes": 0, "process_allocs": 0, "process_bytes": 0 }
      },
      "counters": {
        "delta_applied": false,
        "picture_rebuilt": 12,
        "picture_reused": 0,
        "draws": 42,
        "resident_draws": 0,
        "streamed_draws": 42,
        "passes": 3,
        "main_passes": 1,
        "offscreen_passes": 2,
        "canvas_msaa_passes": 0,
        "clip_mask_passes": 0,
        "backdrop_passes": 1,
        "compute_passes": 2,
        "shader_effect_passes": 0,
        "buffers_created": 10,
        "bind_groups_created": 8,
        "synchronous_pipeline_compiles": 0,
        "offscreen_peak_bytes": 1048576,
        "pooled_texture_bytes": 2097152,
        "vertex_bytes": 131072,
        "uniform_bytes": 16384
      },
      "gpu_passes": [
        { "kind": "Main", "draws": 40, "duration_us": 312.4 }
      ]
    }
  ]
}
```

#### `tools/bench-compare.py` 扩展设计

在 [tools/bench-compare.py](../tools/bench-compare.py) 中做向后兼容扩展：
1. **支持 Schema v1 与 v2**：读取时按 `report["schema"] in (1, 2)` 校验，若为 v2 则同步聚合 `steady_state_allocs` 的 P50 / P95 / max 对比 Delta。
2. **动态场景发现与分组参数**：新增 `--suite {micro,mega,all,custom}` 与 `--tier {1x,2x,4x}`，通过传递 `IMPASTO_BENCH_TIER` 环境变量控制参数化规模，不再因新增用例而反复硬编码 `SCENES` 失败（仅当传入 `--strict-suite` 时校验完整场景集合）。
3. **加载集中预算表 `--budgets tools/raster-bench-budgets.json`**：读取每个场景的结构上限、稳态零资源规则及 `encode_thread_allocs` 上限，与命令行 `--limit-counter` 合并检查；注意按 `report["warmup_frames"]` 自动跳过前 N 帧。
4. **输出 Markdown 对比摘要 `--markdown-out <path>`**：打印 `Scene | encode_us P50/P95 | gpu_frame_span_us P50 | encode_allocs | draws / passes / msaa` 表格，方便直接贴入 PR 描述或归档到 `.metrics/`。

---

## 3. L0 详细设计：视觉正确性与跨后端黄金回归体系

### 3.1 跨后端差异根源与防抖原则

`crates/raster` 同时运行在 Apple Metal（本机开发与 macOS/iOS）、Vulkan（Android / Linux）、GLES 与 Mesa `lavapipe` 软 Vulkan（Linux CI）上。像素级完全相等（`diff == 0`）仅适用于同设备内部对比，跨设备/跨驱动存在合法的微弱差异源：
- `SHADER_F16` 开关导致的半精度插值差异（见 [pipelines/mod.rs](../crates/raster/src/pipelines/mod.rs#L188)）；
- `4× MSAA` 采样网格（Sample Positions）在不同 GPU 厂商上的微小差异；
- sRGB 线性混合与写回舍入 ±1–2 LSB 误差；
- GPU 纹理双线性采样坐标边界插值差异。

因此，L0 拆分为 **Track A（零黄金图依赖的自洽不变量）** 与 **Track B（正交特性 Contact-Sheet 黄金图 + 边缘感知容差比对）** 双轨制。

---

### 3.2 Track A：无黄金图依赖的跨后端自洽不变量（`tests/golden/invariants.rs`）

Track A 不依赖任何磁盘 PNG 文件，在任意 GPU（Metal / Vulkan / lavapipe）上**自身对比自身输出或数学解析参考值**，永远不会产生“黄金图过期维护负担”。设计 8 组核心不变量（全部作为常规 `#[test]` 随 `cargo test -p raster` 运行）：

| 编号 | 用例名称 | 对照双方 / 参考预言机 | 像素与结构断言 | 专门捕获的渲染 Bug |
|---|---|---|---|---|
| **A1** | `inv_direct_vs_opacity_255` | 复杂混合场景（圆角矩形 + 渐变 + 文字 + 图片 + Stroke）直接主 Pass 绘制 vs 包裹在 `PushOpacity { alpha: 255 }` 离屏组内绘制 | 整帧 `max_channel_diff <= 2`，且直接绘制 `offscreen_passes == 0` | 离屏纹理格式、Premultiplied Alpha 混合、`OutputFormat` 与主 Pass 色彩不一致 |
| **A2** | `inv_serial_vs_parallel_prepare` | 同一复杂含图/路径/字形场景，关闭 `parallel_prepare = false` vs 开启 `parallel_prepare = true` | **整帧逐字节完全相等（`actual == expected`）** | Rayon 并行编译 `CompiledPicture` 或并行 Swash 光栅化时的状态竞争与安装乱序 |
| **A3** | `inv_cold_vs_warm_resident` | 同场景第 1 帧（全冷态 Streamed）vs 第 3 帧（晋升 `Resident` 缓冲且 `reuse_pictures` 命中） | **逐字节相等**，且第 3 帧 `buffers_created == 0`、`bind_groups_created == 0`、`resident_draws > 0` | 两帧晋升 `RectRun`/`Mesh` 时顶点步长、材质索引或绘制顺序错乱 |
| **A4** | `inv_direct_encode_vs_late_acquire` | 含 `BackdropBlur`、`ClipMask`、`Opaque + Translucent` 的混合场景：`encode_and_submit` vs `prepare_surface_frame` + `submit_surface_frame` | **逐字节相等**，且 `passes` 与 `direct_present` 一致 | 晚采集 `DeferredRootPass` 遗漏刷新、LoadOp/Clear 丢失或 `AttachmentPool` 生命周期提前回收 |
| **A5** | `inv_full_submit_vs_layer_delta` | 200 图层混合树：修改局部 Picture 与偏移后，全量 `submit_layers` vs 增量 `submit_layer_delta` | **逐字节相等**，且增量路径 `stats.delta_applied == true`、`picture_rebuilt <= 1` | `submit_layer_delta` 漏更新 `Picture`、`DamageRect` 计算错误或局部状态残留 |
| **A6** | `inv_ui_tick_vs_compositor_track` | `CompositorTrack` 全属性联动（Scroll 驱动 Translate/Scale/Rotate/Opacity/Blur/BackdropBlur/BgColor）多时间点采样 | `sample_compositor_tracks` 输出与 UI `Tree` 每帧求值全量重提 **逐字节相等**（扩展现有 [p0.rs#L1618](../crates/raster/src/tests/p0.rs#L1618) 覆盖多层级联与非零圆角裁剪） | Raster 端合成轨道采样与 UI 端动画求值漂移 |
| **A7** | `inv_analytic_math_oracles` | ① `ShapedRect` vs `PushCornerClip + full rect`<br>② `BoxShadow` 圆角阴影 vs CPU 2D 高斯卷积积分<br>③ `Bgra8Unorm` 线性→sRGB 编码 vs `Rgba8UnormSrgb`<br>④ `ColorSpace::DisplayP3` 停止点色域转换矩阵计算 | 像素偏差在解析精度阈值内（阴影 `< 0.02`，sRGB/P3 `<= 2 LSB`） | 着色器内超椭圆 SDF、高斯误差函数近似或色域转换矩阵回归 |
| **A8** | `inv_zero_work_culling` | 在视口外 500px、零宽/零高 `Clip` 内、以及被不透明兄弟完全遮挡的底层放置昂贵 Text + Blur + ShaderEffect，对比“移除不可见子树”的基准帧 | **逐字节相等**，且 `atlas.uploads == 0`、`offscreen_passes == 0`、`occluded_siblings >= 1` | 剔除逻辑误删边界像素，或裁剪优化失效导致不可见元素白耗 GPU/Atlas 资源 |

---

### 3.3 Track B：正交特性 Contact-Sheet 黄金图矩阵（`tests/golden/matrix_*.rs`）

借鉴 Skia `DM`（GMs）与 Impeller `golden_tests`，为了避免管理上百张零碎小 PNG 污染仓库体积，采用 **3 张紧凑拼版 Contact-Sheet（每张固定网格瓦片，单瓦片 `160×120` 物理像素，总计 61 个正交特性瓦片，3 张无损 PNG 合计约 150–300 KB）**：

1. **Sheet 1：`sheet_core_ui.png`（5×5 = 25 瓦片，画布 `800×600`，DPR=1.0）**

| Row \ Col | Col 0 | Col 1 | Col 2 | Col 3 | Col 4 |
|---|---|---|---|---|---|
| **Row 0: 几何与圆角** | 直角/圆角矩形 + 1px/4px 描边 | 非对称超椭圆 `CornerShape` (`curve=1,2,4`) | 退化矩形（极小 `0.5px`、大半径钳位 `r > min(w,h)/2`） | 亚像素坐标平移（`0.25/0.5/0.75px`）边缘 AA | 大量小圆角透明重叠交汇 |
| **Row 1: 渐变与阴影** | `LinearGradient` 旋转角 + 8-stop 抖动 | `RadialGradient` 偏心椭圆扩散 | `SweepGradient` 起止角度与硬切边界 | 多重 `BoxShadow`（正负 `spread` + 偏移 + 模糊） | Material `Shadow` (`elevation`) 与透明矩形叠加 |
| **Row 2: 裁剪嵌套** | 1–4 层轴对齐圆角裁剪（停留在主 Pass） | 第 5 层圆角裁剪溢出转 `ClipMask` | 旋转 45° 圆角裁剪（共享 `Mask` 与多 Scope） | `PushCornerClip` 超椭圆嵌套混合直角裁剪 | `0×0` 零面积裁剪后兄弟恢复绘制 |
| **Row 3: 文本与装饰** | `Sans.ttf` 多字号（10/14/24/42px）清晰度 | 文本亚像素偏移（`0.0/0.25/0.5/0.75px` 桶对齐） | 文本渐变 `SpanPaint` + 下划线 + 删除线 | 旋转 + 非均匀缩放文本（物理字号重采样） | 长文截断 + 多级裁剪框内文字边缘 |
| **Row 4: 图片与采样** | `ContentMode::Fill / Fit / Stretch` 横竖比对比 | `NineSlice` 拉伸保留四角与 1px 边框 | 高频棋盘格纹理缩小的多级 Mipmap（无摩尔纹） | 亚像素平滑 vs 最近邻采样（`smoothing` 对比） | `blurhash:` 与 `thumbhash:`（含 Alpha）内联解码 |

2. **Sheet 2：`sheet_canvas_2d.png`（5×4 = 20 瓦片，画布 `800×480`，DPR=1.0）**

| Row \ Col | Col 0 | Col 1 | Col 2 | Col 3 | Col 4 |
|---|---|---|---|---|---|
| **Row 0: 路径填充与规则** | 凸路径直通 `fringe` 抗锯齿边缘 | 凹星形 `NonZero` vs `EvenOdd` 对比 | 自交蝴蝶结与双绕向重叠轮廓 | 三次/二次贝塞尔闭合环形镂空 | 极细尖角斜接三角化边缘 |
| **Row 1: 解析描边** | `LineCap`：`Butt` / `Round` / `Square` 对比 | `LineJoin`：`Miter` / `Round` / `Bevel` + 极限尖角 `miter_limit` 退化 | 虚线 `DashPattern` 跨折线拐角连续弧长（`arc_offset`） | 半透明折线（`alpha=128`）拐角斜接不发亮 | 圆角容器 `PushClip` 内的 `StrokeSegments`（验证解析裁剪生效） |
| **Row 2: 画刷、批量与矢量复用** | `CanvasBrush::Linear / Radial / Conic` 填充路径 | `CanvasOp::RectBatch` 渐变柱状图（圆角/直角） | `CanvasOp::Vector` 同一 `asset` 经 6 种平移/旋转/非均匀缩放复用 | `CanvasOp::Text` 平移矩阵与 `compress != 1.0` 压缩文本 | `CanvasOp::Image` 局部 `src` 裁剪区域 + CTM 旋转 |
| **Row 3: 混合、裁剪与隔离** | `CanvasOp::Clip` 嵌套多层矢量路径求交 | `CanvasIsolation::Isolated` + `Clear` 挖洞透出父底色 | `CanvasComposite::DestinationOver / DestinationOut` | `CanvasComposite::Multiply / Screen / Lighter / Xor` | `Shared` 与 `Isolated` Canvas 在父 `PushOpacity` 下的合成 |

3. **Sheet 3：`sheet_effects_color.png`（4×4 = 16 瓦片，画布 `640×480`，DPR=2.0 高分屏验证）**

| Row \ Col | Col 0 | Col 1 | Col 2 | Col 3 |
|---|---|---|---|---|
| **Row 0: 模糊与材质** | `PushBlur` 小/中/大 `sigma`（触发 Gaussian vs ComputeBlur 分支） | `PushBackdropBlur` 跨红蓝高对比背景边界 | `PushBackdropMaterial`（`saturation` + `brightness` + `tint`） | `PushBackdropMaterial` 圆角 + `taper` 顶部模糊/底部锐利渐隐 |
| **Row 1: 色彩与混合组** | `PushColorFilter` 灰度/反相/通道置换矩阵（含透明孔洞保持） | `PushBlend::Multiply` 与 `Screen` 嵌套父背景 | 多层半透明 `PushOpacity` 嵌套在 `PushBlur` 内部 | 模糊外扩（`3*sigma`）突破子节点原始布局框 |
| **Row 2: Runtime ShaderEffect** | `ShaderEffect` 读取外部纹理 + `effect_uniform` | `ShaderEffect` 采样 `BACKDROP_TEXTURE` 做局部滤镜 | `ShaderEffect` 在圆角裁剪与 `PushTransform` 下的坐标对齐 | 非法 WGSL 降级留存背景画面（且不污染邻近瓦片） |
| **Row 3: 色彩空间与坐标变换** | `DisplayP3` 停止点 vs `sRGB` 同数值红绿饱和度对比 | `Bgra8Unorm` 非 sRGB 目标回退编码验证（内存比对后转回 sRGB 拼版显示） | 各向异性极端缩放（`10×0.1`）组内模糊与描边边界 | DPR=2.0 渲染与 1.0 瓦片布局尺寸一致性检查 |

> **渲染隔离约定**：Contact-Sheet 的每个瓦片在绘制前先做精确的瓦片背景填充与 `PushClip { x, y, w, h, corner_radius: 0.0 }` 硬裁剪，保证任意单个瓦片的异常（如越界阴影或未闭合 Pop）绝对不会污染相邻瓦片，且出错时能精确定位到 `(sheet, row, col, tile_name)`。

---

### 3.4 边缘感知像素比对引擎（`tests/harness/golden.rs`）

为同时做到“抗平台驱动毛刺”与“零漏报实体回归”，禁止使用粗糙的全局均方差阈值，改用 **3×3 局部梯度的双区分类比对**：

1. **像素分类（基于 Golden 参考图的 3×3 邻域）**：
   - 对参考图像素 $(x, y)$，计算其 3×3 邻域（含自身）内各 RGBA 通道的最大值与最小值之差 `local_range = max_neighbor - min_neighbor`：
     - **`Flat` 区（`local_range <= 8`）**：纯色背景、大块渐变内部、文本内部实体；此区域不存在光栅化采样位置歧义。
     - **`Edge` 区（`local_range > 8`）**：几何边界、文字轮廓、抗锯齿 fringe、1px 细线、棋盘格高频边缘；允许因半精度或光栅采样规则产生微小亚像素偏移。
2. **默认双区门禁阈值（可在 `manifest.json` 按 Sheet 微调）**：
   - `Flat` 区：**`flat_max_diff <= 2`**（即任意平坦区像素任何通道不得出现 `> 2` 偏差，100% 捕获渲染缺失、颜色错乱、渐变反转、混合公式错误）；
   - `Edge` 区：单像素容忍偏差 `edge_tol = 6`，超过 `edge_tol` 的异常边像素占比 **`edge_outlier_ratio <= 0.001`**（全图 0.1% 以内），且整图任意像素绝对最大差 **`hard_max_diff <= 16`**（防止局部小方块画错被平均掉）；
   - 整图结构指标：**`psnr_db >= 42.0`**。
3. **失败诊断与更新工作流**：
   - 当比对失败时，自动定位具体超标的瓦片坐标与名称（如 `sheet_canvas_2d [row=1, col=3] translucent_miter_join`），并将以下 4 个诊断产物写入 `target/raster-golden-failures/<sheet>/`（或 `IMPASTO_GOLDEN_OUT` 指定目录）：
     1. `expected.png`（参考黄金图）
     2. `actual.png`（当前实际渲染输出）
     3. `diff_10x.png`（红色高亮 `Flat` 区超标像素、黄色高亮 `Edge` 区超标像素，差值放大 10 倍）
     4. `report.json`（逐瓦片统计 `max_diff`、`flat_violations`、`edge_outliers`、`psnr_db`）
   - 仅当人为确认视觉预期变更时，运行 `IMPASTO_GOLDEN_UPDATE=1 cargo test -p raster golden::` 重新写出 `crates/raster/src/tests/goldens/*.png` 与 `manifest.json`（包含每张图的 `width`, `height`, `sha256`, `tile_grid`, `thresholds`）并随 PR 审阅提交。

---

## 4. L1 详细设计：单子系统微观极限压测（Micro-Stress Suite）

### 4.1 现有 10 项基准迁移与升级（`tests/micro/migrated.rs`）

将分散在 [p0.rs](../crates/raster/src/tests/p0.rs)、[wave.rs](../crates/raster/src/tests/micro/wave.rs)、[p1.rs](../crates/raster/src/tests/p0/p1.rs)、[p3.rs](../crates/raster/src/tests/p0/p3.rs) 中的既有基准统一接入新 `BenchConfig` 与 Schema v2：

| 原位置与名称 | L1 标准化名称 | 迁移升级动作 |
|---|---|---|
| `p0::bench_scroll_1000_cards` | `micro_scroll_1000_cards` | 接入统一驱动与 `AllocScope`，显式记录 `resident_draws` 与 `submit_layer_delta` 对比 |
| `p0::bench_scroll_10000_cards` | `micro_scroll_10000_cards` | 同上，追加视口外剔除后 `draws` 上限约束 |
| `p0::bench_dense_text_wall` | `micro_dense_text_wall` | 保留原多帧字号跳变压力，补充 `atlas_misses` 与 `atlas_upload_calls` |
| `p0::bench_cjk_atlas_scroll_3x` | `micro_cjk_atlas_scroll_3x` | **重点升级**：原代码仅 `println!` 且未输出 JSON；迁移为 3× DPR 完整 JSON v2 报告，监控 `atlas_region_reclaims` 与 `evictions` |
| `p0::bench_backdrop_blur_overlays` | `micro_backdrop_blur_overlays` | 拆分记录 `backdrop_passes` 与 `compute_passes` |
| `p0::bench_canvas_500_paths` | `micro_canvas_500_paths` | 区分 `canvas_msaa_passes` 与直通网格绘制统计 |
| `wave::bench_hetero_cards_50` | `micro_wave_hetero_cards_50` | 保留 50 张异构卡片基线，接入 `encode_thread_allocs` |
| `wave::bench_opaque_modal_stack` | `micro_wave_opaque_modal_stack` | 增加 `occluded_siblings` 验证字段 |
| `wave::bench_text_scale_and_cjk` | `micro_wave_text_scale_and_cjk` | 保持 `1.0x -> 2.5x` 动态缩放，补充字形重光栅化吞吐率 |
| `wave::bench_blur_and_mip_matrix` / `wave::bench_canvas_mixed_paths` | `micro_wave_blur_and_mip_matrix` / `micro_wave_canvas_mixed_paths` | 保留作为波次基线；原 `p3::bench_p3_cold_canvas_route` 与 `p1` 矩阵同样归入 `micro/migrated.rs` |

### 4.2 新增 10 项核心缺口微观压测（填补优化方案覆盖盲区）

对照 [rendering-layout-and-latency-optimization-plan.md](rendering-layout-and-latency-optimization-plan.md) 中的结构性热点，新增以下 10 项高针对性微观压测：

| 序号 | 用例 ID | 输入负载与帧脚本设计 | 重点压测目标与期望不变量 |
|---|---|---|---|
| **1** | `micro_resident_rect_static_vs_dynamic` | 1 张静态背景 Picture 含 **20,000 个纯色/圆角 `Rect`** + 1 张动态前景 Picture 含 **50 个移动高亮块**；跑 60 帧（仅前景 Picture 每帧变化，走 `submit_layer_delta`） | 验证静态 Picture 第 2 帧晋升 Resident 后，第 3–60 帧 `resident_draws >= 1`、`vertex_bytes` 仅包含 50 个动态块（`< 8 KB`）、`encode_thread_allocs == 0` |
| **2** | `micro_view_uniform_thrash_64_transforms` | 64 个嵌套或交替的 `PushTransform` / `PushClip`，每个 Scope 内刻意按 `Rect -> StrokeSegments -> Text` 交替（共 192 次切换），连续跑 60 帧 | 压测 `FrameArena::view` 缓存容量与 `DynamicGroup` 相等性（揭露 1 槽缓存退化为 192 次 256B Uniform 写入的问题），压低 `uniform_bytes` 与 `draws` |
| **3** | `micro_glyph_budget_backpressure_burst` | 冷启动单帧投递 **4,000 个不重复 CJK + Emoji 字形**（DPR=2.0），启用 `prepare_budget = 2ms` 与异步唤醒回调；先测超时返回 `ResourcesPending` 时的开销，再测分批异步补齐直到渲染成功的总帧数与唤醒延迟 | 验证超出 2ms 字形预算时主线程立即让出且保留上一帧无卡顿，Rayon 后台任务无锁冲突、`collect_resources()` 吞吐稳定 |
| **4** | `micro_canvas_stroke_segments_20k` | 1 个带圆角 `PushClip(r=16)` 的卡片内含 1 个 Canvas，绘制 **20,000 段 `StrokeSegments`**（包含实线、虚线 `DashPattern([4, 4])`、连续半透明折线与 Miter/Round 连接），每帧微调偏移跑 60 帧 | **硬断言 `canvas_msaa_passes == 0`**，所有描边留在 `main_passes == 1` 解析直绘，检验 `stroke.wgsl` 顶点吞吐与实例合批 |
| **5** | `micro_canvas_vector_asset_instancing_1000` | 从确定性矢量资产库取 16 个复杂 SVG 图标作为 `asset`，在 1 个 Canvas 内通过不同平移/旋转/缩放生成 **1,000 个 `CanvasOp::Vector` 实例**，每 5 帧增删 20 个实例 | 拷打 `CanvasOp::Vector.asset` 网格缓存命中率与 compile/prepare 阶段 Lyon `FillTessellator` 复用；期望首帧仅三角化 16 次而非 1,000 次 |
| **6** | `micro_canvas_rect_batch_30k` | 1 个 Canvas 发出 **3 个 `CanvasOp::RectBatch`**，合计 **30,000 个圆角/直角火焰图柱条**（`radius = 2.0` 与 `0.0` 混合），每帧改变缩放平移跑 60 帧 | 压测 `RectBatch` 零逐项 `Command` 展开吞吐、实例分块（`FrameArena::vertex_limit`）与合批 `draws` 上限 |
| **7** | `micro_shader_effect_chain_and_backdrop` | 同帧串联 **16 个 `ShaderEffect`**：8 个静态带 4 张输入纹理，4 个 `animated = true` 时钟驱动，4 个读取 `BACKDROP_TEXTURE`，跑 60 帧（前 2 帧 `SubmitFull`，第 3–60 帧仅 `TickRenderClock`） | 压测 `runtime_texture_groups` BindGroup 缓存命中（稳态 `bind_groups_created == 0`）、`BACKDROP_TEXTURE` 快照拷贝带宽、`shader_effect_passes` 调度 |
| **8** | `micro_attachment_pool_size_churn` | 32 个尺寸随帧号周期性连续抖动（如 `w = 128 + (frame*17)%257, h = 96 + (frame*13)%193`）的 `PushBlur` 与 `PushOpacity` 组，跑 60 帧 | 专门拷打 `AttachmentPool` 的尺寸桶匹配、纹理回收驱逐与 `bind_groups` 清理扫描开销，监测 `offscreen_alloc_bytes` 与 `pooled_texture_bytes` 是否收敛不爆炸 |
| **9** | `micro_delta_vs_full_5000_layers` | 构造 **5,000 层 `LayerTree`**（500 个子容器 × 10 层控件），每帧仅替换 1 个深层叶子 `Picture` 并修改 3 个偏移 `LayerKind::Offset`；分别用 `SubmitDelta` 与 `SubmitFull` 跑 60 帧 | 硬断言 `SubmitDelta` 全程 `delta_applied == true`、`picture_rebuilt == 1`、`picture_prepare_us` 为微秒级（对比 `SubmitFull` 的毫秒级全树校验） |
| **10** | `micro_compositor_tracks_64_concurrent` | 5,000 图层场景上挂载 **64 条并发 `CompositorTrack`**（同时驱动 Scroll 偏移、旋转、缩放、透明度、模糊 `sigma` 与背景色插值），连续 120 帧仅调用 `SampleTracks` | 压测轨道采样、层覆盖映射 `sampled_layers` 构建与零重录路径在 `120Hz` 下的稳态 CPU/分配开销（`encode_thread_allocs == 0`） |

---

## 5. L2 详细设计：八大重型混合单帧压测（Mega-Frame Suite）

### 5.1 参数化 Tier 模型与三阶段生命周期

所有 8 个 Mega-Frame 均接收缩放系数 $k$（`BenchTier::X1 -> k=1`，`X2 -> k=2`，`X4 -> k=4`），确保同一套代码既能在手机/CI 上验证 `X1`（120Hz 8.33ms 预算），也能在桌面工作站上通过 `X2/X4` 压出吞吐拐点。

每个场景固定运行 **3 阶段帧生命周期**（共 `60` 或 `120` 帧，CI Smoke 模式缩减为 `5` 帧覆盖全阶段转换）：
- **阶段 I（Frame 0，Cold）**：全冷态首次编译、字形首次光栅化、纹理首次上传、Pipeline 首次获取。校验冷启动不崩溃、无多余同步管线编译卡顿。
- **阶段 II（Frames 1..3，Warm-up & Promotion）**：触发 `CompiledPicture` 与 `MeshBuffer` 两帧 Resident 晋升，稳定 `AttachmentPool` 与 BindGroup 缓存。
- **阶段 III（Frames 4..N-1，Steady Dynamic）**：执行高频动态交互（局部增量、高速滚动、相机缩放、特效动画、Resize），**所有稳态结构门禁、CPU P50/P95/P99 与每帧堆分配计数均统计此阶段**。

---

### 5.2 八大 Mega-Frame 详细规格卡

#### ① `mega_ide_devtools_frame`（重型桌面工作台 / IDE + 实时遥测面板）

- **视口与目标**：`1600 × 1000`，`DPR = 2.0`，`Rgba8UnormSrgb`，`PresentModeKind::LateAcquireSurface`
- **单帧场景构成（按倍率 $k$ 缩放）**：
  1. **静态工作台外壳（`Picture #1..4`）**：4 个带 `PushClip(r=10)` 的嵌套分栏（侧边导航树 + 指标卡网格 + 主图表区 + 底部日志表格），包含 $120 \times k$ 个纯色/描边/渐变 UI 容器与按钮；
  2. **高密等宽代码与日志区（`Picture #5`）**：$300 \times k$ 行等宽文本（混入彩色 `SpanPaint`、下划线、CJK 注释与数字时间戳）；
  3. **火焰图/帧条 Canvas（`Picture #6`，处于圆角卡片内）**：1 个 `CanvasOp::RectBatch` 包含 $6,000 \times k$ 根圆角/直角柱条 + $80 \times k$ 个横向坐标轴 `CanvasTextOp`；
  4. **实时多曲线监控图表 Canvas（`Picture #7..9`，3 个圆角卡片内）**：每个图表包含网格虚线 `DashPattern([4, 4])` + 2 条 $600 \times k$ 顶点实时折线 `StrokeSegments` + 1 条半透明折线（检验关节斜接）+ 1 个渐变面积填充 `CanvasOp::Fill` + $40 \times k$ 个刻度 `CanvasTextOp`；
  5. **交互悬浮层（`Picture #10`）**：随光标移动的带 `BoxShadow` 圆角 Tooltip + 1 个侧边栏 `PushBackdropMaterial`（`sigma=12, taper=0.25`）半透明抽屉。
- **动态交互剧本（Frames 4..119）**：
  - 95% 图层与 Picture 保持不变；每帧仅通过 `SubmitDelta` 更新 `Picture #10`（Tooltip 位移 + 12 个指标读数文本）与 `Picture #7` 的光标十字线位置，**要求 `require_delta_hit = true`**。
- **关键考题与门禁预期（X1）**：
  - `delta_applied == true`（局部更新禁止退回全量 `submit_layers`）；
  - `canvas_msaa_passes == 0`（圆角卡片内的 `RectBatch` 与 `StrokeSegments` 禁止退回 4× MSAA）；
  - `resident_draws >= 1`（静态代码区与静态背景走驻留缓冲直通）；
  - 稳态 `main_passes <= 2`（仅受 `BackdropMaterial` 切分一次）、`buffers_created == 0`、`bind_groups_created == 0`、`encode_thread_allocs <= 8`。

#### ② `mega_superapp_feed_scroll`（移动端超级 App 3× DPR 复杂信息流）

- **视口与目标**：`393 × 852` 逻辑点（物理 `1179 × 2556`），`DPR = 3.0`，`Rgba8UnormSrgb`，`PresentModeKind::LateAcquireSurface`
- **单帧场景构成（按倍率 $k$ 缩放）**：
  1. **长列表视图（视口内外共 $1,000 \times k$ 张卡片）**：每张卡片含 `ShapedRect`（超椭圆 `CornerShape`）+ `BoxShadow` + 线性渐变角标 + 圆形裁剪头像（复用 32 张真实程序化头像纹理）+ 随机混排 `blurhash:`/`thumbhash:` 占位图 + 3 行混排文本（`Sans.ttf` + CJK + Emoji）；
  2. **顶部吸顶导航 & 底部浮岛 TabBar**：两块独立 `PushBackdropMaterial`（带 `CornerShape` 与 `taper=0.3`）；
  3. **`CompositorTrack` 视差联动头图**：绑定滚动偏移驱动 4 个头图节点的缩放、旋转、Opacity 与 BackdropBlur `sigma`；
  4. **活动浮层**：1 张居中半透明卡片含 `PushColorFilter` + `PushBlend(BlendMode::Multiply)`。
- **动态交互剧本（Frames 4..119）**：
  - 模拟 120Hz 高速甩动：奇数帧执行 `SampleTracks` 连续驱动滚动偏移（测试轨道无重录滚动）；每 6 帧通过 `SubmitDelta` 替换进入视口的 12 张新卡片 Picture（触发字形新尺度和头像加载）。
- **关键考题与门禁预期（X1）**：
  - 视口外卡片必须 100% 被裁剪跳过（可见与总卡片比 < 2%，`draws` 稳定保持在单屏数量级，不随 `1000 * k` 线性暴涨）；
  - 双 `BackdropMaterial` + `Multiply` 浮层下的最小离屏 Pass 调度与 `offscreen_peak_bytes <= 24 MB`（`1179×2556` 3× 屏控显存峰值）；
  - 稳态 `SampleTracks` 帧 `buffers_created == 0`、`encode_thread_allocs == 0`。

#### ③ `mega_vector_map_cad`（矢量地图 / SVG 工业图纸极限 Canvas）

- **视口与目标**：`1280 × 800`，`DPR = 2.0`，`Rgba8UnormSrgb`，`PresentModeKind::DirectEncode`
- **单帧场景构成（按倍率 $k$ 缩放）**：
  1. **复杂区块填充层**：$800 \times k$ 个带三次/二次贝塞尔曲线与 `EvenOdd` 镂空的矢量多边形（含 `Linear`/`Radial`/`Conic` 画刷渐变）；
  2. **道路与等高线描边层**：$3,000 \times k$ 条多段折线 `StrokeSegments`（4 档线宽、实线 + 虚线、`Round`/`Miter` 连接）；
  3. **高频复用矢量图标层**：$400 \times k$ 个 `CanvasOp::Vector` POI 图标（共享 `assets.rs` 的 16 套规范 SVG `asset`，带随机位置/旋转/缩放 `transform`）；
  4. **局部裁剪与挖洞层**：3 组嵌套 `CanvasOp::Clip` 区域 + 1 个 `CanvasIsolation::Isolated` 遮罩挖洞（`CanvasOp::Clear`）+ $150 \times k$ 个旋转路名 `CanvasTextOp`。
- **动态交互剧本（Frames 4..59）**：
  - 相机外层 `LayerKind::Transform` 每帧持续平移和微幅缩放（`scale 1.0 -> 1.35`）；每 10 帧重生成 1 个动态高亮图层 Picture（保持底层静态矢量图层复用）。
- **关键考题与门禁预期（X1）**：
  - 验证 `Vector.asset` 缓存命中后，第 10/20/30 帧重复使用同批图标时不重复做 Lyon 三角化；
  - 验证大量 `StrokeSegments` 与 `CanvasOp::Text` 平移标注不拖垮主 Pass（`draws` 与 `meshes_msaa` 批合并有效）；
  - 验证多路径 `meshes_msaa` 在缩放重编译下 `offscreen_peak_bytes` 受控、第 2 帧后 `MeshBuffer::Resident` 命中。

#### ④ `mega_effect_stack_torture`（离屏特效、混合与多色彩目标地狱帧）

- **视口与目标**：`1024 × 768`，`DPR = 2.0`，分别跑默认 `Rgba8UnormSrgb` 与 `DisplayP3` 输出（`Smoke` 固定跑 `Rgba8UnormSrgb`），`PresentModeKind::LateAcquireSurface`
- **单帧场景构成（按倍率 $k$ 缩放）**：
  1. **深度特效嵌套树**：4 层嵌套 `PushOpacity` + `PushColorFilter` + `PushBlend(Multiply | Screen)`；
  2. **裁剪与遮罩压力**：6 层嵌套圆角 `PushClip`（强制触发第 5 层 `ClipMask` 相交合成）+ 2 个 45° 旋转 `PushCornerClip`；
  3. **多规格模糊并发**：交错布置 $8 \times k$ 个尺寸从 `48×48` 到 `420×320`、`sigma` 覆盖 `2.0 / 6.0 / 16.0 / 28.0` 的 `PushBlur` 与 `PushBackdropBlur` / `PushBackdropMaterial`（同时压到 `ComputeBlur` 与 `BlurDown/Gaussian` 金字塔路径）；
  4. **ShaderEffect 混排**：$4 \times k$ 个 `ShaderEffect`（其中一半读取 `BACKDROP_TEXTURE`，一半 `animated = true`）。
- **动态交互剧本（Frames 4..59）**：
  - 每帧推进动画时间并轻微调整外层模糊组位置与透明度，同时保持内部静态图形不变，逼迫 `AttachmentPool` 每帧重复借用、回收并复用瞬态纹理。
- **关键考题与门禁预期（X1）**：
  - **纹理池复用极限检验**：稳态帧内 `AttachmentPool` 纹理总驻留字节 `pooled_texture_bytes <= 48 MB`（受 `POOL_LIMIT=48` / `POOL_BYTES=64MB` 上限严格约束，参考 [compositor.rs](../crates/raster/src/compositor.rs#L42-L44)），`offscreen_alloc_bytes` 应趋近于 0（全部池复用而非每帧新建纹理）；
  - `clip_mask_passes >= 1`（确认溢出/旋转遮罩准确执行）且 `synchronous_pipeline_compiles == 0`。

#### ⑤ `mega_atlas_and_memory_thrash`（字形图集与纹理显存颠簸帧）

- **视口与目标**：`1200 × 900`，`DPR = 3.0`，`Rgba8UnormSrgb`，`PresentModeKind::DirectEncode`
- **单帧场景构成（按倍率 $k$ 缩放）**：
  1. **高频字形击穿流**：$1,500 \times k$ 个不重复 CJK 汉字 + 彩色 Emoji + 4 种字重，放置于动态缩放层（`scale` 在 `0.6x` 与 `2.8x` 间以连续小步进摆动，刻意使物理字号不断跨越 1/64px 桶与四分之一亚像素位置）；
  2. **大纹理与内联解码流**：每帧新换入 $8 \times k$ 张 `1024×768` 程序化纹理（触发 Mipmap 生成）+ $24 \times k$ 个 `NineSlice` 与 `BlurHash`/`ThumbHash` 图片。
- **动态交互剧本（Frames 4..59）**：
  - 持续变换文本缩放比并轮换图片 `source` 键名（配合 `forget_textures` 清理旧图），人为制造超过 `PAGE_LIMIT = 6` 张 `2048×2048` Atlas 页上限的压力（见 [atlas.rs](../crates/raster/src/atlas.rs#L44-L46)）。
- **关键考题与门禁预期（X1）**：
  - 检验 `etagere` 货架回收逻辑（`atlas_region_reclaims > 0`、`evictions > 0`）不会出现“无页可分导致帧失败或无限扩容”；
  - 检验同一帧缺字光栅化 `atlas_upload_calls` 保持批量合并而非逐字形调用上传；
  - 检验旧纹理 `forget_texture` 驱逐后 `textures` 驻留数稳定在窗口期上限内无显存泄漏。

#### ⑥ `mega_state_interleave_breaker`（合批破坏者 / 状态高频切换对抗帧）

- **视口与目标**：`1440 × 900`，`DPR = 1.0`，`Rgba8UnormSrgb`，`PresentModeKind::DirectEncode`
- **单帧场景构成（按倍率 $k$ 缩放）**：
  - 刻意构造最差绘制序列：循环生成 $250 \times k$ 组序列（共 $1,750 \times k$ 个可见叶元素），每组内强行按顺序交错 **7 种不同 Pipeline/BindGroup**：
    1. 纯色圆角 `Rect` (`RectSolid` / `Rect`)
    2. 32-stop 渐变 `Rect` (`RectDither`)
    3. `BoxShadow` 阴影 `Rect` (`RectCircularShadow`)
    4. 单短词 `Text` (`TextMask`)
    5. 32×32 小图标 `Image`（轮换 16 张纹理）
    6. 单段解析 `StrokeSegments` (`Stroke`)
    7. 带微幅 `PushTransform` 偏移的 `Rect`
- **动态交互剧本（Frames 4..59）**：
  - 顶层 `Offset` 微动 `0.5px` 触发全场景重录 `DrawList`（不改变 Picture 内容），专门让 `encode` 阶段满负荷遍历这 $1,750 \times k$ 次状态交替。
- **关键考题与门禁预期（X1）**：
  - **直接暴露 CPU `encode_us` 与 `DrawList` 内部哈希/槽位瓶颈**：观察 `uniform_bytes`、`bind_groups_created`、`draws` 随 $k \in \{1, 2, 4\}$ 的扩展斜率；
  - 稳态下 `encode_thread_allocs == 0`、`buffers_created == 0`、`bind_groups_created == 0`。

#### ⑦ `mega_overdraw_clip_depth`（极端过绘与深层裁剪剪枝帧）

- **视口与目标**：`1280 × 720`，`DPR = 2.0`，`Rgba8UnormSrgb`，`PresentModeKind::DirectEncode`
- **单帧场景构成（按倍率 $k$ 缩放）**：
  1. **全屏重度过绘叠层**：$8 \times k$ 层全屏不透明与半透明面板叠加（中间穿插 4 层全尺寸不透明层故意遮挡底层 6 层复杂图文面板）；
  2. **32 层深树剪枝测试**：构造深度 32 层的 `Transform -> Clip -> Offset` 链，在其中 50% 的深层分支设置“视口外 `x = 5000.0`”或“父级 `0×0` 裁剪”，而在这些不可见分支末端挂载极其昂贵的 2,000 字形文本与 `PushBlur`。
- **动态交互剧本（Frames 4..59）**：
  - 每帧交替切换第 1 个不透明遮挡层的可见性或轻微平移深层裁剪框，同时保留另一半绝对不可见。
- **关键考题与门禁预期（X1）**：
  - 不可见深层分支内的 2,000 字形与模糊**必须 0 耗时、0 `atlas.uploads`、0 `blur_pixels`**；
  - 不透明全屏层之前的被遮挡兄弟触发 `occluded_siblings >= 1` 剪枝，显著降低实际 GPU `passes` / `draws` 与 Fill-rate；
  - 32 层深 `Clip` 栈遍历在稳态下不触发 O(depth) 的大量堆分配。

#### ⑧ `mega_cold_frame_and_resize_storm`（冷启动首帧 + 连续窗口 Resize 风暴）

- **视口与目标**：起始 `800 × 600`，`DPR = 1.0 → 2.0`，`Rgba8UnormSrgb`，`PresentModeKind::LateAcquireSurface`
- **单帧场景构成（按倍率 $k$ 缩放）**：
  - 复用 `mega_ide_devtools_frame` 与 `mega_effect_stack_torture` 的全特性混合图元（涵盖 `RectSolid`、`RectDither`、`Stroke`、`Mesh`、`TextMask`、`Image`、`BackdropMaterial`、`Gaussian`、`ComputeBlur`、`Over`、`Multiply`、`ColorFilter`），确保一次覆盖几乎全部 [PipelineKind](../crates/raster/src/pipelines/mod.rs#L78-L108) 变体。
- **动态交互剧本（共 60 帧）**：
  - **Frame 0**：在全新创建的 `Rasterizer::headless` 上（刚完成常规启动预热）直接提交混合全特性首帧；
  - **Frames 1..59**：每帧调用 `FrameAction::Resize` 连续改变物理宽高（模拟用户在 macOS 拖窗口边缘或分屏动画：`800..1920 × 600..1200` 按素数步进且每 15 帧切换一次 `DPR 1.0 <-> 2.0`）。
- **关键考题与门禁预期**：
  - 检验 [pipelines/mod.rs](../crates/raster/src/pipelines/mod.rs#L319-L407) 的 `prewarm_effects` 与 `prewarm` 是否存在遗漏变体导致交互阶段卡顿（记录 Frame 0 与稳态的 `synchronous_pipeline_compiles`）；
  - 检验每帧改变视口时 `AttachmentPool`、`FrameArena` 与 `CanvasAtlas` 的清理与再分配无内存失控（`pooled_texture_bytes <= POOL_BYTES`，无设备丢失或验证错误）。

---

## 6. 门禁契约、工作流与 CI 集成设计

### 6.1 `tools/raster-bench-budgets.json` 契约规范

用数据驱动替代硬编码命令行参数，规划在 `tools/raster-bench-budgets.json` 集中维护所有 L1/L2 场景的结构与堆分配门禁：

```json
{
  "schema": 1,
  "global_warm_rules": {
    "buffers_created_max": 0,
    "bind_groups_created_max": 0,
    "synchronous_pipeline_compiles_max": 0
  },
  "scenes": {
    "mega_ide_devtools_frame": {
      "tier": "1x",
      "warmup_frames": 4,
      "require_delta_applied_from_frame": 4,
      "counters_max": {
        "canvas_msaa_passes": 0,
        "main_passes": 2,
        "offscreen_passes": 4,
        "draws": 180
      },
      "counters_min": {
        "resident_draws": 1
      },
      "allocs_max": {
        "encode_thread_allocs": 8
      }
    },
    "mega_state_interleave_breaker": {
      "tier": "1x",
      "warmup_frames": 4,
      "counters_max": {
        "canvas_msaa_passes": 0,
        "offscreen_passes": 0
      },
      "allocs_max": {
        "encode_thread_allocs": 0
      }
    }
  }
}
```

### 6.2 `justfile` 配方规划

在 [justfile](../justfile) 中增加统一入口，保持开发与 CI 使用完全一致的调用方式：

| 配方名 | 等价命令（规划） | 用途 |
|---|---|---|
| `just raster-golden` | `cargo test --locked -p raster -- golden:: --test-threads=1` | 运行 L0 Track A 全部不变量 + Track B 3 张黄金图矩阵 |
| `just raster-golden-update` | `IMPASTO_GOLDEN_UPDATE=1 cargo test --locked -p raster -- golden::matrix_ --test-threads=1` | 更新黄金图 PNG 与 `manifest.json` |
| `just bench-smoke` | `cargo test --locked -p raster --features bench-alloc -- mega::smoke --test-threads=1` | 本地/CI 跑全量 L2 5 帧结构与零分配冒烟 |
| `just bench-micro` | `cargo test --locked -p raster --lib --release --features bench-alloc -- tests::micro:: --ignored --nocapture --test-threads=1` | 运行全套 L1 20 项微观基准 |
| `just bench-mega` | `cargo test --locked -p raster --lib --release --features bench-alloc -- tests::mega:: --ignored --nocapture --test-threads=1` | 运行全套 L2 8 大重型混合基准（支持 `IMPASTO_BENCH_TIER=2x`） |
| `just bench-compare *args` | `python3 tools/bench-compare.py --budgets tools/raster-bench-budgets.json {{args}}` | 带结构与堆分配门禁的基线/候选 A/B 交替对比 |

### 6.3 CI 分层门禁策略（[.github/workflows/check.yml](../.github/workflows/check.yml)）

Linux CI 跑在 Mesa `lavapipe` 软光栅上，CPU 模拟 GPU 速度较慢且无稳定 `TIMESTAMP_QUERY`，因此严格区分 **PR 门禁（绝对确定、低耗时）** 与 **本机/性能验收（计时对比）**：

1. **PR 必跑门禁（加入 `Raster headless tests (software Vulkan)` 步骤）**：
   - 运行 `cargo test --locked -p raster --features bench-alloc -- --test-threads=1`：
     - 自动覆盖 **L0 Track A**（8 项自洽不变量）；
     - 自动覆盖 **L0 Track B**（3 张 Contact Sheet 共 61 个正交瓦片的双区边缘感知比对）；
     - 自动覆盖 **L2 Smoke**（8 个 Mega-Frame 的 5 帧冒烟：直接检查 `draws`、`main_passes`、`canvas_msaa_passes`、`resident_draws`、`delta_applied`、`warm buffers_created == 0`、`warm bind_groups_created == 0`、`warm encode_thread_allocs <= cap`）。
   - 失败时 CI 自动上传 `target/raster-golden-failures/` 为 artifact，打开 PR 即可看到 `expected.png / actual.png / diff_10x.png`。
2. **本机优化 / 夜间性能门禁（`--release --ignored`）**：
   - 开发优化 PR 时在真机 GPU（Apple Metal / 独立 Vulkan）通过 `tools/bench-compare.py --suite all --tier 1x --rounds 3 --budgets tools/raster-bench-budgets.json --require-warm-resources` 跑完整 60–120 帧 A/B 对比，并把摘要 JSON 归档至 `.metrics/`。

---

## 7. 分步落地路线图与工程避坑清单

### 7.1 四阶段渐进落地计划（每阶段独立可合入）

| 阶段 | 核心交付物 | 涉及路径（规划修改/新增） | 验收与验证命令 |
|---|---|---|---|
| **PR-1：基座与观测细化** | 1. 细化 `RenderStats`（`main_passes`、`canvas_msaa_passes` 等）与 `SubmitStats.delta_applied`<br>2. 新增 `bench-alloc` 特性与 `CountingAllocator`<br>3. 建成 `harness/{mod,alloc,assets,scene_builder}.rs` 与 Schema v2<br>4. 扩展 `tools/bench-compare.py` 兼容 v1/v2 与 `--budgets` | [crates/raster/Cargo.toml](../crates/raster/Cargo.toml)、[compositor.rs](../crates/raster/src/compositor.rs)、[lib.rs](../crates/raster/src/lib.rs)、[passes.rs](../crates/raster/src/compositor/passes.rs)、[canvas.rs](../crates/raster/src/compositor/canvas.rs)、[effects.rs](../crates/raster/src/compositor/effects.rs)、[instances.rs](../crates/raster/src/compositor/instances.rs)、[runtime_effect.rs](../crates/raster/src/compositor/runtime_effect.rs)、[submission.rs](../crates/raster/src/submission.rs)、`crates/raster/src/tests/harness/*`、`tools/bench-compare.py` | `just check`<br>`cargo clippy -p raster --all-targets --all-features -- -D warnings`<br>`cargo test -p raster --features bench-alloc -- --test-threads=1` |
| **PR-2：L0 双轨体系** | 1. 实现 `harness/golden.rs` 边缘感知比对与 Diff 导出<br>2. 落地 Track A（8 项自洽不变量 `golden/invariants.rs`）<br>3. 落地 Track B（3 张 Contact Sheet 共 61 瓦片）并生成 `goldens/*.png` 与 `manifest.json` | [crates/raster/Cargo.toml](../crates/raster/Cargo.toml)（新增 `png = "0.18"` dev-dep）、`crates/raster/src/tests/golden/*`、`crates/raster/src/tests/goldens/*`、[justfile](../justfile) | `just raster-golden`<br>`just boundaries`<br>在 macOS Metal 与 Linux `lavapipe` 双端验证通过率 100% |
| **PR-3：L1 微观压测体系** | 1. 迁移既有 10 项基准至 `micro/migrated.rs`（`bench_cjk_atlas_scroll_3x` 升级为 JSON v2）<br>2. 新增 10 项缺口压测（`StrokeSegments 20k`、`Vector.asset 1k`、`RectBatch 30k`、`Delta 5k`、`Tracks 64` 等） | `crates/raster/src/tests/micro/*`、[p0.rs](../crates/raster/src/tests/p0.rs)、[wave.rs](../crates/raster/src/tests/micro/wave.rs)、[p1.rs](../crates/raster/src/tests/p0/p1.rs)、[p3.rs](../crates/raster/src/tests/p0/p3.rs)、`tools/bench-compare.py` | `just bench-micro`<br>`cargo fmt --all -- --check`<br>`just check` |
| **PR-4：L2 Mega-Frame 与 CI 门禁** | 1. 实现 8 大参数化 Mega-Frame（支持 `X1/X2/X4` + `*_smoke`）<br>2. 落地 `tools/raster-bench-budgets.json` 初始基线值<br>3. 在 `.github/workflows/check.yml` 接入 `bench-smoke` 与失败黄金图上传 | `crates/raster/src/tests/mega/*`、`tools/raster-bench-budgets.json`、[justfile](../justfile)、[.github/workflows/check.yml](../.github/workflows/check.yml) | `just bench-smoke`<br>`just bench-mega`<br>`just bench-compare . . --suite mega --rounds 1 --out .metrics/mega.json` |

### 7.2 实施避坑清单

1. **防 `check-javascript-boundaries.py` 误拦截**：所有压测/黄金图用的 `IMPASTO_*` 环境变量只能写在 `crates/raster/src/tests/**` 下，切勿顺手写到 `crates/raster/src/lib.rs` 或 `compositor/` 里。
2. **防 L0 黄金图跨系统字体漂移**：`golden/matrix_*.rs` 只能用内置 [Sans.ttf](../crates/embedder/android/assets/fonts/Sans.ttf) 支持的字形。如果某个字符在 macOS 悄悄回退到了 `PingFang` / `Apple Color Emoji`，在 Linux CI `lavapipe` 上就会直接变方块或高度不一致导致误报。
3. **防分配计数把测试脚本自身算进去**：必须在调用 `FrameScript::build_frame(frame)` **之后**、进入 `raster.submit_*` / `encode_and_submit` **之前**开启 `AllocScope`，避免 Scene 构建过程的 `Vec`/`Arc` 分配污染 `submit_allocs` 和 `encode_allocs`。
4. **防 Metal 与 Vulkan/lavapipe 差异淹没在黄金图里**：生成和校准首批 `goldens/*.png` 时，优先用 Metal 产出并同步在 Linux `lavapipe`（或容器跑 CI 同款 `mesa-vulkan-drivers`）验证一遍，确保 `flat_max_diff <= 2` 与 `edge_outlier_ratio <= 0.001` 一次达标，避免合入后 CI 反复漂移。
5. **警惕“用基准倒逼特化旁路”**：当 `mega_state_interleave_breaker` 或 `mega_overdraw_clip_depth` 跑分不如预期时，只能优化 `DrawList` / `FrameArena` / `LayerTree` 通用主干路径（例如 [rendering-layout-and-latency-optimization-plan.md](rendering-layout-and-latency-optimization-plan.md) 中的 32 槽 `ViewUniform`、`FxIndexSet`、静态 `RectRun` 驻留），绝不能添加违反 [AGENTS.md](../AGENTS.md) 铁律的开关或特化后端。
