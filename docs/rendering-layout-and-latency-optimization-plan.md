# Impasto 下一阶段渲染、布局、无障碍与低延迟全链路优化方案

> **适用范围与前置前提**
> - **适用范围**：[crates/raster](../crates/raster/src/lib.rs)、[crates/engine](../crates/engine/src/session/mod.rs)、[crates/embedder/common](../crates/embedder/common/src/host.rs)、[crates/embedder/macos](../crates/embedder/macos/src/app.rs)、[crates/embedder/ios](../crates/embedder/ios/host/ImpastoHost.swift)、[crates/embedder/android](../crates/embedder/android/src/app.rs) 与 [examples/devtools-desktop](../examples/devtools-desktop/src/charts/InteractiveCanvas.tsx)。
> - **参考基线与对照系统**：Skia Graphite（解析几何、紧凑 draw data、按需瞬态纹理）、Zed GPUI（极简主干、零分配合批）、Flutter Embedder / CoreAnimation（帧调度与 `relayoutBoundary`），以及同源验证仓库 `../nsh`（`ResolvedClassStyle` 会话缓存、`Rc<taffy::Style>` 共享、`stale` 增量写回）。
> - **关联文档**：[wgpu 渲染管线](wgpu-rendering-pipeline.md) · [DevTools 帧指标与卡顿判定改造方案](devtools-frame-metrics-and-jank-plan.md) · [AGENTS.md](../AGENTS.md)。
> - **架构与规范红线**（来自 [AGENTS.md](../AGENTS.md)）：
>   1. **一类图元只留 1 条主力路径**：禁止为同一类图元维护多套互斥渲染后端或环境变量开关；文字仅保留 Swash 位图字形图集；矩形/阴影/渐变仅保留顺序 Instanced 合批；不引入空间重排器、Early-Z 拆批、驻留 `RenderBundle` 或多层帧间离屏缓存。
>   2. **保持四阶段极简主干**：坚持 `Prepare → Collect → Encode → Host Scheduling` 架构，不引入 Vello 全 Compute Shader 路径重写等高风险方案。
>   3. **优化优先级**：**宿主调度与 E2E 延迟 > CPU 编码、布局与语义开销 > GPU 耗时**。
>   4. **依赖边界与安全**：严格遵守 `just boundaries`（`engine` 默认构建不引入 `raster`/`wgpu`/`rquickjs`；`raster` 不依赖 `rquickjs`）；生产代码禁止 `unsafe`、`unwrap()`、`expect()` 与冗余路径限定，提交前保持 `RUSTFLAGS="-D warnings"` 与 `cargo fmt --all -- --check` 零告警。

---

## 1. 现状诊断：五维根因全景

对复杂桌面应用（尤其是自举运行中的 `devtools-desktop`，包含大量实时 Canvas 柱状图、折线、虚线网格、标签与高频遥测数据更新）的全链路源码梳理表明，当前与 Skia Graphite / Flutter 的性能差距并非单一 GPU 瓶颈，而是由以下五个层面的确定性结构问题叠加所致：

```mermaid
flowchart LR
    subgraph UI["UI 线程 (crates/engine)"]
        S["Style 写入即全量级联\n4x BTreeMap + 3x taffy::Style"]
        L["Taffy 布局与写回\n边界过窄 + 误清 retained_layers"]
        C["Canvas 录制\nfillRects 展开 + kurbo 轮廓化"]
        SEM["Semantics 常驻开启\n局部变更触发整树扫描与 diff"]
    end

    subgraph RASTER["Raster 线程 (crates/raster)"]
        P["1. Prepare\n单线程大折线编译 + 忽略 Path asset"]
        CO["2. Collect / Encode\n静态 Picture 每帧重拷 + SipHash + Vec 分配"]
        M["3. Offscreen MSAA\n折线/虚线/圆角裁剪全进 4x MSAA Resolve"]
    end

    subgraph HOST["Host 调度 (crates/embedder)"]
        Q["DEPTH=2 + Fifo 排队\nqueue_ms 与 acquire_ms 叠加"]
        DL["CADisplayLink 每帧暂停\n异步唤醒 + ProMotion 抖动"]
        FL["flush() 在 acquire 之后\n拉长 Drawable 持有临界区"]
    end

    S --> L --> C --> P
    L --> SEM
    P --> CO --> M --> FL --> Q
    DL --> Q
```

### 1.1 Canvas 2D 与实时图表短板（距离 Skia Graphite 差距最大）

1. **直线/折线/虚线全部退回 CPU 描边与 4× MSAA 离屏 Pass**：
   - [record.rs:1129-1155](../crates/engine/src/canvas/record.rs#L1129-L1155) 中的 `stroke_line_rect` 仅加速**单条、无虚线、正交、Butt 端点**线段。
   - [InteractiveCanvas.tsx:25-42](../examples/devtools-desktop/src/charts/InteractiveCanvas.tsx#L25-L42) 中的多段网格线（`lineSegments`）、虚线预算线（`setLineDash([4, 4])`）与实时轨迹折线（`polyline`）全部进入 [path.rs:417-475](../crates/engine/src/canvas/path.rs#L417-L475) 的 `kurbo::dash` + `kurbo::stroke_with` 在 UI 线程展开轮廓。
   - 随后 [compiler/path.rs:14-53](../crates/raster/src/compiler/path.rs#L14-L53) 对每个路径重新创建 `lyon_tessellation::FillTessellator::new()`；[fringe.rs:19-32](../crates/raster/src/fringe.rs#L19-L32) 的 `fringe::convex()` 会拒绝所有非凸或 >96 顶点的路径（几乎 100% 折线、虚线与凹 SVG 图标）。
   - 最终在 [compositor/canvas.rs:25-81,126-221](../crates/raster/src/compositor/canvas.rs#L25-L81) 中全部落入 `meshes_msaa()`：**分配/借用 4× MSAA 瞬态纹理 + 解析 RGBA 纹理 → 开启独立 MSAA RenderPass + Resolve → 调用 `composite_canvas()` 回贴主 Pass**，打断合批。
2. **圆角裁剪强制逼退主 Pass 直绘**：
   - [compositor/canvas.rs:32](../crates/raster/src/compositor/canvas.rs#L32) 只要检测到 `clip.count != 0 || clip.mask.is_some()`（例如放在圆角卡片中的任意 Canvas 图表），即使网格简单也直接跳过直绘走 `meshes_msaa()`。
   - `meshes_msaa()` 内部（[compositor/canvas.rs:161-177](../crates/raster/src/compositor/canvas.rs#L161-L177)）对**每个 mesh 单独调用 `arena.vertices(self.gpu, &[paint])` 并发出独立 `draw_indexed`**，无合批。
3. **矩形批展开、`Vector.asset` 闲置与文本分批**：
   - `fill_rects`（[record.rs:912-940](../crates/engine/src/canvas/record.rs#L912-L940)）将 `devtools-desktop` 上万根柱状图在记录期展开成上万个 `RecOp::SolidRect` → `CanvasOp::SolidRect` → 160B+ `RectInstance` → `RectVertex`。
   - [scene/canvas.rs:146-151](../crates/engine/src/scene/canvas.rs#L146-L151) 已定义 `CanvasOp::Vector { path, asset, transform, paint }`，但 [compiler/canvas.rs:53-54](../crates/raster/src/compiler/canvas.rs#L53-L54) 完全忽略了 `asset`，仍对 `path` 每次从零三角化。
   - `canvas_text`（[compiler/canvas.rs:196-231](../crates/raster/src/compiler/canvas.rs#L196-L231)）在 `ctm` 为非单位矩阵时即使仅为平移也会 `self.stack.push`，将同图表内上百个 `fillText` 标签拆散成大量独立绘制调用。

### 1.2 Encode 阶段 CPU 搬运与热路径分配

1. **静态 `CompiledPicture` 顶点每帧重拷 3 遍**：目前仅 `Mesh` 拥有 `MeshBuffer::Resident` 两帧晋升机制（[batch.rs:213-221](../crates/raster/src/batch.rs#L213-L221)）。未被修改的侧边栏、表格行、图例、静态背景上的 `RectRun` 与 `Glyph`，每帧仍要在 [compositor/draw.rs:218-277](../crates/raster/src/compositor/draw.rs#L218-L277) 中逐顶点遍历、分配 `Vec<RectVertex>`、拷贝入 `FrameArena` CPU Slab、再经 `arena.flush()` 拷入 `StagingBelt`、最后 GPU DMA。
2. **热路径高频微分配与默认 SipHash**：
   - [compositor/draw.rs:227,300,408](../crates/raster/src/compositor/draw.rs#L227) 与 [compositor.rs:813](../crates/raster/src/compositor.rs#L813) 每次绘制均临时 `Vec::new()`。
   - [draw_list.rs:44-47](../crates/raster/src/compositor/draw_list.rs#L44-L47) 的 `DrawList` 使用默认 SipHash `IndexSet`，且 `instanced()` 在检查与上一条指令状态是否相同之前先克隆 `BindGroup` 并执行哈希。
   - [arena.rs:498-508](../crates/raster/src/arena.rs#L498-L508) `FrameArena::view` 仅缓存 1 槽 `last_view`，Rect / Text / Stroke 交替绘制时重复写入 256B 对齐 `ViewUniform` 并打断 `DynamicGroup` 相等性。
   - [compositor/canvas.rs:39-46](../crates/raster/src/compositor/canvas.rs#L39-L46) 每帧 encode 时在 CPU 执行含 O(N²) 校验的 `fringe::mesh()`（[fringe.rs:99-115](../crates/raster/src/fringe.rs#L99-L115)）；[layers.rs:372-424](../crates/raster/src/compositor/layers.rs#L372-L424) `occluded_siblings()` 逐层扫描并分配 `Vec<LayerId>`；[clip.rs:197-225](../crates/raster/src/compositor/clip.rs#L197-L225) 每个 Scope 克隆 `Vec<ClipShape>`；[compositor.rs:416-427](../crates/raster/src/compositor.rs#L416-L427) `flush()` 用 O(M×P) `pool.iter().any(...)` 扫描清理 BindGroup 缓存；[output.rs:190](../crates/raster/src/compositor/output.rs#L190) 每帧新建 `clears: HashMap`。
3. **增量提早回退与并行门槛过粗**：
   - [submission.rs:247-259](../crates/raster/src/submission.rs#L247-L259) 中 `submit_layer_delta` 只要 `!tree.tracks.is_empty()` 或任意 Picture 含图片便直接放弃局部增量，退回全量 `submit_scene`。
   - [prepare.rs:15-16](../crates/raster/src/prepare.rs#L15-L16) 仅当 `rebuilt >= 4 || paths >= 64` 才启用 Rayon 并行编译；单张重型 `devtools-desktop` 图表 Canvas（如几条上千点折线）会在 Raster 线程单核同步阻塞。

### 1.3 Layout + Tailwind CSS 样式管线

1. **Eager 克隆与多层 `BTreeMap` 开销**：[tree/style.rs:398-420](../crates/engine/src/tree/style.rs#L398-L420) 每次写入属性都立即克隆整个 `NodeStyle` 并同步执行 `prepare_style()`；经过 `merge_owned` → `merge_layers` → `ancestor_computed` → `with_inheritance` → `layout_map` 反复构造和克隆 4 个 `BTreeMap`，最终在 `Node`、`LayoutNode`、`NodeStyle.preset` 保留 **3 份独立 `taffy::Style` 拷贝**。
2. **Tailwind 缓存命中率低与二次解析缺失**：[style/classes/mod.rs:175,203](../crates/engine/src/style/classes/mod.rs#L175) `ClassCache::default()` 仅 256 条 / 256 KB 且每次查找必先分配 `Arc::from(class_text)`；解析后的 `ParsedClass` 仍缺乏类似 `../nsh` 的 `ResolvedClassStyle` 会话缓存，同名类名节点（如表格行、指标卡）每次从头展开合并。
3. **局部重排边界过窄**：[layout_store.rs:338-363](../crates/engine/src/tree/layout_store.rs#L338-L363) 的 `eligible()` 仅允许绝对 `px × px` 节点，诸如 `w-full h-[63px]`（[InteractiveCanvas.tsx:108](../examples/devtools-desktop/src/charts/InteractiveCanvas.tsx#L108)）和 `flex-1` 面板无法作为 `relayoutBoundary`，导致局部 tooltip 或文案变动触发全树 `root_layouts`。
4. **无几何变化仍清空 `retained_layers`（P0 退化点）**：[tree/layout.rs:1322-1328](../crates/engine/src/tree/layout.rs#L1322-L1328) 中即使 `root_trigger.is_none() && local.is_empty()`（所有变更文本命中 `same_text_layouts`），`Tree::layout()` 仍无条件调用 `self.mark_paint()`，破坏 `retained_layers` 增量缓存并使数字滚动帧退回全量场景重录。
5. **写回与文本排版冗余**：`place_boundary()` 缺少子树 `stale` 剪枝；文本叶无条件计算基线；[shaper.rs:205](../crates/raster/src/shaper.rs#L205) 每次排版分配 `"Sans".to_owned()`。

### 1.4 无障碍 / 语义树（Semantics）常驻与整树扫描开销

在 DevTools 实测及各端代码审阅中发现，无障碍语义路径是当前主线程与 DevTools 自身开销的重要隐藏来源，需完整纳入架构演进：

1. **macOS 与引擎默认常驻开启，Release 同样白跑**：
   - 公共宿主 [host.rs:1446](../crates/embedder/common/src/host.rs#L1446) 与引擎树 [store.rs:89](../crates/engine/src/tree/store.rs#L89) 均将 `semantics_enabled` 初始化为 `true`（`crates/engine` 虽已有 `set_semantics_enabled` 开关，但默认处于打开状态）。
   - macOS 宿主 [macos/src/app.rs:241-249](../crates/embedder/macos/src/app.rs#L241-L249) 的 `accessibilityChildren` 直接读取已构建好的 `A11yHost` 缓存（[macos/src/a11y.rs:371-374](../crates/embedder/macos/src/a11y.rs#L371-L374)），**宿主未将系统真实的无障碍访问需求接入 `Command::SemanticsEnabled`**。因此即便 VoiceOver、切换控制等辅助功能完全关闭，普通 Impasto 应用（含 release 版本）在每次布局或文本更新时仍全量构建并 diff 语义树。
2. **局部更新也会触发整树扫描、坐标重算与字符串/缓存复制**：
   - [semantics.rs:347-352](../crates/engine/src/tree/semantics.rs#L347-L352) 中的 `semantics_patch()` 只要 `self.layout_passes != self.semantics_layout_seen`（**哪怕仅重排了一个局部子树**）或 `self.semantics_full == true`（[text.rs:96,169](../crates/engine/src/tree/text.rs#L96) 文本变化等调用 [semantics.rs:273-291](../crates/engine/src/tree/semantics.rs#L273-L291) `mark_semantics_chain()` 会直接将 `semantics_full` 置为 `true`），就会调用 `semantics_full_patch(root)` 从根节点全量收集。
   - 在收集阶段，[semantics.rs:456-521](../crates/engine/src/tree/semantics.rs#L456-L521) 的 `semantics_node()` 即使发现 `!dirty`，仍会先调用 `semantics_snapshot(id)` 逐节点向上回溯计算 `layout_point` + `visible_scene_rect`、复制节点字符串、分配 `children: Vec<NodeId>`，然后再 `semantics_cache.get(&sid).cloned()`，最后（L416-418）再把 `current` 全部 `insert` 回 `semantics_cache`。这意味着**即便最终没有任何变化（`patch` 返回 `None`），当前帧也已经消耗了整树扫描与大量堆分配成本**。在 DevTools 自举观测时，遥测刷新不断更新 DevTools 自身数字与局部布局，持续反复触发该整树路径。
3. **DevTools 计时边界拆解与工作区现状澄清**：
   - DevTools 面板上显示的 `Semantics` 耗时来自 [player/mod.rs:1247-1259](../crates/engine/src/js/player/mod.rs#L1247-L1259) 中围绕 `tree.semantics_patch()` 与 `tree.platform_views()` 的 `impasto::layout::semantics` span：当应用没有原生嵌入视图时，`tree.platform_views()` 会快速返回，主要耗时即来自 `semantics_patch()`。
   - 宿主侧收到 patch 后执行的 `Projection::apply()`（[embedder/common/src/semantics.rs:51-100](../crates/embedder/common/src/semantics.rs#L51-L100)）与 `A11yHost::apply()`（[macos/src/a11y.rs:314-369](../crates/embedder/macos/src/a11y.rs#L314-L369)）运行在独立的 `impasto::frame::accessibility` span（[ui_frame.rs:767-776](../crates/embedder/common/src/host/ui_frame.rs#L767-L776)），**处于 DevTools `Semantics` 计时区间之外**。因此，仅优化工作区中的 `Projection` 与 `A11yHost` 并不会直接反映为 DevTools 图表上 `Semantics` 柱高的下降，必须同步治理引擎侧开关策略与 `semantics_patch()` 增量机制。
4. **跨平台无障碍与 Autofill 订阅策略割裂**：
   - **Android**：已在 [ImpastoView.kt:153-164](../crates/embedder/android/host/src/main/kotlin/dev/impasto/host/ImpastoView.kt#L153-L164) 与 [android/src/app.rs:1023-1024](../crates/embedder/android/src/app.rs#L1023-L1024) 按系统 `AccessibilityManager.isEnabled` 动态更新订阅；但引擎层 [semantics.rs:309-311](../crates/engine/src/tree/semantics.rs#L309-L311) 的 `publish_semantics()` 定义为 `self.semantics_enabled || (self.autofill_enabled && !self.autofill_nodes.is_empty())`——只要系统开启了自动填充（绝大多数手机默认开启）且页面上存在带 `autofill` 提示的输入框，**仍会强制走同一条整树发布路径**；甚至在滚动时，[semantics.rs:356-363](../crates/engine/src/tree/semantics.rs#L356-L363) 只要检测到缓存中存在任何 autofill 节点，就会放弃局部 `patch_scroll_offsets()` 退回 `semantics_full_patch(root)`。
   - **iOS**：[ImpastoHost.swift:390](../crates/embedder/ios/host/ImpastoHost.swift#L390) 在挂载表面时显式调用 `impasto_ios_semantics_enabled(handle, true, true)`，无条件将语义树与自动填充双双打开。

### 1.5 宿主调度与 E2E 延迟放大

1. **双帧在途叠加排队等待**：[host.rs:1111](../crates/embedder/common/src/host.rs#L1111) 固定 `FramePipeline::DEPTH = 2`，配合 [surface.rs:449-454](../crates/raster/src/surface.rs#L449-L454) 的 `desired_maximum_frame_latency = 2` 与 `PresentMode::Fifo`。一旦单帧略重，UI 在下一 VSync 仍立即压入第 `N+1` 帧，产生 8.3–16.6ms 的 `queue_ms` 与 `acquire` 阻塞。
2. **Drawable 持有窗口过长**：`late_acquire` 下（[surface.rs:190-248](../crates/raster/src/surface.rs#L190-L248)、[lib.rs:538-643](../crates/raster/src/lib.rs#L538-L643)），不依赖窗口 drawable 的 `compositor.flush(gpu)`（图集上传与 `StagingBelt` 拷贝）被放到 `get_current_texture()` **之后**执行。
3. **macOS DisplayLink 频繁启停抖动**：[macos/src/vsync.rs:96-107,134-167](../crates/embedder/macos/src/vsync.rs#L96-L107) 在每次 `tick:` 立即 `link.setPaused(true)`，下帧请求通过异步 `on_main` 重新 unpause，加剧主线程 RunLoop 延迟与 ProMotion 刷新率波动。

---

## 2. 模块一：Canvas 2D 与实时图表高性能主力路径

目标：**遵循 Skia Graphite 解析几何 + GPUI 顺序合批思路，让柱状图、折线、虚线网格、简单多段线与图表文本全部留在主 `RenderPass` 单批直出，将复杂图表场景中的 `CanvasMsaa` 离屏 Pass 降至接近零。**

### 2.1 扩展紧凑、跨线程自有的批量 `CanvasOp` 原语

在 [crates/engine/src/scene/canvas.rs](../crates/engine/src/scene/canvas.rs) 中新增两个纯数据原语，保持 `crates/engine` 零渲染库依赖：

```rust
/// 描边端点样式与连接样式（与 engine::canvas::record 对齐并上移到 scene 契约）
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LineCap { Butt, Round, Square }

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LineJoin { Miter, Round, Bevel }

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DashPattern {
    pub on: f32,
    pub off: f32,
    pub offset: f32,
}

pub enum CanvasOp {
    // ... 保留现有 Save / Restore / Clip / Fill / Vector / SolidRect / Text / Image / Clear
    /// 同画笔、同圆角的批量纯色矩形（如 flamegraph / frame_strip 柱状图）
    RectBatch {
        bounds: Arc<[[f32; 4]]>,
        radius: f32,
        color: [u8; 4],
        alpha: u8,
    },
    /// 批量独立线段或折线描边（在主 RenderPass 解析 Instanced 绘制）
    StrokeSegments {
        /// 线段模式为成对坐标 [x0, y0, x1, y1, ...]；折线模式配合 closed/polyline 标识解析为连续边
        points: Arc<[[f32; 2]]>,
        polyline: bool,
        closed: bool,
        width: f32,
        cap: LineCap,
        join: LineJoin,
        miter_limit: f32,
        dash: Option<DashPattern>,
        paint: CanvasPaint,
    },
}
```

**记录器路由规则（[crates/engine/src/canvas/record.rs](../crates/engine/src/canvas/record.rs)）**：
- `fill_rects` 在无旋转/斜切且为 `SourceOver` 纯色时，直接合并为单一 `CanvasOp::RectBatch`（而非生成 N 个 `RecOp::SolidRect`），内存占用与编译器遍历次数直降一个数量级。
- `line_segments`、`polyline` 以及仅含直线段的简单路径（`MoveTo`/`LineTo`/`Close`）在 `stroke()` 时不再调用 `kurbo::dash` 与 `kurbo::stroke_with`（[canvas/path.rs:417-475](../crates/engine/src/canvas/path.rs#L417-L475)）：
  - 当 CTM 为等比缩放 + 平移/旋转，且 dash 为 0 段或 2 段等周期模式（涵盖所有图表网格线 `[4, 4]`、预算虚线、实时轨迹折线）时，直接映射顶点到画布坐标并生成 `CanvasOp::StrokeSegments`；
  - 仅包含贝塞尔曲线、复杂非对称多段虚线或强非均匀缩放时，继续走原有单路径 `kurbo::stroke` → `CanvasOp::Fill` 兜底，不引入第二套并存开关。

### 2.2 主 Pass 解析 Instanced 描边管线（`stroke.wgsl`）

在 `crates/raster` 中新增主 Pass 专用的轻量解析描边管线（`PipelineKind::Stroke`），作为直线/折线/虚线描边的**唯一主力渲染路径**：

- **Instance 数据结构（64B 对齐，直接复用主 Pass `ViewUniform` 与 `Clip`）**：
  ```rust
  #[repr(C)]
  #[derive(Clone, Copy, Pod, Zeroable)]
  pub struct StrokeInstance {
      pub p0: [f32; 2],        // 线段起点（画布逻辑坐标）
      pub p1: [f32; 2],        // 线段终点
      pub half_width: f32,     // 半线宽
      pub arc_offset: f32,     // 折线累积弧长起点（用于虚线连续）
      pub dash_period: f32,    // on + off，0 表示实线
      pub dash_on: f32,        // 实线段长度
      pub miter_prev: [f32; 2],// 半透明折线斜接前向切线（不透明可忽略）
      pub miter_next: [f32; 2],// 半透明折线斜接后向切线
      pub color: u32,          // 预乘 RGBA8（或扩展指向 PaintExtra 索引）
      pub flags: u32,          // cap (2b) | join (2b) | alpha_mode (1b) | clip_id (27b)
      pub _pad: [u32; 2],
  }
  ```
- **着色器算法要点**：
  1. **顶点外扩**：沿线段方向 $\hat{t}$ 与法向 $\hat{n}$ 外扩 `half_width + 0.75 / scale`（留出 1 物理像素解析 AA 边缘），生成局部坐标系 `(along, perp)`。
  2. **胶囊 SDF 与端点解析**：计算垂直距离 `abs(perp) - half_width` 与两端超界距离（`Butt` 硬切 `along` 边界，`Square` 外延 `half_width`，`Round` 计算端点欧氏圆距），统一通过 `clamp(0.5 - dist * scale, 0.0, 1.0)` 得到亚像素级 AA 覆盖率。
  3. **Shader 内解析虚线**：根据总弧长 `s = arc_offset + along`，通过 `phase = fract((s + dash_offset) / dash_period) * dash_period` 求到实线/间隙边界的精确像素距离并混合 AA 覆盖率，彻底消灭 CPU 生成几百个虚线碎矩形的开销。
  4. **折线 Join 处理**：不透明折线在端点用 `Round` / `Bevel` Cap 自然无缝衔接；半透明折线利用相邻段切线构建斜接半平面裁剪，防止关节处像素双重叠加发亮。
  5. **原生继承 4 层 Analytic Rounded Clip**：复用 `ui.wgsl` 相同的 `Clip` 解析裁剪逻辑，彻底解决“Canvas 只要置于圆角容器中就被迫退回 4× MSAA 离屏 Pass”的痛点。

### 2.3 通用复杂矢量路径（SVG 图标/填充）与 Canvas 文本合批

对贝塞尔封闭填充、图标等无法直接走解析线段的通用路径：
1. **激活 `CanvasOp::Vector.asset` 局部网格缓存**：
   - 在 `crates/raster` 增加有界 LRU **`PathMeshCache`**（例如上限 1024 项 / 16 MB），以 `(asset_hash, fill_rule, tolerance_bucket)` 为键，存储局部坐标系下的 `Tessellation`（以及对应小型 GPU 切片）；
   - 绘制 `CanvasOp::Vector { asset, transform, .. }` 时查表命中后仅通过 `ViewUniform` 传入 `transform`，同一个 SVG 图标出现上百次只三角化 1 次、上传 1 次。
2. **复用 `FillTessellator` 与编译期 Fringe**：
   - [compiler/path.rs:32](../crates/raster/src/compiler/path.rs#L32) 通过 `thread_local! { RefCell<FillTessellator> }` 复用 Lyon 内部活性边表内存；
   - 将 [compositor/canvas.rs:39-46](../crates/raster/src/compositor/canvas.rs#L39-L46) 每帧 encode 时在 CPU 执行的 `fringe::mesh()`（含 O(N²) 自相交校验）前移至 `compiler/path.rs` 编译期按 `scale` 桶缓存，encode 阶段直接消费预计算好的 `Tessellation`。
3. **`meshes_msaa()` 多路径合批**：
   - 修复 [compositor/canvas.rs:161-177](../crates/raster/src/compositor/canvas.rs#L161-L177) 的逐 mesh 绑定方式：同一次 MSAA Pass 内相邻相同混合模式的 mesh 共用合并的 `PaintExtra` 缓冲数组（顶点携带 `paint_index: u32`），合并 `draw_indexed` 调用次数。
4. **Canvas 平移文本合批**：
   - 在 [compiler/canvas.rs:196-231](../crates/raster/src/compiler/canvas.rs#L196-L231) `canvas_text` 中，当 `compress == 1.0` 且 `ctm` 仅为纯平移 `[1.0, 0.0, 0.0, 1.0, tx, ty]` 时，直接将 `(tx, ty)` 叠加到字形位置而不压入 `ScopeStack`，使同一图表的上百个坐标轴/火焰图文本标签直接合并为 **1 个 `Draw::Glyphs` 批次**。

---

## 3. 模块二：Encode 阶段 CPU 瘦身与数据驻留

目标：**消除未变更 UI 子树在每一帧的重复遍历、重复内存拷贝与零散堆分配，将稳态及局部刷新帧的 `encode_ms` 压低 50%–70%。**

### 3.1 `CompiledPicture` 静态顶点 GPU 驻留化

借鉴 [batch.rs:213-221](../crates/raster/src/batch.rs#L213-L221) 中已验证的 `MeshBuffer::Streamed -> Resident` 两帧晋升模式，将同一机制推广到 UI 与柱状图占比最大的静态 `RectRun`（以及静态只读 `Glyph` 切片）：

- **编译期预打包**：当 `RectRun` 的所有 `Paint` 均为纯色（`paints.is_empty()`）或仅依赖静态内置 `PaintExtra` 索引时，在 `CompiledPicture` 编译阶段即预布局好与 GPU 对齐的 `Box<[RectVertex]>`。
- **两帧晋升与零重拷直通**：
  - 第 1 帧走现有 `FrameArena` 流式上传（防止一次性过渡动画元素浪费显存）；
  - 当同一 `CompiledPicture` 被连续复用 ≥ 2 帧（`picture_reused` 命中）且顶点总大小 ≥ 阈值（例如 `>= 1024 B`）时，一次性将其静态 `RectVertex`（与可选 `PaintExtra`）提交到按块管理的 GPU **Resident Buffer Pool**；
  - 后续帧在 [compositor/draw.rs:218-277](../crates/raster/src/compositor/draw.rs#L218-L277) 遇到驻留 `RectRun` 时，**跳过逐顶点循环、跳过 CPU Scratch `Vec` 拷贝、跳过 `FrameArena` Slab 与 `StagingBelt` 搬运**，直接发出 1 条引用驻留 `VertexSlice` 的绘制指令。

### 3.2 热路径零分配与去重清单

| 热点位置 | 当前问题 | 优化改造方案 |
|---|---|---|
| [compositor/draw.rs:227,300,408](../crates/raster/src/compositor/draw.rs#L227) & [compositor.rs:813](../crates/raster/src/compositor.rs#L813) | 每次调用分配并销毁临时 `Vec` | 在 `Compositor` 上持有持久化的 `rect_scratch`、`glyph_scratch`、`image_scratch`、`paint_scratch` 与 `occluded_scratch`，帧内 `clear()` 复用容量 |
| [draw_list.rs:44-47](../crates/raster/src/compositor/draw_list.rs#L44-L47) | `IndexSet` 使用默认 SipHash；每次 `instanced()` 先克隆 `BindGroup` 再哈希 | 替换为 `rustc_hash::FxIndexSet`；增加单槽 `last_bindings` 快速短路，连续同状态 0 次哈希、0 次 `BindGroup::clone()` |
| [arena.rs:498-508](../crates/raster/src/arena.rs#L498-L508) | `FrameArena::view` 仅 1 槽 `last_view` | 升级为帧内 32 槽开放寻址缓存表；Rect → Stroke → Text 交替时命中同一 `view_offset`，减少 256B Uniform 写入并保住 `DynamicGroup` 合批 |
| [clip.rs:197-225](../crates/raster/src/compositor/clip.rs#L197-L225) | 每个 `ScopeState` 深拷贝 `Vec<ClipShape>` | `Clip` 改为 `Arc<Clip>` 共享，仅在真正新增裁剪形状时 `Arc::make_mut` 写时复制 |
| [layers.rs:372-424](../crates/raster/src/compositor/layers.rs#L372-L424) | 逐层遍历兄弟节点检查遮挡并分配 `Vec<LayerId>` | 在构建 `LayerTree` 时标记 `has_opaque_cover` 位；无潜在完全不透明覆盖兄弟时 O(1) 跳过 `occluded_siblings()` |
| [compositor.rs:416-427](../crates/raster/src/compositor.rs#L416-L427) | `flush()` 每帧用 `pool.iter().any(...)` 做 O(M×P) 清理 | 在纹理池驱逐/回收纹理时同步维护事件，消除每帧 O(M×P) 遍历 |
| [output.rs:190](../crates/raster/src/compositor/output.rs#L190) | 每帧新建 `HashMap<Attachment, wgpu::Color>` | 改为 `Compositor` 复用字段或固定栈容量 `SmallVec<[(Attachment, Color); 4]>` |

### 3.3 增量提交放宽、并行阈值修正与管线预热

- **放宽 `submit_layer_delta`（[submission.rs:247-259](../crates/raster/src/submission.rs#L247-L259)）**：将“整树存在 `tracks` 或图内存在图片就整体回退全量提交”的保守条件，收窄为**仅当本次 `delta.inserted_or_changed` 实际修改了引用未上传新图片的图层或变更了 `tracks` 拓扑绑定时才回退**；局部图表 Picture 重绘与悬停提示更新稳定留在增量 `submit_layer_delta` 路径。
- **按复杂度触发并行编译（[prepare.rs:15-16](../crates/raster/src/prepare.rs#L15-L16)）**：除 `rebuilt >= 4 || paths >= 64` 外，增加路径顶点/操作总规模判断（例如 `total_segments >= 256`），使单张含上千点折线的重型 Canvas 也能分发至 Rayon 线程池准备。
- **补全管线预热**：将 `PipelineKind::Stroke`、MSAA `Mesh` 与常用 Canvas 混合状态一并放入启动异步预热列表，将交互首帧的 `synchronous_pipeline_compiles` 降至 0。

---

## 4. 模块三：Layout + Tailwind CSS 协同优化（借鉴 `../nsh` 成熟实践）

对照同源仓库 `../nsh`（`../nsh/crates/nsh-core/src/core/classes.rs`、`../nsh/crates/nsh-core/src/core/layout_tree.rs`、`../nsh/crates/nsh-core/src/tailwind/mod.rs`、`../nsh/crates/nsh-core/src/core/pace.rs`），Impasto 在保持 Solid 细粒度响应式的同时，可直接引入以下四项已验证的优化：

| 优化维度 | Impasto 现状 | `../nsh` 验证方案 | 改造收益 |
|---|---|---|---|
| **Class 解析缓存** | 256 条 / 256 KB；lookup 必分配 `Arc::from`（[classes/mod.rs:175,203](../crates/engine/src/style/classes/mod.rs#L175)） | 4096 条 LRU 缓存（`../nsh/crates/nsh-core/src/tailwind/mod.rs:12-23`） | 扩至 4096 条（~4 MB）；用 `Equivalent<&str>` 实现零分配查询；对 `bundler` 编译产物直接指针匹配 |
| **Tailwind 解析结果缓存** | 无会话级展开缓存；每节点重复构造 4 个 `BTreeMap` | `ResolvedClassStyle` 4096 槽 `FxHashMap`（`../nsh/crates/nsh-core/src/core/classes.rs:28-107,1823-1965`） | 相同工具类组合只算 1 次，直接返回 `Rc<taffy::Style>` + `Rc<Presentation>` |
| **`taffy::Style` 共享** | `Node`、`LayoutNode`、`NodeStyle.preset` 持 3 份值拷贝 | `LayoutNode` 存 `Rc<taffy::Style>`，`Rc::ptr_eq` O(1) 短路（`../nsh/.../layout_tree.rs:57-61,409-416`） | 单节点内存大幅缩小；零克隆同步到 Taffy |
| **Style 更新时机** | 每次 JS setter 立即全量级联 [tree/style.rs:398-420](../crates/engine/src/tree/style.rs#L398-L420) | 标脏入队，提交布局前按层一次性批量解析 | 合并同节点同帧多次属性修改；消除多余 `NodeStyle` 克隆 |
| **无几何变化 `mark_paint`** | 文本不变尺寸时仍无条件 `mark_paint()`（[layout.rs:1328](../crates/engine/src/tree/layout.rs#L1328)） | 仅实际变化节点增量标记 | 保留 `retained_layers`，走 `apply_layer_patches` → `submit_layer_delta` |
| **Relayout Boundary** | 仅绝对 `px × px`（[layout_store.rs:338-363](../crates/engine/src/tree/layout_store.rs#L338-L363)） | `sized_by_style` 含 `%`（`../nsh/.../layout_tree.rs:598-615`） | 扩展支持 `%`、`w-full h-[px]`、`flex-1` 与滚动裁剪容器 |
| **写回 & 基线** | `place_boundary` 扫全子树；文本叶必算基线 | `stale` 剪枝写回（`../nsh/.../layout_tree.rs:508-538`）；仅 `AlignItems::Baseline` 算基线 | 消除未变子树回写与冗余基线查询 |

### 4.1 Tailwind 两级缓存与 `Rc<taffy::Style>` 共享闭环

1. **会话级 `ResolvedClassStyle` 缓存**：
   - 利用 `crates/bundler` 已生成并保留的 `StaticClass` 与 `DepMask`（伪类状态、断点、继承属性依赖掩码），在 `Tree` 会话中新增容量 4096 的 `FxHashMap<ResolvedStyleKey, Rc<ResolvedClassStyle>>`：
     - `ResolvedStyleKey` = `(parsed_class_ptr, state_bits & dep_mask, viewport_bucket & dep_mask, env_bits & dep_mask, inherited_hash & dep_mask)`；
     - `ResolvedClassStyle` = `{ layout: Rc<taffy::Style>, presentation: Rc<Presentation>, inherited_out: InheritedStyle, flags: BoxFlags }`。
   - 借助 `dep_mask` 掩码归零，不依赖 `hover:` 或断点的节点在悬停与窗口切换时全量命中缓存。若节点附带少量内联覆写（如 `style={{ height: props.height }}`），仅基于缓存的 `Rc<taffy::Style>` 做一次 `Rc::make_mut` 局部修补，**彻底绕过 `merge_layers` / `layout_map` 的 `BTreeMap` 构造链路**。
2. **紧凑 Property Slot 替代 4× `BTreeMap` + 延迟批量 `flush_styles()`**：
   - 将 [tree/style.rs:398-420](../crates/engine/src/tree/style.rs#L398-L420) 的即时解析改为“只写源状态并把节点加入 `dirty_style_queue`”，在帧管线进入 `layout()` 前按拓扑深度排序统一批处理。
   - 多层源合并使用定长属性位掩码直接覆写到输出结构体，消除 4 个临时 `BTreeMap` 分配。
   - `Node` 与 `LayoutStore` 统一持有同一份 `Rc<taffy::Style>`，写回 `LayoutStore` 时用 `Rc::ptr_eq` O(1) 判断是否需要标记 Taffy 节点脏位。

### 4.2 修复 `layout()` 误清 `retained_layers` 与扩大局部重排边界

1. **P0 修复无几何变化仍 `mark_paint()`（[tree/layout.rs:1322-1328](../crates/engine/src/tree/layout.rs#L1322-L1328)）**：
   - 当前即便是 `same_text_layouts` 全命中的帧（`root_trigger.is_none() && local.is_empty()`），`layout()` 末尾第 1328 行仍无条件调用 `self.mark_paint()`，清空 `retained_layers`（[layout.rs:146](../crates/engine/src/tree/layout.rs#L146)）。
   - 修改为：仅当 `root_trigger.is_some() || !local.is_empty()`（真正存在几何布局变动）或存在尚未标记局部重绘的视觉变更时才执行 `mark_paint()`；单纯命中 `same_text_layouts` 的数字跳变只依赖 `queue_text_measure()` 阶段已标记的 `mark_repaint(id)`（[layout.rs:1349](../crates/engine/src/tree/layout.rs#L1349)），完美保持 `retained_layers` 走 `apply_layer_patches` → `submit_layer_delta` 极速路径。
2. **扩展 `eligible()` 局部重排边界（[layout_store.rs:338-363](../crates/engine/src/tree/layout_store.rs#L338-L363)）**：
   - 引入父约束感知边界（借鉴 `../nsh` `sized_by_style` 与 Flutter `relayoutBoundary`）：只要父级上次布局传入的 `known_dimensions` 两轴均为 `Some(w), Some(h)`（确定尺寸），且当前节点满足以下之一即可成为重排边界：
     - 显式 `px` 或 `%` 宽高（覆盖 `devtools-desktop` 所有 `width: "100%", height: props.height` 图表框）；
     - `flex-grow > 0` 且 `flex-basis` 确定、无内容最小尺寸撑大反馈（覆盖 `flex-1` 分栏、主视图区）；
     - `overflow: hidden | clip | scroll` 且外部尺寸确定。
   - 保持现有尺寸变动自动回退升级父/根重排的安全保护，零布局正确性风险。
3. **写回 `stale` 剪枝、按需基线与文本测量减负**：
   - 在 `LayoutStore` 中维护子树 `stale` 标记，`place_boundary()` 跳过 `!stale` 子树，避免整树 O(N) 回写；
   - 仅当父容器 `align_items == Baseline` 或子节点 `align_self == Baseline` 时计算基线；
   - 将 [shaper.rs:205](../crates/raster/src/shaper.rs#L205) 的 `"Sans".to_owned()` 改为静态引用或 `Cow<'static, str>`，减少文本排版期间高频短字符串堆分配；
   - （P2）对于 DevTools `SliceTable` 等超长列表，借鉴 `../nsh/crates/nsh-core/src/core/pace.rs` 对视口外节点引入帧预算分片挂载（Mount Pacing）。

---

## 5. 模块四：无障碍 / 语义树按需订阅与增量更新设计

结合最新排查确认的四点事实（引擎/宿主默认值、全树扫描条件、DevTools 计时边界、各端 Autofill 差异），本模块通过 **“默认关闭 + 平台真按需懒激活 + Autofill 解耦 + 引擎真增量 diff”** 四步彻底消除普通用户的无效开销，同时确保无障碍用户与自动化测试 100% 功能完整。

### 5.1 统一默认关闭，全平台接入真实无障碍需求与懒激活协议

1. **引擎与公共宿主默认值收敛为 `false`**：
   - 将 [crates/embedder/common/src/host.rs:1446](../crates/embedder/common/src/host.rs#L1446) 与 [crates/engine/src/tree/store.rs:89](../crates/engine/src/tree/store.rs#L89) 的默认 `semantics_enabled` 均由 `true` 改为 **`false`**（在 release 与 debug 构建下保持一致，避免普通场景白建语义树；仅显式依赖语义快照的单元测试主动调用 `set_semantics_enabled(true)`）。
2. **macOS 宿主按需激活与动态退订（[crates/embedder/macos](../crates/embedder/macos/src/app.rs)）**：
   - **主动状态监听**：窗口创建/聚焦时查询系统无障碍状态（`NSWorkspace.sharedWorkspace.isVoiceOverEnabled`、`isSwitchControlEnabled` 等），监听 `NSWorkspaceAccessibilityDisplayOptionsDidChangeNotification` 动态派发 `Command::SemanticsEnabled(needed)`。
   - **AppKit AX 入口懒激活（关键兜底）**：对任何在 VoiceOver 未开时依然发起 AX 查询的场景（如 XCUITest、辅助工具、键盘导航工具调用 [app.rs:246-249](../crates/embedder/macos/src/app.rs#L246-L249) `accessibilityChildren`、`accessibilityHitTest:`、`accessibilityFocusedUIElement` 等）：
     - 若宿主此时 `semantics_demand == false`，立即置为活跃态并向 UI 线程派发 `Command::SemanticsEnabled(true)` 同时请求刷新首帧语义快照；
     - 维护一个懒激活保活计时（如连续 N 秒无任意 AppKit `accessibility*` 访问且系统 VoiceOver/SwitchControl 均关闭时，自动回落并发送 `Command::SemanticsEnabled(false)` 释放 `semantics_cache` 与 `A11yHost.elements`），做到“系统要查时秒级响应，无人查时彻底零开销”。
3. **iOS 宿主取消无条件硬编码开启（[ImpastoHost.swift:390](../crates/embedder/ios/host/ImpastoHost.swift#L390)）**：
   - 移除 `impasto_ios_semantics_enabled(handle, true, true)` 硬编码；
   - 将 `enabled` 绑定到 `UIAccessibility.isVoiceOverRunning || UIAccessibility.isSwitchControlRunning || UIAccessibility.isAssistiveTouchRunning`，监听 `UIAccessibility.voiceOverStatusDidChangeNotification` 等通知动态更新，同时在 [ImpastoAccessibility.swift](../crates/embedder/ios/host/ImpastoAccessibility.swift) 与 `UIView` AX 查询入口保留同样的懒激活兜底；
   - `autofill` 标志改为仅基于焦点输入框是否存在或文本输入会话需要按需启用，且不再连带开启全树语义。
4. **Android 宿主保持动态订阅（[ImpastoView.kt:153-164](../crates/embedder/android/host/src/main/kotlin/dev/impasto/host/ImpastoView.kt#L153-L164)）**：
   - 维持现有 `AccessibilityManager.isEnabled` 订阅逻辑；依托下一节（5.2）引擎侧 Autofill 解耦，彻底解决“因 Android 系统开启 Autofill 服务而被迫构建全树语义节点”的问题。

### 5.2 引擎层彻底解耦 Autofill 与完整语义树

当前 [crates/engine/src/tree/semantics.rs:309-311](../crates/engine/src/tree/semantics.rs#L309-L311) 只有单一布尔条件 `publish_semantics() = semantics_enabled || (autofill_enabled && !autofill_nodes.is_empty())`，并在 [semantics.rs:356-363](../crates/engine/src/tree/semantics.rs#L356-L363) 滚动时一旦发现缓存含 autofill 节点就退回全树扫描。

**改进方案**：将语义发布模式拆分枚举 `SemanticsPublishMode`：

```rust
enum SemanticsPublishMode {
    Disabled,     // !semantics_enabled && !(autofill_enabled && !autofill_nodes.is_empty())
    AutofillOnly, // !semantics_enabled && autofill_enabled && !autofill_nodes.is_empty()
    Full,         // semantics_enabled == true
}
```

- **`Disabled` 模式**：`semantics_patch()` 直接 O(1) 返回 `None`（若先前有缓存则仅清空一次并 emit Remove），`mark_semantics_chain()` 直接短路返回。
- **`AutofillOnly` 模式**：
  - 仅收集 `root` 与 `self.autofill_nodes` 集合内的极少数节点（通常仅登录/表单页的 1–5 个输入框），复杂度为 **$O(|\text{autofill\_nodes}| \times \text{depth})$** 而非整树 $O(N)$；
  - 节点内只需填充 `id`、`parent: Some(root)`、`rect`、`flags (EDITABLE/PASSWORD/DISABLED)`、`autofill` 提示与值，**跳过其余所有普通视图/文本/图表的坐标计算、字符串拼接和整树 diff**；
  - 滚动触发时（[semantics.rs:356-363](../crates/engine/src/tree/semantics.rs#L356-L363)），仅重算受影响的滚动容器与这几个 `autofill_nodes` 的新 `rect` 并产出最小 `Upsert`，绝不调用 `semantics_full_patch(root)`。

### 5.3 引擎 `semantics_patch()` 真增量收集与零分配 Diff（`Full` 模式下提速）

当系统确实开启了 VoiceOver / TalkBack / AX 自动化（处于 `Full` 模式）时，针对目前“局部变更扫整树 + 干净节点仍重算快照 + 全表克隆写回”的问题做以下彻底改造：

1. **拆分全树布局与局部语义脏源，终止无效整树扫描**：
   - 将单一条件 `self.layout_passes != self.semantics_layout_seen` 拆分为：
     - `semantics_root_layout_seen != self.root_layouts`：仅在真正发生全树 `root_layouts` 时，全树重算语义节点几何位置；
     - **局部布局边界集合 `semantics_dirty_subtrees: Vec<NodeId>`**：当局部子树执行 local relayout 时，只将该边界节点压入局部脏队列，在 `semantics_patch()` 中仅更新受影响子树的语义节点与几何坐标；
     - **文本修改局部标脏（[text.rs:96,169](../crates/engine/src/tree/text.rs#L96)）**：当文本内容变化时，若 `publish_semantics() == Disabled` 直接返回；若为 `Full`，仅将该文本节点及**最近的可点击聚合祖先（`node.is_pointer()` 且无显式 `hint.label` 的按钮/链接）** 标记为 `SEMANTICS_DIRTY` 并入局部脏队列，**不再将全局 `semantics_full` 置为 `true` 扫描整树**！
2. **干净节点 O(1) 快速跳过，彻底避免多余 `semantics_snapshot()` 与字符串/Vec 拷贝**：
   - 重构 [semantics.rs:456-521](../crates/engine/src/tree/semantics.rs#L456-L521) 的收集/刷新逻辑：
     - 若节点既非 `SEMANTICS_DIRTY`、也不在局部/全局几何变更范围内（且缓存中已有条目），直接沿用缓存中的节点数据并检查顺序，**绝对不调用 `semantics_snapshot()`、不复制 `text`/`label`/`value`/`description` 字符串、不分配 `children: Vec<NodeId>`**；
     - 需要遍历子树计算矩形时，在递归参数中**自顶向下累加 `(origin_x, origin_y)` 与当前 `clip_rect`**，把每个节点 O(depth) 回溯祖先的 `layout_point()` + `visible_scene_rect()` 降为 **O(1)**；
     - 重写 `descendant_text(id)`，仅轻量沿子节点读取文本 `node.text().utf8` 拼接，消除递归全量调用 `semantics_snapshot()` 的冗余构建。
3. **去重 Diff 零克隆**：
   - 将 `semantics_cache` 从默认 SipHash `HashMap` 换为 `FxHashMap`，并在缓存条目附带 `seen_gen: u64` 代际号；
   - 收集与增量刷新时原地更新或比较：仅当节点属性确实与缓存不一致时，才克隆构造 1 个 `SemanticsOp::Upsert` 并写回缓存；若所有脏节点最终计算结果与缓存完全一致（如不可见或值回滚），不创建 `live: HashSet`、不做 `stale` 遍历、不重插整张缓存表，直接零分配返回 `None`。

### 5.4 DevTools 遥测指标口径清晰拆解

针对 DevTools 图表上 `Semantics` 统计边界带来的理解偏差，在 [player/mod.rs:1247-1259](../crates/engine/src/js/player/mod.rs#L1247-L1259) 与 [ui_frame.rs:767-776](../crates/embedder/common/src/host/ui_frame.rs#L767-L776) 建议做两项透明化改造：
1. 将引擎内 `tree.semantics_patch()` 与 `tree.platform_views()` 拆开计时（各自记录 `semantics_ms` 与 `platform_views_ms`），同时把宿主 `accessibility` span 的 `Projection::apply` + `A11yHost::apply` 耗时作为独立可观测字段上报；
2. 在单帧遥测中附加当前模式标记（`semantics_mode`: `Off | AutofillOnly | Full` 及 `semantics_nodes` 数量），让开发者在分析普通应用或 DevTools 自举样本时能直接区分“引擎语义收集”、“平台投影更新”与“原生视图几何放置”三者各自的真实占比。

---

## 6. 模块五：宿主调度与 E2E 延迟收敛

E2E 延迟（[telemetry.rs:89-95](../crates/embedder/common/src/diagnostics/telemetry.rs#L89-L95)）涵盖 VSync 唤醒 → UI 计算 → Raster 排队 → Prepare/Encode → Acquire → Flush/Submit/Present 全流程。配合前三个模块压低单级 CPU 耗时后，还需消除调度层的结构性排队等待：

### 6.1 自适应帧流水线深度与低延迟背压

当前固定 `FramePipeline::DEPTH = 2`（[host.rs:1111](../crates/embedder/common/src/host.rs#L1111)）+ `desired_maximum_frame_latency = 2`（[surface.rs:449-454](../crates/raster/src/surface.rs#L449-L454)）在交互或轻中载帧下容易让第 `N+1` 帧抢先排入队列，平白多出 1 个 VSync（8.3–16.6ms）排队延迟并加剧 Swapchain Drawable 拥堵。

**自适应双态控制策略**：
- **默认低延迟态（`effective_depth = 1`）**：
  - 在指针交互期（hover/drag/wheel）及常规稳态（近 5 帧 `ui_ms + raster_ms < 0.75 * budget_ms`）保持最多 1 帧在途：若上一帧 Raster 尚未完成提交，当前 VSync 仅合并最新输入状态，延迟到上一帧即将完成或下一 VSync 再发射，保证呈现到屏幕上的永远是最新输入，直接将 `queue_ms` 压到接近 0（`p95_e2e_ms` 预计下降 1 个完整 VSync 周期）。
  - 桌面端评估将稳态 `desired_maximum_frame_latency` 收敛至 `1`（或随压力动态调回 `2`）。
- **高吞吐动画态（`effective_depth = 2`）**：
  - 仅当连续 ≥ 3 帧存在持续动画/滚动且 `ui_ms + raster_ms > 0.80 * budget_ms`（需要 UI 与 Raster 双线程交错重叠以保满帧）时自动切换至 `DEPTH = 2`；负载回落 `< 0.70 * budget_ms` 持续 10 帧后自动回归 `DEPTH = 1`。

### 6.2 将 `compositor.flush(gpu)` 前移至 `get_current_texture()` 之前

检视 [surface.rs:190-248](../crates/raster/src/surface.rs#L190-L248) 与 [lib.rs:538-643](../crates/raster/src/lib.rs#L538-L643)：
- 在 `late_acquire = true` 路径下，`prepare_surface_frame()` 已经完成了全部图元录制、字形准备与 Arena 写入，后面的 `prepared.output.finish()` **只回放 `DrawList`，不再产生任何图集或缓冲区写入**。
- 将 `compositor.flush(gpu)`（图集上传、`StagingBelt` CPU→Staging 拷贝、`copy_buffer_to_buffer` prelude 录制）从 `submit_surface_frame()` **前移到 `prepare_surface_frame()` 末尾、调用 `raw.get_current_texture()` 之前**（若 acquire 失败则通过现有 `discard_frame()` 安全放弃 prelude 与 Arena 槽位）。
- 这样一来，`get_current_texture()` 拿回 `CAMetalLayer` Drawable 之后，仅剩极短的 `DeferredRootPass::encode` + `queue.submit` + `present`，大幅缩短 Drawable 持有临界区，显著缓解重帧下的 `acquire_ms` 阻塞尖刺。

### 6.3 macOS `CADisplayLink` 短保活窗口与采样合并

1. **DisplayLink 短冷却保活（[macos/src/vsync.rs:96-107,134-167](../crates/embedder/macos/src/vsync.rs#L96-L107)）**：
   - 将每次 `tick:` 立即 `link.setPaused(true)` 改为维护 `idle_ticks_remaining` 冷却计数（如 **3–5 个 VSync**）：若连续几帧无新帧请求再暂停 DisplayLink。
   - 在连续交互（鼠标悬停移动/滚动）及 `devtools-desktop` 周期采样期间，避免频繁暂停/异步 `on_main` 唤醒引起的主线程派发抖动，并防止 macOS ProMotion（120Hz ↔ 24/60Hz）与 GPU DVFS 反复降频/升频造成的莫名卡顿。
2. **后台定时唤醒与交互帧 VSync 合批**：
   - 对 `devtools-desktop` 的定时遥测更新与用户交互事件在 VSync 边界对齐合并提交，防止 `Wake` 定时触发帧与紧随其后的 `Vsync` 交互帧背靠背挤占流水线。

---

## 7. 分阶段落地路线图与量化验收矩阵

为保证工程可控、每步均可独立验收且无回归风险，按 **M1 → M4** 四个阶段依次落地：

| 阶段 | 核心改动项 | 主要改动文件 | 量化验收目标 & 验证命令 |
|---|---|---|---|
| **M1：高确定性止血**<br>（低风险最高 ROI） | 1. 引擎与公共宿主默认 `semantics_enabled = false`，实现 macOS/iOS 按需探测 + AX 懒激活兜底<br>2. 修复 `layout.rs:1328` 无几何变化误调 `mark_paint()`<br>3. `ClassCache` 扩至 4096 + `&str` 零分配 lookup + `ResolvedClassStyle` 缓存 + `Rc<taffy::Style>` 共享<br>4. Encode 热点去分配（Scratch 复用、`DrawList` FxIndexSet + 单槽短路、`ViewUniform` 32 槽去重、`flush()` O(1) 缓存清理）<br>5. `compositor.flush()` 前置至 `get_current_texture()` 之前 + macOS `CADisplayLink` 短保活窗口 | [store.rs](../crates/engine/src/tree/store.rs)<br>[host.rs](../crates/embedder/common/src/host.rs)<br>[app.rs](../crates/embedder/macos/src/app.rs)<br>[ImpastoHost.swift](../crates/embedder/ios/host/ImpastoHost.swift)<br>[layout.rs](../crates/engine/src/tree/layout.rs)<br>[classes/mod.rs](../crates/engine/src/style/classes/mod.rs)<br>[compositor.rs](../crates/raster/src/compositor.rs)<br>[surface.rs](../crates/raster/src/surface.rs)<br>[vsync.rs](../crates/embedder/macos/src/vsync.rs) | • 常规关闭 VoiceOver 场景：`semantics_ms ≈ 0`<br>• 等宽数字刷新 100% 命中 `submit_layer_delta`（`picture_rebuilt` 降至个位数）<br>• Tailwind 列表初次解析耗时下降 **≥ 50%**<br>• `encode_ms` P95 下降 **25%–40%**，`acquire_ms` 尖刺明显收敛<br>• 门禁：`just check`、`cargo fmt --all -- --check`、`cargo test -p raster`、`cargo clippy -p embedder-macos --all-targets -- -D warnings`、`cargo test -p embedder-macos` |
| **M2：Canvas 2D 图表主力路径升级** | 1. 新增 `CanvasOp::RectBatch` 与 `CanvasOp::StrokeSegments`<br>2. 新增主 Pass 解析 Instanced 描边/虚线管线 `stroke.wgsl`（原生支持 4 层圆角裁剪）<br>3. 激活 `Vector.asset` 的 `PathMeshCache` + 复用 `FillTessellator` + 编译期 Fringe 缓存 + `meshes_msaa()` 批合并<br>4. Canvas 平移文本合批 + 管线预热补全 | [scene/canvas.rs](../crates/engine/src/scene/canvas.rs)<br>[canvas/record.rs](../crates/engine/src/canvas/record.rs)<br>[compiler/canvas.rs](../crates/raster/src/compiler/canvas.rs)<br>[compiler/path.rs](../crates/raster/src/compiler/path.rs)<br>[compositor/canvas.rs](../crates/raster/src/compositor/canvas.rs)<br>[pipelines/descriptor.rs](../crates/raster/src/pipelines/descriptor.rs) | • `devtools-desktop` 图表/折线/虚线网格场景下：**`CanvasMsaa` 离屏 Pass 数接近归零**<br>• 复杂图表帧 `picture_prepare_ms + encode_ms` 下降 **≥ 60%**<br>• `synchronous_pipeline_compiles == 0`<br>• `just host` + `IMPASTO_DUMP` 像素级无视觉回归 |
| **M3：数据驻留、真增量语义与增量布局闭环** | 1. 静态复用 `CompiledPicture` `RectRun` 两帧晋升 GPU Resident Buffer<br>2. 同帧延迟批处理 `flush_styles()` + 紧凑 Slot 替代 4× `BTreeMap`<br>3. 扩展 `eligible()` 重排边界（`%`、`w-full h-[px]`、`flex-1`、滚动容器）+ `stale` 写回剪枝 + 按需基线 + 去 `"Sans".to_owned()`<br>4. 引擎 `AutofillOnly` 与 `Full` 解耦 + `semantics_patch()` 局部脏子树真增量收集与零分配 diff<br>5. 放宽 `submit_layer_delta` + 按复杂度触发 Rayon 并行编译 | [batch.rs](../crates/raster/src/batch.rs)<br>[draw.rs](../crates/raster/src/compositor/draw.rs)<br>[submission.rs](../crates/raster/src/submission.rs)<br>[prepare.rs](../crates/raster/src/prepare.rs)<br>[tree/style.rs](../crates/engine/src/tree/style.rs)<br>[layout_store.rs](../crates/engine/src/tree/layout_store.rs)<br>[semantics.rs](../crates/engine/src/tree/semantics.rs)<br>[shaper.rs](../crates/raster/src/shaper.rs) | • 悬停/十字线帧顶点上传字节数下降 **≥ 70%**<br>• 局部文案/tooltip 更新不再触发 `root_layouts`，`layout_ms` P95 下降 **≥ 50%**<br>• 开启 VoiceOver 场景下局部修改 `semantics_ms` 降为 **O(局部子树)**，无实际差异返回 `None` 零字符串复制<br>• Android/iOS Autofill 场景滚动零整树扫描；运行 `just ios-build-check` 与 `just android-build-check` |
| **M4：自适应低延迟调度与大场景打磨** | 1. `FramePipeline` 自适应 `DEPTH = 1 / 2` 与低延迟 `desired_maximum_frame_latency` 切换<br>2. DevTools `Semantics` / `PlatformViews` / `Accessibility` 遥测口径拆解与可视化<br>3. 后台采样与交互事件 VSync 合批 + 长列表视口外 Mount Pacing | [host.rs](../crates/embedder/common/src/host.rs)<br>[ui_frame.rs](../crates/embedder/common/src/host/ui_frame.rs)<br>[player/mod.rs](../crates/engine/src/js/player/mod.rs)<br>[devtools-desktop](../examples/devtools-desktop/src/charts/InteractiveCanvas.tsx) | • `devtools-desktop` 持续交互与实时录制场景：**`p95_e2e_ms` 下降 ≥ 1 个 VSync 周期（6–16 ms）**，Hitch 帧率显著降低<br>• VoiceOver / TalkBack / Autofill 平台自动化与真机端到端验收全部通过 |

---

## 8. 刻意规避的反模式（工程风险红线）

1. **不做全 Compute Shader 光栅化重写（Vello 路线）**：在 wgpu 跨 Metal / Vulkan / GLES 的桌面与移动端矩阵上，Compute 管线依赖大量存储纹理、原子操作与间接调度，驱动兼容性与调试复杂度极高；对 UI 矩形/文字 + 图表折线/柱状图混合负载，**主 Pass 解析 Instanced 描边 + 路径资产缓存**即可低风险追平甚至超越通用途径吞吐。
2. **不留多套并存渲染后端或环境变量开关**：新增的解析 Instanced 描边直接收口为线性/折线描边唯一主力路径，避免双路径组合回归问题。
3. **不引入空间重排器、Early-Z 深度拆批或 `wgpu::RenderBundle`**：与半透明 UI 叠层及动态局部裁剪冲突，且增加编码端失效管理成本。
4. **不堆叠多层帧间离屏纹理缓存**：优先依赖主 Pass 直出与静态顶点 GPU 驻留，避免高显存占用与缩放重采样失真。
5. **不以静默裁掉无障碍功能换取性能**：默认关闭必须配齐 AppKit / UIKit AX 入口**懒激活**与系统通知动态监听，并补充 macOS/iOS/Android 真机及单测验证 VoiceOver / TalkBack / Autofill 在按需唤醒后的首帧可达性与操作完整性。
