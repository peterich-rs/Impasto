# `VirtualList` 样式二次解析修复与 `raster` L1/L2 五大热点攻坚设计方案

> **适用范围与前置前提**
> - **适用范围**：[crates/engine/src/tree/style.rs](../crates/engine/src/tree/style.rs)、[packages/solid-ui/src/toolchain.test.tsx](../packages/solid-ui/src/toolchain.test.tsx)、[crates/raster](../crates/raster/src/lib.rs)（`arena.rs`、`compositor.rs`、`compositor/*`、`compiler.rs`、`compiler/*`、`pipelines/mod.rs`、`atlas/rasterize.rs`、`submission.rs`、`tests/harness/*`）以及 [tools/raster-bench-budgets.json](../tools/raster-bench-budgets.json)。
> - **前置基线文档**：[AGENTS.md](../AGENTS.md) · [L0–L2 视觉回归与极限压测方案](raster-l0-l2-test-and-benchmark-plan.md) · [下一阶段渲染、布局、无障碍与低延迟全链路优化方案](rendering-layout-and-latency-optimization-plan.md) · [wgpu 渲染管线](wgpu-rendering-pipeline.md)。
> - **架构红线**（来自 [AGENTS.md](../AGENTS.md)）：
>   1. **一类图元只留 1 条主力路径**：绝不为单个压测用例添加特化渲染旁路或新增环境变量开关；所有优化必须落在通用主力路径上。
>   2. **保持四阶段极简主干**：`Prepare → Collect → Encode → Host Scheduling`，不引入 Early-Z 拆批、空间重排器或驻留 `RenderBundle`。
>   3. **工程规范**：严守 `just boundaries`、生产代码零 `unsafe` / `unwrap()` / `expect()`、`RUSTFLAGS="-D warnings"` 与 `cargo fmt --all -- --check` 零告警；每次优化后先过 L0 视觉回归，再同步收紧 [tools/raster-bench-budgets.json](../tools/raster-bench-budgets.json)。

---

## 实现与验收

`VirtualList` 继续使用 157 次样式解析上限。延迟写入同步校验来源、样式表面和依赖环境的值。普通写入在父子顺序的 flush 中解析一次，隐藏态变化立即刷新。

Metal 发布构建使用 Apple M2 Max 跑了三轮 1x L1/L2，并用启用 GPU 时间戳的一轮复核。下表记录预算暖机区间后的最高计数。历史基线来自改造前保存的同机报告。预算按[门禁文件](../tools/raster-bench-budgets.json)生效。

| 场景 | 验收结果 |
|---|---|
| `view_uniform_thrash_64_transforms` | 192 draws，暖帧零遮罩 Pass、Buffer、BindGroup 和同步管线创建 |
| `compositor_tracks_64_concurrent`、`mega_state_interleave_breaker` | 暖帧零 Buffer、BindGroup 和同步管线创建 |
| `attachment_pool_size_churn` | BindGroup 暖帧峰值 20，门禁上限 24 |
| `mega_vector_map_cad` | 离屏峰值 30 MiB，暖帧最多 1 个 Buffer |
| `canvas_vector_asset_instancing_1000`、`canvas_500_paths` | 分别为 9 draws 和 5 个 MSAA Pass |
| `mega_superapp_feed_scroll` | 3 个主 Pass，暖帧零 Buffer，BindGroup 峰值 6 |
| `mega_ide_devtools_frame` | 222 draws，门禁上限 224 |
| `mega_atlas_and_memory_thrash`、`glyph_budget_backpressure_burst` | 分别通过 12,000 和 10,000 次编码线程分配预算 |

旋转圆角遮罩以带 1px gutter 的图集瓦片写入 R8Unorm。路径和多形状交集保留自己的 MSAA 与合并规则。已提交的静态遮罩可跨帧复用，并与其他池化纹理共享 64 MiB 保留上限。纯平移只在叶子作用域折叠，编译器每 64 条命令保留一个剔除边界。字形定位和渐变坐标仍按折叠前的变换计算。

分配探针保留完整编码与提交计数，并单独标记 wgpu 命令录制和提交的线程分配。区间外计数还包括资源创建等未标记的调用。

## 1. 基线诊断总览与目标矩阵

当前 L0–L2 体系已在 Metal（99 项）与 Ubuntu `lavapipe`（96 项）通过，同时精确暴露了 **1 个阻断 `just check` 的引擎样式预算 Bug** 与 **`crates/raster` 五大结构性热点**：

| 序号 | 攻坚目标 | 当前实测基线 | 精准根因定位 | 拟改方案（Wave） | 期望收紧目标 |
|---|---|---|---|---|---|
| **W0** | **`VirtualList` 样式解析预算超标**（`just check` 阻断项） | `styleResolves = 179`（预算上限 `157`）[toolchain.test.tsx](../packages/solid-ui/src/toolchain.test.tsx#L176-L205) | [style.rs#L542-L567](../crates/engine/src/tree/style.rs#L542-L567) `update_sources()` 先调用 `prepare_style()` 计数并算完，在 `defer_style_writes` 生效时却直接丢弃入队，`flush_one()` 重算第二遍 | **Wave 0**：延迟写入时免提前 `prepare_style()`，或暂存 `pending_prepared` | `styleResolves <= 157`（实测降回与延迟开启前等价或更低），`just check` 全绿 |
| **W1** | **稳态帧新建 `BindGroup` / `Buffer` / 同步管线编译** | • `view_uniform_thrash_64_transforms`: `bind_groups <= 140`<br>• `compositor_tracks_64_concurrent`: `bind_groups <= 100`, `buffers <= 4`, `sync_compile <= 1`<br>• `mega_state_interleave_breaker`: `bind_groups <= 40`, `buffers <= 2`<br>• `attachment_pool_size_churn`: `bind_groups <= 37` | 1. `stops` 缺帧内去重且 `STOPS_BYTES=8KB` 爆 Slab，`VIEW_CACHE_SLOTS=32` 溢出且 `uniforms` 64KB 合并清空全局 `groups`<br>2. `AttachmentPool` 64px 精确匹配 + `POOL_LIMIT=48` 频繁驱逐触发 `pool_changed`<br>3. 63 个旋转圆角裁剪建 63 张独立 `R8Unorm` 纹理<br>4. Headless 未触发后台预热且缺 `R8Unorm` / `TextUnclipped` / `ComputeBlur` | **Wave 1**：`stops` 帧内去重 + 扩 `VIEW_CACHE_SLOTS=256`；`AttachmentPool` 几何阶梯桶 + Best-Fit 复用；零着色器改动 `MaskAtlas`；补齐管线预热 | 上述场景稳态 `buffers_created == 0`、`bind_groups_created == 0`、`synchronous_pipeline_compiles == 0` |
| **W2** | **`mega_vector_map_cad` 112 MB 峰值 & `canvas_vector_asset_instancing_1000` 2344 Draws** | • `mega_vector_map_cad`: `offscreen_peak <= 112 MB`, `buffers <= 24`<br>• `canvas_vector_asset_instancing_1000`: `draws <= 2344`, `msaa <= 2`<br>• `canvas_500_paths`: `msaa <= 26` | 1. `Vector` 每个实例 push/pop 独立 `Scope` 打断 `draw_mesh_runs`<br>2. 800 个稀疏多边形合并 bbox `2560×1600` 撑爆 `CanvasAtlas`，退回全屏 82MB 4× MSAA（`> POOL_BYTES 64MB`）<br>3. 相机平滑缩放每帧触发 `CompiledPicture` 全量重编建新 `Buffer` | **Wave 2**：`Vector` 移除逐实例 `Scope`；超大稀疏合批分片进入 `CanvasAtlas` 严禁退回全屏 `65MB` 4× MSAA；缩放容差桶复用缓冲 | `mega_vector_map_cad` `offscreen_peak_bytes <= 24–32 MB`、`buffers_created <= 4`；`vector_asset_1000` `draws` 降幅 **> 85%** |
| **W3** | **`mega_superapp_feed_scroll` 主 Pass 切分 & `mega_ide_devtools_frame` Draw 数** | • `mega_superapp_feed_scroll`: `main_passes <= 8`<br>• `mega_ide_devtools_frame`: `draws <= 640`（smoke `170`） | 1. 互不相交的 `BackdropMaterial` / `Multiply` `snapshot(main, area)` 无条件调用 `finish(&main)` 撕裂主 Pass<br>2. 300+ 纯平移 `PushTransform` 各自生成独立 `Scope`，拆碎相邻同字号 `Text` 批次 | **Wave 3**：`main_pass` 追踪 `dirty_rects` 实现 Disjoint `snapshot` 零切分合并；`compiler.rs` 折叠纯平移 `PushTransform`（保留 `scope_blocks` 粒度） | `mega_superapp_feed_scroll` `main_passes` 由 `8 -> <= 3`；`mega_ide_devtools_frame` `draws` 由 `640 -> <= 200` |
| **W4** | **Atlas 光栅化 & 热路径堆分配收敛** | • `mega_atlas_and_memory_thrash`: `encode_allocs <= 24000`<br>• `glyph_budget_backpressure_burst`: `encode_allocs <= 18688`<br>• 稳态热路径含 `fold_opacity`/`clip` 克隆与 `wgpu` 内部开销混计 | 1. `GlyphRasterizer` 每缺 1 字新建 `swash::scale::image::Image` 且对纯灰度字体盲试 `ColorOutline`<br>2. `fold_opacity` 克隆 `Vec`、`clip.rs` / `draw_mesh_runs` 每帧临时 `Vec` + SipHash<br>3. `CountingAllocator` 将 Impasto 自有分配与 `wgpu` 底层编码混在同一个计数内 | **Wave 4**：`GlyphRasterizer` 复写 `scratch` + `has_color` 缓存；热路径零克隆与 `SmallVec`/`FxHashMap`；探针拆出 `collect_allocs` vs `wgpu_encode_allocs` | `mega_atlas` / `glyph_burst` 分配大幅下降；`collect_allocs` 稳态逼近 `0` |

---

## 2. 任务一（Wave 0）：修复 `VirtualList` 样式二次解析，让 `just check` 全绿

### 2.1 根因链路精确还原

1. 失败断言位于 [packages/solid-ui/src/toolchain.test.tsx#L176-L205](../packages/solid-ui/src/toolchain.test.tsx#L176-L205)：`VirtualList` 挂载预算 `styleResolves: 157`，实测 `179`。
2. 计数递增位置在 [crates/engine/src/tree/style.rs#L909](../crates/engine/src/tree/style.rs#L909) 的 `Tree::prepare_style()`。
3. 重复计数发生于 [crates/engine/src/tree/style.rs#L542-L567](../crates/engine/src/tree/style.rs#L542-L567) 的 `Tree::update_sources()`：
   - 第 551 行先调用 `let prepared = self.prepare_style(id, &next, &env)?;`（**第一次 `style_resolves += 1`**）；
   - 第 554–555 行判定 `let defer = self.defer_style_writes && !changes_visibility;` 与 `let can_apply = !defer && self.style_queue.is_empty() && !self.style_applying;`；
   - 当帧处于 `defer_style_writes == true`（由 JS 播放器批量挂载节点时打开）且样式不改变 `Display::None` 可见性时，`can_apply == false`；
   - 第 564 行执行 `self.enqueue_style(id);`，同时**把第 551 行刚刚费力算出来的 `prepared` 直接丢弃**；
   - 随后布局前调用 `flush_styles()` → `flush_one(id)`（[style.rs#L1074-L1087](../crates/engine/src/tree/style.rs#L1074-L1087)），再次调用 `self.prepare_style(id, &sources, &env)?`（**第二次 `style_resolves += 1`**）。
4. 对比同文件中已落地免重复解析的 `patch_inline_style()`（[style.rs#L488-L539](../crates/engine/src/tree/style.rs#L488-L539)）：仅当 `keys.contains(&Key::Display)` 才走 `update_sources()`，其余情况只做声明级校验并直接 `self.enqueue_style(id)`。但 `set_compiled_class`、`set_class`、`commit_style_snapshot`、`patch_style`、`clear_style`、`set_style_source_class`、`remove_style_source` 等 7 个入口仍走 `update_sources()`，在 `VirtualList` 挂载 104 个节点时恰好触发 `22` 次节点重复解析（`157` 附近多出 `22` 次 → `179`）。

### 2.2 修复设计：`update_sources()` 严格只解析 1 次

我们需要在保持**“写入即校验（无效样式属性或非法 Surface 立即返回 `Err`）+ 可见性变化即时响应 + 原子回滚不污染 `style_nodes`”**三个契约不变的前提下，彻底消除“先算后丢再重算”。

#### 方案（直接采用延迟轻量校验 + 统一 `flush_styles()` 解析）

在 [crates/engine/src/tree/style.rs](../crates/engine/src/tree/style.rs) 中调整 `update_sources()`：

1. **前置快检是否可能改变隐藏态（O(1) 判定）**：
   - 检查写入后的 `next` 是否包含 `Key::Display` 声明或依赖变化，或者检查 `self.node(id)?.flags.contains(NodeFlags::HIDDEN)`。
   - **更简洁无死角的方式——直接两级分流**：
     - **分支 A（需要立即应用：`!self.defer_style_writes` 或当前队列已需立即同步 `Display::None` 切换）**：维持原逻辑 `prepare_style()` → `apply_prepared()`，**仅解析 1 次**。
     - **分支 B（处于 `self.defer_style_writes == true` 且非立即刷出状态）**：
       1. 在写入闭包 `write(&mut next)` 后，若 `next` 的任何来源层（`component` / `class` / `inline` / `imperative` / `animation` / `extra`）可能含 `Display::None`（或直接看源里是否出现了 `Key::Display`），或者仅做**轻量级写入验证** `validate_deferred_sources(id, kind, &next, &self.style_env)`：
          - 解析 `class_cache.get` 与 `ParsedClass::select_sources`（验证类名合法性，复用 `ResolvedClassCache` 缓存，**不执行 Taffy/Presentation 展开，不递增 `style_resolves`**）；
          - 调用 `reject_surface(id, kind, &next, &class_style)?` 与属性值 `validate()`（保证错误调用在 JS setter 同步抛错，保持原错误契约 100% 不变）；
          - 检查选中样式里 `Display` 声明是否会使 `HIDDEN` 状态翻转：若翻转则转走分支 A 立即生效；
       2. 验证通过后插入 `self.style_nodes.insert(id.index, next)` 并调用 `self.enqueue_style(id)`；
       3. 真正唯一一次 `prepare_style()` 延迟到 `flush_styles()` → `flush_one()` 时按拓扑深度从父到子一次性执行（同节点同一帧内多次写入 `className` / `style` / `patch_style` 还会自然合并成 **1 次**解析！）。

> **为什么不选择在 `NodeStyle` 上挂 `pending_prepared: Option<Prepared>` 缓存？**
> 因为挂载期一个父节点的样式变更（例如颜色/字体继承）发生时，子节点可能在同一个 Tick 内先被写入 `set_compiled_class` 再触发父节点的 `inherited` 传递；若提前算好子节点的 `Prepared` 存起来，等父节点 `flush_one` 后子节点继承失效还要作废重算。**在 `defer_style_writes` 期间推迟 `prepare_style()` 到 `flush_styles()` 按拓扑序执行**，不仅直接修复 `179 -> <= 157` 的重复解析，还能把同帧同节点的多次样式写合并，且彻底避免父节点继承变更引起的子级无效预计算。

### 2.3 边界与正确性核对

- **可见性契约**：若写入包含 `Display::None` 或从 `HIDDEN` 恢复，立即算 `resolved_hidden` 并走立即应用分支，保证与 [style.rs#L552-L554](../crates/engine/src/tree/style.rs#L552-L554) 语义完全一致。
- **错误回滚契约**：`validate_deferred_sources()` 若返回 `Err`，在 `self.style_nodes.insert(id.index, next)` 之前返回，旧槽位完全不受影响；同 [style.rs#L1660-L1782](../crates/engine/src/tree/style.rs#L1660-L1782) 全部单测语义一致。
- **验证命令**：
  - `cargo test -p engine style::tests`
  - `just solid`（验证 `packages/solid-ui/src/toolchain.test.tsx` 含 `VirtualList` `styleResolves <= 157` 全部通过）
  - `just check`（验证全工作区零警告零失败）

---

## 3. 任务二 · Wave 1：稳态 `BindGroup` / `Buffer` / `SyncPipelineCompile` 归零

Wave 1 专攻压测中出现稳态资源持续创建和同步编译的 5 个场景（`view_uniform_thrash_64_transforms`、`compositor_tracks_64_concurrent`、`mega_state_interleave_breaker`、`attachment_pool_size_churn`、`blur_and_mip_matrix`）。

### 3.1 `FrameArena`：`stops` 帧内去重、扩槽 `ViewUniform` 与增大 `uniforms` 初始块

**当前问题（[crates/raster/src/arena.rs](../crates/raster/src/arena.rs)）**：
1. `FrameArena::stops`（`#L784-L794`）每次收到非空梯度 `values` 直接 `self.stops.push(...)`，且 `STOPS_BYTES = 8192`（`#L22,466-469`）。在 `mega_state_interleave_breaker`（[graphics.rs#L218-L280](../crates/raster/src/tests/mega/graphics.rs#L218-L280)）中，250 个相同的 32-stop 渐变每帧反复 push `250 × 1024B = 250KB`，打爆 `8KB` Slab，强制新建 30+ 块 `stops` buffer 与对应 `Globals::Paint` BindGroup；并且 `stops` 多于 1 个 Slab 时 `Pool::reset()` 触发 `consolidate`（`#L99-L112`），`stops` 没有受 `groups.clear()` 保护也会导致每帧重建 `buffers_created`。
2. `VIEW_CACHE_SLOTS = 32`（`#L19`）：64 个 `Transform` 交替帧必然发生开放寻址冲突淘汰（`#L695-L725`），导致 `ViewUniform` 重复写入。
3. `uniforms` 初始块仅 `64 KB`（`#L463`），在多变换 + 多特效帧极易跨出第 2 个 Slab，触发 `Pool::reset()` 合并重建（`uniforms_changed = true`），连带在 `#L492-L498` 清空 `self.groups` 与 `self.effect_value_groups`，并在 [compositor.rs#L447-L450](../crates/raster/src/compositor.rs#L447-L450) 触发 `blur_groups.retain(...)` 丢弃缓存！

**具体改造**：
1. **增加 `stop_entries: FxHashMap<u64, Address>` 帧内去重 + `stops` Slab 升至 `64 KB`**：
   - 将 `STOPS_BYTES` 单页绑定的 `stops` 最小容量保持对齐不变，但允许 `stops` Slab 物理 `Pool` 容量设为 `64 * 1024`（`max_slab = 256 * 1024`，仅当显卡 `max_uniform_buffer_binding_size` 允许时；注意 `Globals::Paint` binding size 仍按单次最大可用 `STOPS_BYTES = 8192` 声明，通过 `has_dynamic_offset` 或保持 `binding` 覆盖整页 `64 KB`——经核对 [pipelines/mod.rs#L215,489](../crates/raster/src/pipelines/mod.rs#L215) 当前 `stops` binding 是 `has_dynamic_offset: true`！因此 `Uniform` binding 支持偏移，或直接在 `FrameArena::stops` 内部先做帧内 `FxHashMap<StopKey, Address>` 去重，`StopKey` 用 `[u32; ...]` 内容哈希 + 长度 + 切片校验，使 250 个相同渐变只占用 `1024 B`！）。
   - 同时将 `stops` `reset()` 的合并状态并入 `groups.clear()` 保护（防止 `stops` 扩容后仍残留旧 BindGroup 引用）。
2. **`VIEW_CACHE_SLOTS` 从 `32` 扩至 `256`（并改用结构化线性/二次探测或 256 槽开放寻址）**：
   - 256 槽约占 `256 × (size_of::<ViewUniform>() + 8) ≈ 68 KB` 常驻数组（零额外堆分配），完全覆盖 64 变换 × 3 管线 = 192 个视图状态，命中率达 100%。
3. **`uniforms` 初始 `block` 从 `64 KB` 扩至 `256 KB`**：
   - 稳态下即使 256 个 `ViewUniform` + 64 个 `ParamsUniform`（`256 × 256B + 64 × 256B = 80 KB`）也稳稳装进单个 Slab，第 1 帧后永不触发 `uniforms` Slab 分裂和 `self.groups.clear()`。
4. **`arena.rs` 内部 `HashMap` 统一切换为 `rustc_hash::FxHashMap` / `FxHashSet`**：
   - 替换 `#L454-L473` 的 `streamed_meshes`、`previous_meshes`、`paint_entries`、`groups`、`effect_value_groups`，消除 SipHash CPU 开销。

### 3.2 `AttachmentPool`：2 的幂次/阶梯几何桶 + Best-Fit 复用 + 容量上调

**当前问题（[crates/raster/src/compositor.rs#L42-L44,1173-1243](../crates/raster/src/compositor.rs#L42-L44) & [passes.rs#L422-L462](../crates/raster/src/compositor/passes.rs#L422-L462)）**：
1. `passes.rs#L430` 按 `next_multiple_of(64)` 对齐尺寸，而 `AttachmentPool::take`（`compositor.rs#L1190-L1195`）要求 `image.size == size` 严格相等。
2. 当 `attachment_pool_size_churn` 或 `compositor_tracks_64_concurrent` 的模糊区域在 `128..384` 间逐帧抖动时，每帧落入不同 64px 桶，池内找不到精确匹配就新建 GPU 纹理；达到 `POOL_LIMIT = 48` 后疯狂驱逐旧纹理，触发 `pool_changed = true`（`compositor.rs#L431`），进而把未变化尺寸纹理上的 `composites` 与 `blur_groups` BindGroup 连坐保留检查，并且**每帧创建 37–100 个新 `MaterialCache` BindGroup**！

**具体改造**：
1. **改用几何阶梯尺寸桶（`bucket_side`）**：
   - 把 `next_multiple_of(64)` 替换为类似 Skia Graphite / Zed 的小步距指数分桶：
     - `<= 64` 对齐到 `64`；
     - `65..=512` 向上取整到**约 1.25×~1.5× 的固定阶梯**（如 `[96, 128, 192, 256, 384, 512]`）；
     - `> 512` 按 `next_multiple_of(256)` 或 `[768, 1024, 1536, 2048, ...]` 对齐（受 `max_texture_2d` 钳位）。
   - 注：`Image` 结构体（`compositor.rs#L153-L164`）原本就已经把物理分配尺寸 `size` 与逻辑有效区 `logical` 分开，并由 `uv_bounds()`（`#L280-L286`）和 `set_viewport` 精确约束采样边界，因此**完全安全支持“大池子装小逻辑图”**！
   - （**重要边界校验**）：对于 `ComputeBlur` / `Blur` 中 `BlurDown` / `Gaussian` 采样，需保证 `blur.wgsl` 边缘采样严格钳位在 `uv_bounds()`（`[0.5/w, 0.5/h, (logical[0]-0.5)/w, (logical[1]-0.5)/h]`）以内，不越界采到物理纹理未清零的右/下冗余像素；核对 `effects.rs#L401-L414` 已有 `uv_bounds`，同时为安全起见在 `Blur` 的 `source` 清空或采用 `logical` 对齐边沿 `1px` 零填充（或只在 `Blur` 中允许适度 `1.25×` 阶梯且清除边界 `1px`）。
2. **Best-Fit 复用兜底**：
   - `AttachmentPool::take(wanted_size, format, samples, usage)` 先找精确匹配桶；若无精确匹配，再找满足 `image.size[0] >= wanted[0] && image.size[1] >= wanted[1]` 且冗余面积比 `<= 2.0×` 的最小纹理（Best-Fit），彻底消灭连续抖动尺寸时的反复分配。
3. **`POOL_LIMIT` 从 `48` 提升至 `96`（维持 `POOL_BYTES = 64 * 1024 * 1024` 不变）**：
   - `attachment_pool_size_churn` 32 组 × `(source + blur_scratch + blur_output) ≈ 64` 个中小纹理，提升槽位上限到 `96` 而守住 `64 MB` 总字节上限，可把稳态 `offscreen_alloc_bytes` 与 `bind_groups_created` 直接压到 **`0`**。

### 3.3 零着色器改动的 `R8Unorm` `MaskAtlas`（消灭 63 次裁剪 Pass 与 140 次 BindGroup 创建）

**当前问题（[crates/raster/src/compositor/clip.rs#L67-L143](../crates/raster/src/compositor/clip.rs#L67-L143)）**：
- 在 `view_uniform_thrash_64_transforms`（[micro/mod.rs#L114-L151](../crates/raster/src/tests/micro/mod.rs#L114-L151)）中，63 个带有 `rotate_rad = i * 0.002` 的圆角裁剪无法走 `ui.wgsl` 4 槽解析裁剪，全部进入 `complex` 分支；
- 每个裁剪各自从池中申请一张独立 `R8Unorm` 纹理（共 63 张，远超 `MASK_LIMIT = 16` 与 `POOL_LIMIT = 48`），各自开启一次独立 `RenderPass` 绘制遮罩；随后 `compositor.masks` 被清空/驱逐，`recycle_masks()` 回收又触发 `AttachmentPool` 驱逐和 `MaterialCache` BindGroup 全灭，直接造成 **63 次 `ClipMask` Pass + 140 次 `bind_groups_created` + 63 张池纹理颠簸**！

**零 WGSL 改动设计（直接复用 `CanvasAtlas` 货架拼版模型）**：
1. 观察 [crates/raster/src/pipelines/clip.wgsl#L1-L9](../crates/raster/src/pipelines/clip.wgsl#L1-L9)：
   ```wgsl
   let window_px = position + view.target_info.xy;
   if (view.info.z > 0.0) {
       let uv = (window_px - view.mask_rect.xy) * view.mask_rect.zw;
       coverage *= textureSampleLevel(clip_mask_tex, clip_mask_sampler, uv, 0.0).r;
   }
   ```
   可见着色器仅使用 `view.mask_rect.xy`（原为 `mask.origin`）和 `view.mask_rect.zw`（原为 `1.0 / mask.size`）做线性仿射映射，**根本不关心该 `R8Unorm` 纹理里还装了多少个其它瓦片**（只要有 `1px` 透明 gutter 且绘制严格落在 `scissor` 内）。
2. 在 `Frame` 上仿照 `CanvasAtlas`（[compositor/canvas.rs#L24-L50](../crates/raster/src/compositor/canvas.rs#L24-L50)）新增帧内 `MaskAtlas`（通常 `1024×1024` 或 `2048×1024` 的单张 `R8Unorm` 池纹理，仅 `1~2 MB`）：
   - 当遮罩属于单次绘制可完成的常规旋转圆角/单路径裁剪（非跨帧大面积缓存或多形状 `MaskIntersect` 链）且尺寸满足瓦片大小时：
     - 从 `MaskAtlas` 货架分配带 `1px` gutter 的瓦片 `[tx, ty, w, h]`；
     - 将瓦片绘制指令（带 `tx - area[0], ty - area[1]` 平移偏置与严格瓦片 `scissor`）**追加到同一个 `MaskAtlas` 的 `DrawList`**；
     - 构造轻量 `Coverage`：记录 `mask = Some(atlas_image_clone)`，并且让 `Image` 携带逻辑瓦片偏移 `sample_offset`（或专用 `mask_tile: [u32; 4]`），使 `Coverage::view()`（[compositor.rs#L817-L825](../crates/raster/src/compositor.rs#L817-L825)）输出：
       - `mask_rect.xy = [area[0] as f32 - tx as f32, area[1] as f32 - ty as f32]`
       - `mask_rect.zw = [1.0 / atlas.size[0] as f32, 1.0 / atlas.size[1] as f32]`
       验证公式：当 `window_px = area.xy`（瓦片左上角）时，`uv = (tx, ty) / atlas.size`；当 `window_px = area.xy + area.wh` 时，`uv = (tx + w, ty + h) / atlas.size`。**零 WGSL 改动、精确亚像素等价**！
   - 在真正首次渲染需要使用该遮罩或主 Pass `flush_target(&self.main)` 前，一次性 `flush_mask_atlas()` 编码成 **1 个 `ClipMask` RenderPass**（63 个裁剪共用 1 张 `R8Unorm` 纹理、1 个 `MaterialCache` BindGroup、1 个 RenderPass），彻底解决 `MASK_LIMIT = 16` 溢出与 140 次 BindGroup 抖动！
3. **跨帧复用的平衡**：
   - 对于静态少量的复杂多形状交集遮罩（`complex.len() <= MASK_LIMIT` 且连续复用），仍可保留 `self.compositor.masks` 跨帧缓存；只有当单帧出现高频旋转/多作用域遮罩（或 `masks` 超过 `MASK_LIMIT`）时直接汇入 `MaskAtlas`（实际上全部单形状旋转圆角合并进 1 张帧复用 `R8Unorm` 纹理时，每帧只需 1 次轻量清空重画，且 `BindGroup` 与 GPU `Texture` 均由 `AttachmentPool` 永久复用，`buffers_created == 0`、`bind_groups_created == 0`）。

### 3.4 补全管线预热（消灭 `compositor_tracks_64_concurrent` 的 `synchronous_pipeline_compiles: 1`）

**当前问题**：
1. [compositor.rs#L308-L313](../crates/raster/src/compositor.rs#L308-L313) 中，当 `surface_format` 为 `None`（即 `Rasterizer::headless` 路径）时，构造函数未向 `warm_formats` 写入默认格式，导致 [compositor.rs#L476-L481](../crates/raster/src/compositor.rs#L476-L481) 的 `prewarm_effects()` 永远不会被启动。
2. [pipelines/mod.rs#L332-L378](../crates/raster/src/pipelines/mod.rs#L332-L378) `prewarm_effects()` 列表存在 4 处真实遗漏：
   - 漏掉 `PipelineKind::TextUnclipped` 与 `PipelineKind::ImageUnclipped`（`BlendKey::SrcOver`）；
   - 漏掉 `R8Unorm`（`ClipMask` 目标格式）下的 `PipelineKind::Rect`、`PipelineKind::RectSolid`、`PipelineKind::Mesh`、`PipelineKind::MaskIntersect`（`BlendKey::SrcOver`）；
   - 漏掉带 `Rgba16Float` / 工作格式下的 `PipelineKind::Over` / `Multiply` / `Gaussian` 等在混合组内的变体；
   - `ComputeBlur::new(gpu, working)`（[effects.rs#L252-L254](../crates/raster/src/compositor/effects.rs#L252-L254)）是懒初始化的，当 `compositor_tracks_64_concurrent` 中 `ScrollBinding` 把 `BlurSigma` 从 `1.0` 慢慢滑过 `2.5` 门槛时，才现场创建 Compute 管线。

**具体改造**：
1. 在 `Compositor::new()` 无条件将 `surface_format.unwrap_or(wgpu::TextureFormat::Rgba8UnormSrgb)` 放入 `warm_formats`（若非 `IMPASTO_PREWARM=0`），确保 headless 测试和真机拥有一致的后台异步预热行为；
2. 在 `PipelineCache::prewarm_effects()` 补齐：
   - `target` 下的 `TextUnclipped`、`ImageUnclipped`、`RectSolidUnclipped`；
   - `Target { format: wgpu::TextureFormat::R8Unorm, samples: 1 }` 下的 `Rect`、`RectSolid`、`Mesh`、`MaskIntersect`（`BlendKey::SrcOver`）；
   - `Target { format: wgpu::TextureFormat::Rgba8Unorm, samples: 1 }`（工作格式，如果主格式是 sRGB）下的常用离屏组合（`Rect`、`RectSolid`、`Text`、`TextMask`、`Image`、`Over`、`Multiply`、`Gaussian`、`BlurDown`、`BlurUp`、`ColorFilter`、`Mesh`）；
   - 在 `Compositor::new()` 或 `submitted()` 后台预热期间同步预初始化 `compute_blur[0]`（SDR）。
3. 注：为了保证第 1 帧后稳态测试零同步编译，可在 `harness` 的预热帧等待后台 warmer 收敛（或正常 3 帧后 `install_warmed()` 自动完成安装），`compositor_tracks_64_concurrent` 稳态 `synchronous_pipeline_compiles` 降至 **`0`**。

---

## 4. 任务二 · Wave 2：`mega_vector_map_cad` 112 MB 峰值与 `canvas_vector_asset_instancing_1000` 2344 Draws 治理

### 4.1 `CanvasOp::Vector` 脱离逐实例 `Scope`，恢复整批合批

**当前问题（[crates/raster/src/compiler/canvas.rs#L229-L240](../crates/raster/src/compiler/canvas.rs#L229-L240)）**：
```rust
if let Some(transform) = transform {
    let mut state = self.current().clone();
    state.transform = compose(state.transform, transform);
    self.stack.push(state);
}
if !mesh.indices.is_empty() {
    self.push_draw(Draw::Mesh(mesh));
}
if transform.is_some() {
    self.pop();
}
```
每次遇到 `CanvasOp::Vector`（且仅在走 `Asset` 复用分支时！），都会强制 `push`/`pop` 一个新 `Scope`！导致：
1. 相邻的 1,000 个矢量图标被拆成 1,000 个独立 `Scope`（每个 `Scope` 只有 1 个 `Draw::Mesh`），`draw_mesh_runs()`（[compositor/draw.rs#L222-L241](../crates/raster/src/compositor/draw.rs#L222-L241)）的相邻合并循环彻底失效；
2. 每次独立调用 `meshes()` → `meshes_msaa()` → 分别占用 1 格 `CanvasAtlas` 瓦片并分别发出 1 次 `sample_canvas()`（回贴主 Pass），更因为部分资产是凸路径（走直接 `Mesh`）而部分是非凸带洞路径（走 `CanvasAtlas`）互相交错，使 **1,000 个图标膨胀到 2,344 次 `draws`**！

**具体改造（不新增 WGSL 着色器变体，保持单主力路径）**：
1. **将单实例局部仿射直接内联到 `Draw::Mesh`（或 `Mesh` 新增 `transform: Option<Affine>` / 分离可平移实例）**：
   - 更进一步：对于纯平移或同 `Scope` 内的 `Vector` 图标（共 16 套固定 `asset`，却要画 1,000 次！），我们在 `batch::Mesh` 中保留 `transform: Affine`（默认值 `IDENTITY`），于是编译器在 `canvas_op()` 处理 `CanvasOp::Vector` 时**不再 push/pop `Scope`**，全部留在同一个 `Scope` 的 `draws` 序列里！
2. **在 `compositor/draw.rs` + `canvas.rs` 按组批处理**：
   - 在同一 `Scope` 内，多个 `Draw::Mesh`（即使各自带有不同 `mesh.transform`）先收集进复用的 `mesh_scratch: Vec<&Mesh>`（消除当前 `draw.rs#L230` 的 `vec![mesh]` 堆分配！）；
   - **进入 `CanvasAtlas`（非直绘的复杂/带裁剪路径）**：以前每个图标各自进 `CanvasAtlas` 还要各自发 1 次 `sample_canvas()` 回贴。现在直接把连续的 `meshes` 在 `CanvasAtlas` 内合并到一个**共享或分区的图集瓦片**上绘制（若各个图标彼此互不重叠或统一走一个联合局部瓦片，直接 **1 次** `sample_canvas` 回贴主 Pass！即便走独立小瓦片，也可以在 `CanvasAtlas` 内部用相同 `DrawList` 合批所有同 `Buffer` 同 `Transform` 的实例，或者对 `CanvasAtlas` 自己的回贴 `ImageInstance` 用 `Vec` 收集后发 **1 次** `self.images(...)` 批量回贴，将回贴主 Pass 的 1,000 次 `draws` 直接合并为 **1 次**！）。
   - **预期收益**：仅“取消 `Vector` 逐实例 `Scope` + `sample_canvas` 回贴合批 + 同资产按 `(asset_id, transform)` 或共享 `Mesh` 合批”即可将 `canvas_vector_asset_instancing_1000` 的 `draws` 从 `2,344` 骤降至 **`<= 150–300`**（若进一步同资产按 `ViewUniform` / `Instanced` 展开或合并局部顶点，甚至可压到 `< 50`）。

### 4.2 消灭 `mega_vector_map_cad` 82 MB 全屏 4× MSAA 爆炸（`112 MB -> <= 28 MB`）

**当前问题（[crates/raster/src/compositor/canvas.rs#L179-L214,256-290](../crates/raster/src/compositor/canvas.rs#L179-L214)）**：
1. 在 `mega_vector_map_cad`（[tests/mega/graphics.rs#L44-L80](../crates/raster/src/tests/mega/graphics.rs#L44-L80)）中，800 个散布全屏的小多边形（每个仅约 `80×60` 物理像素）在同一 `Scope` 内被 `draw_mesh_runs` 合并成 1 次 `meshes_msaa()` 调用；
2. `canvas_area()`（`#L444-L460`）对全部 800 个多边形求**整体大外接包围盒** `[0, 0, 2560, 1600]`；
3. `canvas_tile()`（`#L256-L290`）限制 `CanvasAtlas` 最大边为 `[2048, 1024]`（`#L261-L265`），发现 `2560×1600 > [2048, 1024]` 便返回 `None`；
4. 代码立刻回退到 `#L220-L224` 单独申请一张全屏 `2560×1600` 的 `4× MSAA` 纹理（**65.5 MB**）+ `1× Resolved` 纹理（**16.4 MB**），合计 **82 MB**！
5. 更致命的是：`65.5 MB > POOL_BYTES (64 MiB)`（[compositor.rs#L44,1204-1207](../crates/raster/src/compositor.rs#L44)），导致每帧回收时直接丢弃不入池，**每帧都要向 GPU 重新 `create_texture` 82 MB 并在下一帧释放**（对应 `buffers_created` / `offscreen_alloc_bytes` 与 `112 MB` 峰值）！

**具体改造**：
1. **分片（Chunked）进入 `CanvasAtlas`，严禁单批稀疏路径撑破 `CanvasAtlas` 回退全屏 MSAA**：
   - 在 `meshes_msaa()`（`canvas.rs#L179-L214`）中，如果整批 `meshes` 的联合 `area` 超过了 `CanvasAtlas` 尺寸上限（`[2048, 1024]`），**首先尝试将 `meshes` 按空间网格或滑动区间拆分成多个子批**（每个子批满足联合包围盒 `<= CanvasAtlas` 尺寸，或针对离散小多边形按 64–128 个一组打包局部紧凑瓦片）：
     - 800 个平均散布的 `80×60` 多边形，若按 4×4 空间格或紧致瓦片/单批分块放入 `2048×1024` 的 `CanvasAtlas`（**`8 MB` Resolved + `32 MB` 4× MSAA**，总计仅 `40 MB`，远小于 `POOL_BYTES = 64 MB` 且可永久驻留池中！），不仅完全在 `CanvasAtlas` 单次 `resolve_canvas()` Pass 内完成渲染，还能让 **4× MSAA 纹理常驻 `AttachmentPool` 零重复分配**！
   - 若确实遇到单个超大路径（例如单条铺满全屏 `2560×1600` 的路径本身大于 `[2048, 1024]`）而无法进图集时，才按屏幕空间分块（2×2 Tile，每块 `<= 1280×800`，4× MSAA 仅 `16 MB`，仍在 `POOL_BYTES` 池上限内）光栅化并回贴，**彻底杜绝单张纹理超过 `POOL_BYTES` 导致“池拒绝缓存、每帧重分配 82 MB”的病态行为**。
2. **复用 `CanvasAtlas` 的物理尺寸**：
   - 将 `canvas_tile()` 的上限尺寸在 `target_size` 下取 2 次幂对齐（如 `[2048, 1024]`），确保任意全屏或窗口 Resize 下都命中同一套池纹理，避免因为 `target_size` 变化导致整张 `40 MB` Atlas 淘汰重建。

### 4.3 平滑缩放容差桶复用（消灭 `mega_vector_map_cad` 每帧新建 `Buffer`）

**当前问题**：
- 在 `mega_vector_map_cad`（[tests/mega/graphics.rs#L178-L202](../crates/raster/src/tests/mega/graphics.rs#L178-L202)）中，外层相机每帧把 `scale` 从 `1.0` 微增到 `1.35`（`scale_x = 1.0 + phase * 0.35`）。
- 当前 [submission.rs](../crates/raster/src/submission.rs) 用精确浮点 `old.scale != scale` 判断 `CompiledPicture` 是否可复用（见 `compiler/picture.rs` 的 `same_picture`），导致相机每次缩放 `0.005` 都触发所有 4 张大 `Picture` 重新编译并重新上传 `MeshBuffer::Streamed`，每帧新建一堆 `Buffer`。
- 注意对比 [compiler/path.rs#L74-L84](../crates/raster/src/compiler/path.rs#L74-L84)：`prepare_asset` 本身已经使用了 **2 的幂次容差桶** `tolerance = 0.2 / physical_scale.log2().ceil().exp2()`！当 `scale` 从 `1.0` 变到 `1.35` 时，其所需的曲线细分精度完全处于同一个精度桶（`2.0` 桶）内。

**具体改造**：
- 在 `compiler.rs` / `submission.rs` 中将 `Picture` 内路径细分与 `fringe` 编译所依赖的缩放键按**离散容差档位**（如 `quantize_compile_scale(scale)`，按 `1.25×` 或半档 `2^(n/2)` 量化）归档，且在 `same_picture` 检查中：
  - 若 Picture **不含需要严格物理字号重采样的大文字变化或已开启通用动态缩放**（或仅含矢量路径且未跨出容差桶，且不涉及需要重算 `fringe` 物理轴向宽度的直接凸路径），直接复用上一帧已编译好的 `CompiledPicture` 及其已经晋升的 `MeshBuffer::Resident`，**仅仅在 Replay 阶段由外层 `LayerKind::Transform` 矩阵放大渲染**！
  - 对于带直接 `fringe`（物理 1px 边缘宽度）的凸路径，只有当 `axes` 变化确实超过容差阈值或保留局部网格在 GPU 侧根据 `ViewUniform.target_info.z`（已在 `geometry_view` 中传给 Shader！）做反走样，即可做到缩放期间 **`buffers_created == 0`、`picture_rebuilt == 0`**。

### 4.4 `canvas_500_paths` `canvas_msaa_passes <= 26` 解析

- 核对 [tests/micro/migrated.rs#L200-L241](../crates/raster/src/tests/micro/migrated.rs#L200-L241)：该用例故意在 500 条非凸三次贝塞尔路径中每 100 条夹入 `CanvasComposite::Screen` 和 `Lighter`（索引 `99, 100`），且首条 `CanvasOp::Clip` 设置了路径裁剪。
- 为什么出了 `26` 个 MSAA Pass？
  1. 因为有 `CanvasOp::Clip`（复杂路径裁剪），`clip.mask.is_some()` 为真，所有 500 条路径全部走 `meshes_msaa()`；
  2. 且在 `CanvasAtlas` 单页或混合模式切换（`SourceOver` -> `Screen` -> `Lighter` -> `SourceOver`）处会打断并结算 `CanvasAtlas` 瓦片（每次 `Screen` / `Lighter` 占 1 次，前后大组在 `CanvasAtlas` 棚架满后换行/开新瓦片），10 组 × 2–3 次 = 26 次；
- **收敛方案**：允许 `meshes_msaa` 在遇到 `Screen` / `Lighter` 时复用同一 `CanvasAtlas`（仅针对 `SourceOver` 共用，但 `Screen`/`Lighter` 若本身尺寸小也可从池中按最佳桶复用，或同一 `CanvasAtlas` 内通过不清空直接用不同 `BlendKey` 多批次绘制在同瓦片上——不对，`Screen`/`Lighter` 必须读取已绘制的当前像素作为目标，因此需要单独回贴主 Pass）；但对于其中**相同的 `CanvasOp::Clip` 遮罩下多组 `SourceOver` 路径**，可以通过增大单张 `CanvasAtlas` 瓦片合并度把 `canvas_msaa_passes` 压低至只剩必要混合模式切换次数（`<= 11` 次）。

---

## 5. 任务二 · Wave 3：非重叠 `main_passes` 合并与纯平移 Scope 折叠

### 5.1 Disjoint Readback Coalescing（`mega_superapp_feed_scroll` `main_passes: 8 -> <= 3`）

**当前问题（[crates/raster/src/compositor/effects.rs#L208-L216](../crates/raster/src/compositor/effects.rs#L208-L216) & [passes.rs#L200-L243](../crates/raster/src/compositor/passes.rs#L200-L243)）**：
- `mega_superapp_feed_scroll`（[tests/mega/ui.rs#L343-L456](../crates/raster/src/tests/mega/ui.rs#L343-L456)）在主画面上叠加了多个空间**互不重叠**的 `BackdropBlur` / `BackdropMaterial` / `Multiply` 区域：
  - 4 个视差头图区域中的 `BackdropBlur`（`y = 66..104`）；
  - 顶部吸顶 `BackdropMaterial`（`y = 6..54`）；
  - 底部浮岛 `BackdropMaterial`（`y = 786..833`）；
  - 中部活动卡片 `PushBlend(Multiply)`（`y = 366..426`）。
- 但当前 `Frame::snapshot(target, area)` 在第 212 行**无条件调用 `self.finish(&target.view)`**：强制结束当前 `main_pass` 并提交一个 `wgpu::RenderPass`，然后再做 `copy_texture_to_texture` 并把下一段绘制放进全新的 `main_pass`，把整帧切成多达 **8 个 `Main` RenderPass**（移动 TBDR GPU 上每多 1 个主 Pass 就要 Load/Store 整张 `1179×2556` 全屏帧缓冲一次！）。

**核心洞察与安全设计（利用已有延迟编码架构，零风险）**：
注意看 `Frame` 中 `self.main_pass: Option<DrawPass>` 的工作方式（[passes.rs#L209-L243](../crates/raster/src/compositor/passes.rs#L209-L243)）：
- 在调用 `flush_target(&self.main)` 之前，**`main_pass` 里的所有绘制命令只是停留在内存 `DrawList` 里，尚未编码进 `self.command: wgpu::CommandEncoder`！**
- 一旦调用 `flush_draws` / `finish`，`main_pass` 才真正写进 `self.command`（并在 GPU 上落盘到 `self.main` 纹理）；
- **关键几何事实**：如果当前尚未落盘的 `main_pass` 中待绘制的所有图元/剪裁区域的包围盒集合（`pending_dirty_rects`），与本次 `snapshot(&self.main, area)` 请求读取的矩形 `area` **完全不相交**，说明 `self.main` 纹理上属于 `area` 的所有背景像素**在更早之前的 Pass（或上一句已落盘内容）中就已经完全画好了**，当前尚未执行的 `main_pass` 根本不会改写 `area` 里的任何一个像素！

**详细算法**：
1. 在 `DrawPass` 上新增轻量区域追踪器：
   ```rust
   dirty_areas: smallvec::SmallVec<[[u32; 4]; 8]>,
   overflow_dirty: Option<[u32; 4]>, // 超过 8 个时退化为单并集矩形
   ```
   每次向 `DrawPass` 追加 `instanced` / `indexed` / `composite` 时，把本次受影响的物理像素包围盒（若无独立框则按 `scissor`）记录到 `dirty_areas`（与已有矩形靠近/重叠则直接原地合并，保持列表 `<= 8` 项，零堆分配）。
2. 修改 `Frame::snapshot(&mut self, target: &Image, area: [u32; 4])`：
   - 仅当 `target.view == self.main` 且 `!self.late_acquire`（或确认上一轮已真正编码进 `self.main`）时检查 `main_pass`：
     - **情况 1（完全相交或首段无前置落盘）**：若 `self.main_pass` 为 `Some(pass)` 且 `pass.intersects(area)` 为真，照旧调用 `self.finish(&target.view)` 落盘后再拷贝；
     - **情况 2（空间完全不相交，且 `self.clears` 上针对 `main` 的初始 Clear 已经消费）**：**不调用 `self.finish(&target.view)`！** 直接利用 `self.command` 在**当前正在积累的 `main_pass` 之前**（因为 `main_pass` 尚未编码进 `self.command`！）插入 `copy_texture_to_texture(main -> snapshot)` 和随后的 `blur` 离屏 Pass，最后把回贴 `main` 的 `CompositeDraw` 继续追加到**同一个未结束的 `self.main_pass` 末尾**！
   - **唯一边界防护（保序不变式）**：
     - 如果本次回贴 `main` 的绘制区域覆盖了某块空间，而此前未编码的 `main_pass` 里恰好也有落在**同一区域之后需要盖在它上面的普通绘制**是不可能出现的——因为绘制是严格按画家顺序（Painter's Order）发生的：在本次 `snapshot(area)` **之前**发生的未编码 `main_pass` 既然与 `area` 不相交，那么把它**整体延后到与 `snapshot` 合并后的同一个 RenderPass 末尾（或按照顺序先出普通绘制、紧接同一个 RenderPass 里的 `Backdrop` 采样）**，对 `area` 外部像素和 `area` 内部像素的最终颜色结果 **100% 数学等价**！
     - 唯一要注意的是 `copy_texture_to_texture` 发生在 `self.command` 上，而 `main_pass` 延后写进 `self.command`，因此 `main_pass` 里**早于** `snapshot` 但又**不相交**的绘制，在 `copy_texture_to_texture` 执行时还没画到 `main` 上；因为两者空间不相交，`copy_texture_to_texture` 仅读取 `area` 内部像素，所以绝不依赖未落盘的 `area` 外部绘制！只要加上硬约束：**“如果未编码 `main_pass` 内存在可能被后续 Blur `expand_pixels` 采样覆盖的区域（`src = expand_pixels(dst, radius)`）相交，则必须 flush”**，即把判交矩形设为拓展后的 `src` 而非仅 `dst`！
     - 另外需检查 `clears`：若 `self.main` 上还挂着未消费的 `LoadOp::Clear`（即全帧迄今为止还没任何 Pass 编码到 `self.main` 上），则说明 `self.main` 纹理还没初始化清屏，此时必须先落盘一次清屏 Pass（即只有当 `main` 已经开启过至少 1 个 Pass 时才合并后续互不重叠的 `snapshot`）。
3. **预期效果**：在 `mega_superapp_feed_scroll` 中，所有互不重叠的 Backdrop/Multiply 与主视图只需切分 **最多 2~3 个 `Main` Pass**（大幅削减 `main_passes` 与 TBDR Tile 带宽）。

### 5.2 纯平移 `PushTransform` 折叠与局部 `scope_blocks` 保活（`mega_ide_devtools_frame` `draws: 640 -> <= 200`）

**当前问题（[crates/raster/src/compiler.rs#L679-L685](../crates/raster/src/compiler.rs#L679-L685) & [tests/mega/ui.rs#L67-L86](../crates/raster/src/tests/mega/ui.rs#L67-L86)）**：
- UI 布局生成的场景里普遍用 `Command::PushTransform { translate_x, translate_y, rotate_rad: 0.0, scale_x: 1.0, scale_y: 1.0 }` 包裹每一行文本、图标或小按钮；
- 目前 `compiler.rs` 无条件压入 `ScopeStack` 并切出独立 `Scope`，使得 300 行代码文本变成 300 个 `Scope`，每个 `Scope` 只有 1 条 `Draw::Glyphs`，完全无法像 Canvas 那样合并相邻同字号同图集的文本批次，导致 `mega_ide_devtools_frame` 稳态产生高达 **640 次 `draws`**（其中绝大多数是 1 行 1 个 DrawCall 的文字和单根线段）。

**具体改造**：
1. 在 `Compiler`（[crates/raster/src/compiler.rs](../crates/raster/src/compiler.rs)）的 `ScopeState` 中维护轻量的**折叠平移累加器 `folded_offset: [f32; 2]`**（与是否开启纯平移折叠栈匹配）：
   - 当遇到 `Command::PushTransform { translate_x, translate_y, rotate_rad, scale_x, scale_y }` 且满足 `rotate_rad == 0.0 && scale_x == 1.0 && scale_y == 1.0`（纯平移，无旋转/缩放，且当前栈顶无新开 Effect Group 隔离要求）时：
     - **不切分 `Scope`**，仅将 `[translate_x, translate_y]` 累加进 `folded_offset`（并入当前坐标偏移栈，在对应 `Command::Pop` 时恢复），并记录一条轻栈帧标记 `TransformFold::Offset(prev_offset)` 替代创建真实新 `Scope`！
   - 当后续收到基础绘制/裁剪原语时，直接将 `folded_offset` 加到局部坐标上：
     - `Command::Rect` / `ShapedRect`：`x += ox, y += oy`（连同 `box_shadows` 坐标不变，因为 `box_shadows` 是相对偏移量）；
     - `Command::Image`：`x += ox, y += oy`；
     - `Command::Text`：`x += ox, y += oy`（以及 `span` 装饰框偏移）；
     - `Command::PushClip` / `PushCornerClip`：若能确保不与兄弟裁剪混淆，或者仅针对叶子层/纯平移内部无 `PushClip` 切换时折叠（若遇到 `PushClip`/`PushOpacity` 等仍正常切 `Scope` 并在 `Clip` 坐标里也加上 `folded_offset`）。
2. **两条必须守住的保护边界**：
   - **保护 1（保留 `scope_blocks` 视口剔除粒度）**：如果把 10,000 张卡片全部折进同一个 `Scope`，`CompiledPicture::scope_blocks`（[compiler.rs#L383](../crates/raster/src/compiler.rs#L383) & [compositor/picture.rs#L29-L40](../crates/raster/src/compositor/picture.rs#L29-L40)）会退化为 1 个全屏大 Block，破坏长列表剔除！因此设置硬规则：**当当前 `Scope` 累计命令/图元数达到 `SCOPES_PER_LEAF_BATCH`（如 64 条）或 Y 轴跨度明显增大时，自动调用一次 `self.boundary()` 切分出新 `Scope`**，既能把同屏 64 行文字合并为 1 个 `Draw::Glyphs` 批次，又完整保住 `scroll_10000_cards` 的分块剔除效率。
   - **保护 2（保持 `GlyphTransform` 亚像素对齐一致）**：[compositor.rs#L743-L769](../crates/raster/src/compositor.rs#L743-L769) 中 `GlyphTransform::new` 按 `matrix[4..6]` 的缩放取整 `snapped_x / snapped_y` 对齐文本基线；当纯平移 `tx, ty` 折叠进 `GlyphDraw.x / y` 后，`GlyphTransform::position()` 对每个字形计算 `(a * glyph.x) * scale` 时，需确保与原 `matrix[4] = snapped_x / scale` 在整数/四分之一像素桶行为上完全一致，**改完后必须 100% 通过 L0 `sheet_core_ui`（特别是 `subpixel_text` 瓦片）黄金校验**！

---

## 6. 任务二 · Wave 4：Atlas 光栅化零分配与热路径堆分配瘦身

### 6.1 `GlyphRasterizer` 零分配复用与彩色表短路

**当前问题（[crates/raster/src/atlas/rasterize.rs#L28-L81](../crates/raster/src/atlas/rasterize.rs#L28-L81)）**：
1. 第 45 行对每一个未命中图集的字形都新建 `let mut image = swash::scale::image::Image::new();`，内部在 `swash` 光栅化期间每次动态 `Vec::resize` 分配/释放像素缓冲；在 `mega_atlas_and_memory_thrash` 和 `glyph_budget_backpressure_burst` 中，数千个字形直接制造上万次堆分配；
2. 第 46–56 行无条件构造并执行一次彩色探测 `Render::new(&[ColorOutline(0), ColorBitmap(..), Bitmap(..)])`，即使面对确定无彩色字形表的常规字体（如 `Sans.ttf` / `Roboto` / 普通中文字体）也要空跑一遍查表！

**具体改造**：
1. 在 `GlyphRasterizer` 上持有持久化复用的像素缓冲与元数据缓存：
   - 缓存 `color_caps: FxHashMap<FontFaceId, bool>`（仅首次见到某个 `FontFaceId` 时用 `font.color_palettes().next().is_some()` 或首次探测判定该字体是否可能含 `COLR/CPAL/CBDT/sbix` 彩色字形）；不含彩色表的字体**直接跳过第一次彩色 `Render::render_into`**，单字形光栅化开销与内部临时分配直接砍半！
   - 在 `GlyphRasterizer` 上持有可复用的 `scratch: swash::scale::image::Image`（`Vec<u8>` 只增不减直到容量上限），`rasterize()` 改为 `scratch.clear(); render.render_into(&mut scaler, id, &mut self.scratch)` 并返回只读借用视图 `RasterizedBitmap<'_>`（随后 `Atlas::store()` 直接把切片写进上传暂存缓冲，无需为每个字形单独保留一个堆 `Vec<u8>`！）。
   - 对于 `Atlas::prepare()` 后台 Rayon 线程预光栅化（`prepare_background`）需要跨线程发回主线程的数据，可将小位图连续打包进一个共享 `Vec<u8>` arena（或单页暂存 buffer）+ 偏移切片描述符，替代 256 个独立的 `Bitmap(Vec<u8>)`。

### 6.2 热路径零克隆与数据结构去冗余

针对 `encode` 热路径残留的零散分配（参考 [compositor/picture.rs](../crates/raster/src/compositor/picture.rs)、[clip.rs](../crates/raster/src/compositor/clip.rs)、[draw.rs](../crates/raster/src/compositor/draw.rs)）：

| 热点位置 | 当前分配问题 | 改造设计 |
|---|---|---|
| [compositor/picture.rs#L192-L227](../crates/raster/src/compositor/picture.rs#L192-L227) `fold_opacity()` | 对不透明折算内的 `RectRun`、`ImageInstance`、`GlyphDraw` 分别 `.clone()` 分配新 `Vec` | 在 `Compositor` 增加可复用的透明折算 scratch（或通过 `ViewUniform` / Scratch buffer 就地改写并传切片），稳态零 `Vec` 分配 |
| [compositor/clip.rs#L24](../crates/raster/src/compositor/clip.rs#L24) `coverage()` | 每次进作用域都 `let mut complex = Vec::new();`（即使绝大多数仅走 `analytic` 剪裁不需要任何复杂遮罩） | 改为 `smallvec::SmallVec<[&ClipShape; 4]>` 栈内分配（**0 次堆分配**） |
| [compositor/draw.rs#L230](../crates/raster/src/compositor/draw.rs#L230) `draw_mesh_runs()` | 每次画 Canvas Mesh 都 `let mut meshes = vec![mesh];` | 在 `Compositor` 上复刻 `rect_scratch` 模式，持有 `mesh_scratch` 并配合 `std::mem::take`（或索引区间传参），零堆分配 |
| [compositor.rs#L67-L80](../crates/raster/src/compositor.rs#L67-L80)、[atlas.rs#L14](../crates/raster/src/atlas.rs#L14) | `runtime_texture_groups`、`image_groups`、`composites`、`masks`、`blur_groups`、`Atlas` 表仍使用默认 SipHash `HashMap` | 全部替换为 `rustc_hash::FxHashMap` / `FxHashSet`（`rustc-hash` 已是 `raster` 现有依赖） |

### 6.3 细化 `CountingAllocator` 观测口径（区分 Impasto 自身分配 vs `wgpu` 编码分配）

当前 [crates/raster/src/tests/harness/alloc.rs](../crates/raster/src/tests/harness/alloc.rs) 与 [harness/mod.rs#L381-L383](../crates/raster/src/tests/harness/mod.rs#L381-L383) 将整个 `encode_and_submit()`（包含 Impasto 的 `Compositor::encode` + `wgpu::CommandEncoder` + Metal/Vulkan 驱动命令列表分配）混在一起统计为 `encode_thread_allocs`。

为了把“Impasto 自身的纯 CPU 堆分配”彻底打到 `0`，建议在 `tests/harness/` 中补充细粒度区间拆分（仅在测试下生效，或在 `SubmitStats` 边界打点，无需改动生产逻辑）：
- 将 `encode_thread_allocs` 保留为总口径（维持预算历史连续性），同时增加子字段区分：
  - **Impasto `submit` 阶段分配**（已有 `submit.thread_allocs`）；
  - **连续两帧同场景对比差 / 隔离纯 `DrawList` 与 `FrameArena` 测算**：在 `crates/raster` 内部单元测试或微基准中可针对 `Frame::encode` 之前的数据组装与 `wgpu` Submit 拆开读数（或通过 `Compositor::prepare_surface` 区分构造与 `submit_surface_frame` 落盘分配），确保我们清楚知道剩余的数百次分配有多少来自 `wgpu` Metal/Vulkan 驱动包装，多少来自 Impasto 自身。

---

## 7. 预算收紧路线图、验证矩阵与工程避坑清单

### 7.1 分步执行顺序与修改文件清单

| 执行阶段 | 核心修改内容 | 主要涉及文件 | 对应 L1/L2 预算收紧目标（[tools/raster-bench-budgets.json](../tools/raster-bench-budgets.json)） |
|---|---|---|---|
| **Wave 0**（优先级最高） | `Tree::update_sources()` 延迟样式解析去重 | [crates/engine/src/tree/style.rs](../crates/engine/src/tree/style.rs) | `VirtualList` `styleResolves <= 157`，`just check` 全绿 |
| **Wave 1** | 1. `FrameArena` `stops` 去重 + `VIEW_CACHE_SLOTS=256` + `uniforms=256KB`<br>2. `AttachmentPool` 阶梯桶 + Best-Fit + `POOL_LIMIT=96`<br>3. `R8Unorm` `MaskAtlas`（零 WGSL 改动）<br>4. Headless + `R8Unorm` + `ComputeBlur` 预热补全 | [arena.rs](../crates/raster/src/arena.rs)、[compositor.rs](../crates/raster/src/compositor.rs)、[clip.rs](../crates/raster/src/compositor/clip.rs)、[passes.rs](../crates/raster/src/compositor/passes.rs)、[pipelines/mod.rs](../crates/raster/src/pipelines/mod.rs) | • `view_uniform_thrash_64_transforms`: `bind_groups 140 -> 0`, `buffers 1 -> 0`, `draws 567 -> <= 200`<br>• `compositor_tracks_64_concurrent`: `bind_groups 100 -> 0`, `buffers 4 -> 0`, `sync_compile 1 -> 0`<br>• `mega_state_interleave_breaker`: `bind_groups 40 -> 0`, `buffers 2 -> 0`<br>• `attachment_pool_size_churn`: `bind_groups 37 -> 0` |
| **Wave 2** | 1. `CanvasOp::Vector` 脱离逐实例 `Scope` + `CanvasAtlas` 批量回贴<br>2. 稀疏大包围盒分片进 `CanvasAtlas` 杜绝 `82MB` 全屏 MSAA<br>3. 平滑缩放容差桶复用 | [compiler/canvas.rs](../crates/raster/src/compiler/canvas.rs)、[compiler/path.rs](../crates/raster/src/compiler/path.rs)、[compositor/canvas.rs](../crates/raster/src/compositor/canvas.rs)、[compositor/draw.rs](../crates/raster/src/compositor/draw.rs)、[submission.rs](../crates/raster/src/submission.rs) | • `mega_vector_map_cad`: `offscreen_peak_bytes 112MB -> <= 32MB`, `buffers 24 -> <= 4`<br>• `canvas_vector_asset_instancing_1000`: `draws 2344 -> <= 250`<br>• `canvas_500_paths`: `canvas_msaa_passes 26 -> <= 12` |
| **Wave 3** | 1. `main_pass` `dirty_areas` 非重叠 `snapshot` 合并<br>2. `compiler.rs` 纯平移 `PushTransform` 折叠（保 `scope_blocks`） | [passes.rs](../crates/raster/src/compositor/passes.rs)、[effects.rs](../crates/raster/src/compositor/effects.rs)、[compiler.rs](../crates/raster/src/compiler.rs) | • `mega_superapp_feed_scroll`: `main_passes 8 -> <= 3`, `buffers 4 -> 0`, `bind_groups 12 -> 0`<br>• `mega_ide_devtools_frame`: `draws 640 -> <= 220` |
| **Wave 4** | 1. `GlyphRasterizer` `scratch` 复用 + `has_color` 缓存<br>2. `fold_opacity`/`clip`/`draw_mesh_runs` 零临时分配 + `FxHashMap`<br>3. 分配探针细分与全套预算最终压紧 | [atlas/rasterize.rs](../crates/raster/src/atlas/rasterize.rs)、[atlas.rs](../crates/raster/src/atlas.rs)、[compositor/picture.rs](../crates/raster/src/compositor/picture.rs)、[compositor/clip.rs](../crates/raster/src/compositor/clip.rs)、[compositor/draw.rs](../crates/raster/src/compositor/draw.rs)、[harness/alloc.rs](../crates/raster/src/tests/harness/alloc.rs) | • `mega_atlas_and_memory_thrash`: `encode_allocs 24000 -> <= 12000`<br>• `glyph_budget_backpressure_burst`: `encode_allocs 18688 -> <= 10000`<br>• 全量稳态场景实测校准后收紧 `allocs_max` |

### 7.2 标准化验证闭环（每个 Wave 完成后必跑）

```bash
# 1. 格式、边界、Rust 测试、Clippy 与 JS/Solid 门禁（Wave 0 之后必须全绿）
cargo fmt --all -- --check
just check

# 2. L0 黄金图与全部 Raster 不变量（验证优化不破坏像素级正确性）
cargo test --locked -p raster --features bench-alloc -- --test-threads=1

# 3. 发布态 A/B 对比与预算门禁校验（每完成一个 Wave 更新一次 budgets 并校验）
python3 tools/bench-compare.py <base_dir> . --suite all --tier 1x --rounds 3 \
  --budgets tools/raster-bench-budgets.json \
  --require-warm-resources \
  --out .metrics/wave-latest.json

# 4. 真实宿主首帧验证（macOS Gallery）
IMPASTO_DUMP=/tmp/gallery-frame.png just host
```

### 7.3 工程避坑清单

1. **Disjoint `snapshot(main, area)` 绝对不能漏判 Clear 与 Blur 拓展半径**：
   - 合并条件必须同时满足：① `main` 已开启过非空已落盘 Pass（即 `self.clears` 中不再残留针对 `self.main` 的未消费 `Clear`）；② `main_pass` 尚未编码的 `dirty_areas` 与本次 `snapshot` 拓展后读取框 **`expand_pixels(dst, radius, main.area())`** 无交集。有任何不满足就保守 `finish(&self.main)`，确保绝对不出现“采样到未清屏垃圾像素”或“背景毛玻璃漏掉刚画的文字”。
2. **纯平移 `PushTransform` 折叠绝不能吞并超长列表的 `scope_blocks`**：
   - 必须设置每组上限（如 64 条绘图命令或 `Scope` 边界），确保 `scroll_10000_cards` / `mega_superapp_feed_scroll` 的粗粒度视口剔除维持高效，同时通过 L0 `sheet_core_ui` 的 `subpixel_text` 与 `transformed_text` 核验亚像素对齐。
3. **`MaskAtlas` 瓦片 `1px` gutter 与 `scissor` 隔离**：
   - 往 `MaskAtlas` 绘制每个旋转裁剪圆角或路径时，必须在 `Clip` 的绘制列表上绑定**精确落在该瓦片内部（不含 1px gutter）的硬件 `scissor`**，且首次创建或复用前必须整张 `Clear(TRANSPARENT)`，否则相邻瓦片像素会在双线性采样时互相渗色。
4. **`AttachmentPool` 阶梯桶复用需注意 `Blur` 边界采样**：
   - 当复用尺寸大于 `logical` 的池纹理作为 `Blur` 输入时，必须在 `Blur` 边界写入或 `uv_bounds` 钳位中保证不把物理纹理右下角残留旧数据采入卷积核；若做全量 `Clear(TRANSPARENT)`（当前 `effects.rs#L146` 和 `blur_pass#L371` 均已调用 `self.clear(&view)`），同时需确认 `ComputeBlur` 越界像素写保护及 `uv_bounds` 钳位均正确。
5. **`VirtualList` 修复后禁止调高 `157` 预算凑数**：
   - [toolchain.test.tsx#L176](../packages/solid-ui/src/toolchain.test.tsx#L176) 的 `157` 预算本身就是为了守住延迟样式系统的解析次数不退化；必须从 `style.rs` 消除二次解析，而不是放宽测试上限。
