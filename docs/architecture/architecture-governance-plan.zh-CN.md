# Impasto 架构治理与重构落地方案

> 基线：`feat/standard-project-templates @ 2c514e57`（`crates/embedder/src/macos/native.rs:448` 的 `clippy::unnecessary_box_pin` 已在工作区处理）
> 规模：约 28 万行生产 Rust、5.8 万行 Rust 测试、3 万行 TS 库（glisse / sakuga 等）
> 用途：本文是后续分阶段重构的**唯一执行依据**。每项任务都写明证据状态、改动范围、实施步骤和验收标准，可逐项独立提交。

---

## 1. 目标与原则

### 1.1 目标

1. **按不变量建模**：push/pop 配对、单位约定、surface 生命周期、共享资源租约这类约定，改由类型或单一实现来保证，不再依赖注释和多处手工同步。
2. **按帧预算度量**：在已有基准之上，补充“稳态零分配”“每帧复杂度”“p50/p99 帧时间”这类可以回归的断言。性能改造必须有实测收益才能合入。
3. **生命周期纪律**：消除“早退导致泄漏”“在 borrow 期间调用 JS 引发重入失败”“latch 未用 RAII 保护”这三类模式。

### 1.2 不做的事

- 不为了内部组织新建 crate（遵循 [framework-refactoring-plan.md](framework-refactoring-plan.md) 中三个条件必须同时满足的政策）。
- 不为了减少 `unsafe` 或全局表而迁移现有 FFI 实现。现有实现保留为基线，只有经过测量的收益才能替换它（[AGENTS.md](../../AGENTS.md) Rule 4）。
- 不做合并估期。每项任务单独提交，单独过闸门。

---

## 2. 证据状态与执行规则

### 2.1 证据状态

| 状态 | 含义 | 进入实施的门槛 |
|---|---|---|
| 🟢 **已复现** | 已由测试或实验稳定复现 | 可以直接修复，修复时必须附回归测试 |
| 🔵 **已观察** | 源码事实成立，影响路径已核对，但尚未复现 | 先写一个失败测试，再修复 |
| 🟡 **待验证** | 推导链存在缺口 | 只做调查，**不修改实现** |
| ⚪ **候选方案** | 改进思路，收益还没测过 | 先测基线，再做 A/B 对比 |

### 2.2 执行规则

1. **每个 PR 都必须先过 `just check`**。凡是改动调度、vsync、surface、队列相关文件，还必须额外跑 `just vsync-check`。
2. **P0 结论至少要达到 🔵**，并且要完成生产调用链追踪：数据在哪里产生、被谁消费、消费方是否在生产路径上。
3. **修复方案必须列出**被修改数据承担的全部其他职责，以及它的全部消费方。
4. **涉及第三方运行时**（QuickJS、Skia、EGL、Vulkan）的内存安全结论，必须引用该运行时源码里的引用、标记、释放路径，或者给出 sanitizer 复现。`ffi-counters` 的计数**不能**作为内存安全的证据。
5. **关于仓库现状的断言**（“已有 X”“没有 X”）必须附上检索依据。
6. **FFI 改动**必须覆盖 [AGENTS.md](../../AGENTS.md) Rule 5 的完整矩阵：异常传播、getter 重入、GC/finalizer、跨 context 隔离、VM 拆除后重建、线程交接、关闭清理、早退释放。
7. **性能改动**必须把计时和计数分开跑，用同机、同工具链、交错执行的 release A/B 对比，同时报告中位数和尾延迟。

---

## 3. 现状评估

### 3.1 量化快照

| 指标 | 数值 | 判断 |
|---|---|---|
| 生产 Rust 文件 / 行数 | 680 / 279,207 | — |
| `src/` 内的测试代码 | engine ≈14.6k、runtime-js ≈8.8k、raster ≈3.6k（另有 golden PNG/TTF） | 绕过了行数预算，拖慢 `--lib` 增量编译 |
| 生产路径 `unwrap` / `expect` / `panic!` | 9 / 33 / 12 | 良好（`clippy::unwrap_used = deny`） |
| `unsafe` 次数 / `SAFETY:` 注释数 | 1289 / 1010 | 基本都有文档 |
| `unsafe impl Send/Sync` | 15 处 | 集中在 GPU / EGL / MMKV / vsync |
| 生产 `thread_local!` | 16 处 | `engine/tree/hit/math.rs` 的 `CLIP_PATH_CACHE` 属于隐藏状态 |
| 超过 150 行的函数 | ≥ 60 个，最长为 `style::apply_value`（464 行） | 只有文件预算，没有函数预算 |
| 热 crate 中的 SipHash 容器 | engine ≈30、scene / raster / js ≈25 | 键类型混杂（整数 ID、`String`、`Arc<str>` 都有） |
| 已有基准 | 26 个 `bench_*`（calls、list_scroll / _8px、gc_animation、text_shaping / playback、partial_redraw、dynamic_shader_partial、layout_core、tailwind_class_mount、reactive_matrix、memory_10k_nodes 等） | 覆盖面足够；缺的是零分配和复杂度方面的断言 |
| 依赖重复 | `hashbrown` ×4（原 `rustls-platform-verifier` 0.6 与 0.7 并存已通过全平台统一 `rustls` + `webpki-roots` 清零） | 增大二进制体积 |
| `just check` 基线 | [native.rs:448](../../crates/embedder/src/macos/native.rs#L448) 的 `clippy::unnecessary_box_pin` 已处理 | 后续每个 PR 提交前以 `just check` 全绿为门禁 |
| `just vsync-check` | ✅ 通过（377,484 个不同状态） | — |
| TLA+ `sync_commit` | [SKILL.md](../../.agents/skills/verify-vsync-ownership/SKILL.md) 中记录的 SHA 在 git 历史中不存在 | 覆盖漂移检查无法执行，见 T3.4 |

### 3.2 系统性问题

**S1. push/pop 配对是“注释契约”，由 4 个消费方各自实现。**
[command.rs:158](../../crates/engine/src/scene/command.rs#L158) 约定：非法 blur 和 SrcOver blend 不压栈，也不消耗 pop。目前有 4 个地方各自实现这条约定：

- 回放：[commands.rs:554, 642](../../crates/engine/src/raster/playback/commands.rs#L554)
- 元数据：[layer.rs](../../crates/engine/src/scene/layer.rs)（`compute_picture_meta`）
- damage：[damage.rs:900](../../crates/engine/src/raster/damage.rs#L900)
- 扁平录制：[layers.rs](../../crates/engine/src/tree/record/layers.rs)

其中扁平录制对滚动驱动的 blur 值没有过滤，与约定不一致。生产渲染走的是 `record_layers()` 加图层回放，不受影响。

**S2. 生命周期缺少 RAII。**
在 runtime-js、javascript、engine、cli 中反复出现以下三种模式：在 borrow 期间调用用户 JS；`?` 早退跳过清理；先改 A 再改 B，B 失败后状态不一致。

**S3. 热路径缺少帧预算意识。**
具体表现为：每帧全量重建或克隆、O(N²) 扫描、缓存写满后直接 `clear()`、伪 SoA（`Vec<Option<Box<T>>>`）、GPU 同步等待。

**S4. AGENTS.md Rule 3（按规范路径协调共享资源）有缺口。**
涉及 Android 密钥存储、HTTP 断点续传旁文件、CookieJar、mmkv、DevTools 发现文件、CLI 文件锁，以及 `canonical_directory_key` 的两份实现。

**S5. 契约重复导致漂移。**
shader 契约有两份；不透明度单位不统一；三套动画属性枚举；`PropId` 手写了 5 遍；Apple compositor 有两份（原 HTTP / WebSocket 的 iOS `NSURLSession` 双实现已统一收敛为全平台 `openwire 0.1.3 + rustls` 与 `tokio-tungstenite + rustls`，详见 [network-tls-stack.md](network-tls-stack.md)）。

**S6. 守卫自身在漂移。**
TLA+ 基线 SHA 失效；`check-javascript-boundaries.py` 中有一个变量名错误；行数预算排除了测试文件。

---

## 4. 问题登记册

> 编号前缀：ENG-T（engine tree）、ENG-S（engine scene/motion/text/canvas）、RAS（raster/shader）、JS（javascript/reactive/macros）、RT（runtime-js/testing）、EMB（embedder）、TC（toolchain/style/protocol/tools）、PKG（packages）。各前缀对应的代码目录见文末附录。

### 4.1 P0

| ID | 问题 | 状态 | 证据 |
|---|---|---|---|
| PKG-01 | Android `StoragePlugin` 中，每个窗口有自己的 executor，并发执行 `getOrCreateMasterKey` 时，后写入的主密钥会覆盖先写入的，已加密的 MMKV 将无法读取。`getOrCreateKey` 的 Keystore alias 也是先检查后创建，同样没有协调，而且不同存储 ID 可能共用同一个 alias | 🔵 | [StoragePlugin.kt:39](../../packages/storage/android/src/main/kotlin/dev/impasto/plugins/storage/StoragePlugin.kt#L39)（每个 host 一个 executor）、[:173](../../packages/storage/android/src/main/kotlin/dev/impasto/plugins/storage/StoragePlugin.kt#L173)（alias）、[:261-278](../../packages/storage/android/src/main/kotlin/dev/impasto/plugins/storage/StoragePlugin.kt#L261-L278)（主密钥） |

### 4.2 P1

| ID | 子系统 | 问题 | 状态 |
|---|---|---|---|
| EMB-01 | embedder | 无 surface、未暂停、有截止时间到期时，UI 线程会以 0 ms 间隔重复投递 Deadline。`next_wake_ms()` 合并了 JS timer、手势、列表可见性三类截止时间，而无 surface 分支只推进 motion | 🟢 |
| PKG-03 | http | `Destination::reserve` 只锁定了目标文件，`.part` / `.part.validator` 断点续传旁文件没有纳入租约，违反 Rule 3 | 🔵 |
| PKG-02 | http | `CookieJar` 注册表用原始 `PathBuf` 作键，没有经过 `CanonicalPathRegistry`；每个 jar 起一个线程，关闭时不 flush | 🔵 |
| PKG-04 | storage | `mmkv-sys` 注册表在 APFS 大小写不敏感时会冲突；持有全局锁执行 C++ `open_handle` | 🔵 |
| PKG-05 | websocket | 在 Tokio 任务里调用阻塞的 `std::sync::mpsc::SyncSender::send`（[socket.rs:914-956](../../packages/websocket/rust/src/socket.rs#L914-L956)） | 🔵（源码已核对） |
| PKG-06 | websocket | 非 iOS 平台没有连接超时，也没有预分配帧大小上限；iOS 的 Open / Terminal 事件可能被 `try_send` 丢弃；`events()` 忽略 `CancelToken` | 🔵 |
| PKG-07 | storage | 主密钥以 hex JSON 形式跨桥传递且没有清零；`re_key` / `sync_store` / `trim` 等重型操作同步跑在 JS 线程 | 🔵 |
| PKG-08 | file-system / sqlite | `read` / `read_text` / `query` 没有大小上限；`read_stream` 每个 chunk 都调度一次 blocking 任务；`open_file` 先检查再打开（TOCTOU） | 🔵 |
| PKG-09 | webview (Android) | JSON 解析异常未捕获；`clearData` 会清除所有窗口的全局 cookie 和存储；`loadUrl` 没有 scheme 白名单 | 🔵 |
| PKG-10 | sakuga | 根导出包含 621 KB 内联 WebP/SVG；`OffscreenCanvas` 缓存没有上限 | 🔵 |
| JS-02 | javascript | descriptor 的 getter/setter 在 `&&` 短路时泄漏 `desc.setter`，[proxy.rs:312](../../crates/javascript/src/runtime/quickjs/store/proxy.rs#L312) 与 [produce.rs:488](../../crates/javascript/src/runtime/quickjs/store/produce.rs#L488) 两份复制代码都有 | 🔵 |
| JS-03 | reactive | 节点销毁后、下次重跑前，`async_errors` 里滞留的错误值没有清理（重跑和 VM teardown 时已有清理） | 🔵 |
| JS-04 | reactive | `propagating_async_error` 是全局 bool，被 catch 之后会让后续的同步错误走错路由 | 🔵 |
| JS-05 | javascript | `resource::stop` 吞掉了不可捕获的中断 / OOM 异常 | 🔵 |
| JS-06 | javascript | `EdgeMut` 没有实现 `Drop`，panic 时 `deferred_free` 泄漏；`finalize_managed` 在 hook panic 后跳过 edge 释放 | 🔵 |
| JS-07 | javascript | `selector_call` 在 `on_cleanup` 返回 `Err` 时没有回滚订阅 | 🔵 |
| RT-01 | runtime-js | list 的 cell 退役、list 卸载、`pool.clear` 期间持有 `with_list_mut` / `borrow_mut`，却在此时执行用户 JS（`onCleanup` / `onBlur`），重入时报 `TypeError`，异常还被 `rollback_cell` 吞掉 | 🔵 |
| RT-02 | runtime-js | `playTimeline` 在 `decode_spec` 之后的参数解析失败时，motion value 和 binding 泄漏 | 🔵 |
| RT-03 | runtime-js | `insert` / `detach` / `reconcile_range` 先修改 `engine::Tree`，再执行可能失败的 `retain_*`，失败后镜像树永久不一致 | 🔵 |
| RT-04 | runtime-js | `ListStore.updateMany` / `batch` 抛异常时没有 flush，而且在 borrow 期间调用用户 updater | 🔵 |
| RT-05 | runtime-js | `bind_lists` 的回滚不对称：一个列表的回调失败，会回滚另一个列表新绑定的 cell，而已退役的 cell 无法恢复 | 🔵 |
| RT-06 | runtime-js | `bind_canvas` 失败路径泄漏 reactive owner | 🔵 |
| RT-07 | runtime-js | 帧时钟在手势回调之后才更新；`deliver_errors` / 本地 I/O 之后，以及 `settle_timelines` 之后，都缺少 microtask 检查点 | 🔵 |
| RT-08/09/10 | runtime-js | Canvas 2D 每次调用都分配 `String` / `GcRoot`；`set_prop_id` 重复查找 3–4 次；每个事件创建 3 个闭包；没有 overlay 时仍然走 overlay turn | 🔵 / ⚪ |
| ENG-T-08 | engine | 列表 Fenwick 树遇到 NaN 时 `sizes` 与 `prefix` 脱节；写入 +inf 后污染之后的所有前缀和 | 🔵 |
| ENG-T-01/02/04/07/09 | engine | `platform_view_conflict` 每帧 2 次全树遍历；`subtree_has_platform_view` 复杂度 O(L·P·D)；`runs.retain` 复杂度 O(N²)；节点退役时全表扫描；任意结构变化都会重跑 `order_constraints` | 🔵 / ⚪ |
| ENG-T-10 | engine | `CLIP_PATH_CACHE` 是 TLS 隐藏状态，满 64 条就清空，每次都对整段 SVG 字符串做哈希；Polygon 每次 hit-test 都重新建 Path | 🔵 |
| ENG-S-01 | engine | `MotionGraph` 不复用墓碑槽位，`extract_subgraph` 每次克隆整个稀疏数组 | 🔵 |
| ENG-S-03 | engine | `Edit::Composing(None)` 的文档写“提交”，实现是“删除”（Android / macOS 依赖的是删除语义） | 🔵 |
| ENG-S-04/05 | engine | 弹簧参数非法时永不收敛、无限顺延；Decay 回弹用绝对时间计算，导致位置跳变；NaN 处理有缺口 | 🔵 |
| ENG-S-08 | engine | `TextEditor` 在设置 `max_length` 时，每次编辑都深克隆整个编辑器（包括 undo/redo 栈）；`checkpoint()` 在内容没有变化时也会清空 redo | 🔵 |
| RAS-02 | raster | Android EGL 在 `make_current` 之前就执行离屏 GPU 工作；`open_with_context` 没有 pbuffer 回退 | 🔵 |
| RAS-03 | raster | AHB 导入时每帧同步执行 `vkWaitForFences(u64::MAX)`，并创建和销毁一次 command buffer 与 fence | 🔵 |
| RAS-05 | raster | `DropShadow` / `ColorFilter` 的 `saveLayer` 不带 bounds；`Blend` / `BackdropBlur` / `BackdropMaterial` 错误地关闭了 culling | 🔵 |
| RAS-06 | raster | `LinearFloat` GPU view 实际分配 8-bit 纹理；每帧 CPU 光栅化后上传，并且无条件让 retained backing 失效 | 🔵 |
| RAS-07 | raster | `pipeline_cache/bridge.cpp` 硬编码 64 位结构布局（armv7 编译失败）；preload 完成后仍在渲染线程同步执行 `fs::read`；`extern "C"` 中有 `unwrap`；preload 线程分离运行，没有 join | 🔵 |
| RAS-08 | raster | `sample_compositor_tracks` 每个 tick 重建 `LayerBoundsCache` 并扫描 shader 子串 | 🔵 / ⚪ |
| EMB-02 | embedder | `compositor_animation::stop` 会把已退役的 SurfaceId 恢复为活跃 | 🔵 |
| EMB-04 | embedder | macOS 的 `ACTIVE` / `WINDOWS.last()` 是单例，多窗口时路由错误 | 🔵 |
| EMB-05 | embedder | DevTools 发现文件按 `{pid}.json` 命名，同一进程多窗口时互相覆盖，关闭时互相删除 | 🔵 |
| EMB-06 | embedder | 已取消的计时器仍滞留在 OS 队列中，Android 的 timerfd 被空唤醒 | 🔵 |
| EMB-07 | embedder | `AdpfHint` 持锁执行 binder IPC，UI、Raster、Platform 三个线程都会争这把锁 | 🔵 |
| EMB-08 | embedder | `DiskImageCache` 在同一把锁下执行完整读写、`sync_all` 和 `trim`；远程获取的 32 条锁分片在整个下载期间一直被持有 | 🔵 |
| EMB-09 | embedder | main 线程与 Raster 线程之间同步等待；watchdog 没有覆盖 surface 打开和退役 | 🔵 |
| TC-02/03/04 | toolchain | Tailwind 在构建期的解析结果被丢弃；`WatchLinker` 遇到编译错误就丢弃增量图，hot 模式下禁用 ModuleCache；每个模块做 3 次 semantic 分析，链接产物被解析 2 次 | 🔵 / ⚪ |
| TC-05 | cli | `configure_android` 把 package 直接拼进 `sh -c`，本地没有校验 | 🔵 |
| TC-06/18 | cli | `plugins.lock` 绕过了 `file_lock`；持久化哈希使用 `DefaultHasher`；`inputs.hash` 漏掉部分输入 | 🔵 |
| TC-07 | cli | SDK 安装允许 http；`--archive` 不做校验；先检查后加锁，存在竞争 | 🔵 |
| TC-08 | cli | `canonical_resource_path` 吞掉所有错误，遇到 `..` 就停止规范化 | 🔵 |
| TC-09 | cli | `set_current_dir` 修改进程全局状态；`thread_local!` 标志在 panic 时不会恢复 | 🔵 |

### 4.3 P2 / P3 待办池

| 子系统 | 条目 |
|---|---|
| engine | RAS-01 扁平录制与 push/pop 约定不一致（🔵，仅影响测试和检查输出）；ENG-S-02 不透明度单位跨路径不一致；ENG-S-06 `CompositorProgramRunner::sample` 每帧分配；ENG-S-07/13 scene/canvas 的 SipHash 与 O(N²)；ENG-S-09 UTF-16 / 字素索引反复扫描，snap 方向不一致；ENG-S-10 三套属性枚举与两份 transform 写回；ENG-S-11 `timeline.rs::tick` 289 行，Keyframes 没有校验；ENG-S-12 canvas 边界 bug（Deadline 溢出、`save` 失败后状态不一致、stroke 溢出、引号字体名）；ENG-S-14 `compute_picture_meta` 340 行；ENG-S-15 数据表示重复；ENG-S-16/RT-16 测试留在 `src/`；ENG-S-17 `ImageCensus` 放错模块，bitflags 是手写的；ENG-S-18/19/20 杂项；ENG-T-05 伪 SoA；ENG-T-06 SipHash；ENG-T-11~15 增量布局陷阱与缺少二级索引；ENG-T-16 `apply_layer_patches` 中未检查的下标访问；ENG-T-17 latch / NaN 边界；ENG-T-18/19 超长函数与 API 泄漏 |
| raster | RAS-04 整屏 blit（局部 blit 有前置条件）；RAS-09 damage 只合并成单个矩形；RAS-10 shader 契约重复，使用子串判断；RAS-11 Android GLES 没有 retained backing，Vulkan 每帧 3 次 submit；RAS-12 色彩空间插值不一致；RAS-13 superellipse / 内阴影没有缓存；RAS-14 文本缓存腰斩式淘汰，caret 计算重复建 paragraph；RAS-15 字体 `sweep` 是空操作；RAS-16 HiDPI 取整策略不一致；RAS-17 `MonoShaper` 和 golden 资源在 `src/`；RAS-18 绘制循环中的分配，O(n) 淘汰；RAS-19 超长函数 |
| javascript | JS-08 `call_safe_binding` 的 FFI 开销（⚪，作为实验）；JS-09 store 读路径重复查找；JS-10 `value_identity` 对 float64 取值错误；JS-11 codec 中两次 UTF-8 转换；JS-12 `bound_fn` 双 Vec；JS-13 数组截断复杂度 O(old_len)，`JS_SetLength` 的错误被忽略；JS-14 每次 dealloc 后都轮询 GC 阈值；JS-15 store 子 proxy 强缓存；JS-16 SipHash / O(depth²)；JS-17 OOM 与 DISPOSED 检查；JS-18 宏在 `OnceLock` 之前就分配；JS-19/20 超长函数与杂项 |
| runtime-js | RT-11 ListStore 多次提交，类型/span 的顺序问题；RT-12 子节点列表三重镜像；RT-13 O(N²) 退役与 rAF；RT-14 双层字符串分发；RT-15 `PropId` 手写 5 遍；RT-17 超长函数；RT-18 `Dom::clear` 漏清 `signal_hashes`；RT-19 声明漂移与重复；RT-20 在 paint 过程中同步执行 `commit_pending` |
| embedder | EMB-03 TOUCH_VSYNC 与 Raster token 的交错（🟡）；EMB-10 队列没有上限；EMB-11 关闭窗口后仍在解码动画，`MigratedUi` 关闭时可能在错误线程析构；EMB-12 JNI 线程附着与异常清理；EMB-13 暂停时仍 arm vsync 并执行帧；EMB-14 持锁执行回调；EMB-15 跨平台重复；EMB-16 `DiagnosticsStore` / `UiEngine` 上帝结构；EMB-17/18 超长函数与杂项 |
| toolchain | TC-10 手写 XML / TOML / xcconfig；TC-11 `root` 变量名错误（🟢）；TC-12 async hook 中执行阻塞 IO，按子串嗅探 JS；TC-13 两套协议的端序与版本策略不一致；TC-14 符号化时两次解析 source map；TC-15 Tailwind 缓存悬崖；TC-16 测试运行器重复注册插件；TC-17 Darwin 复制静态库，Gradle 靠抓取输出判断；TC-19 `#![allow(dead_code)]` 泛滥，模板靠字符串拼接；TC-20 超长函数；TC-21 Python 工具健壮性；TC-22 测试组织与重复类型 |
| packages | PKG-11 sqlite 线程数与 `key_digest`；PKG-12 Argon2 没有并发限制，PBKDF2 没有下限；PKG-13 插件契约不一致；PKG-14 HTTP 双实现；PKG-15 image-picker / camera 缓存清理没有协调；PKG-16 geolocator 槽位泄漏；PKG-17 glisse 在 pointer move 时重建动画图并重新解析颜色；PKG-18 sakuga 粒子与帧回调分配；PKG-19 ABI 版本缺失，超长函数；PKG-20 每个插件各自的线程池 |

### 4.4 待验证项

| ID | 假设 | 当前缺口 |
|---|---|---|
| JS-01 | 自环 store 加上被保留的 draft，在循环回收时可能发生 UAF | QuickJS Proxy 会对 target 执行 `js_dup` 并在 `js_proxy_mark` 中标记（[produce.rs:40](../../crates/javascript/src/runtime/quickjs/store/produce.rs#L40) 调用了 `JS_NewProxy`）。存活的 draft proxy 可能会让 raw 复活。目前没有复现 |
| EMB-03 | Android 的 `primeTouch` / TOUCH_VSYNC 可能与 Raster token 及排队中的 `scheduleFrame` 交错，产生幽灵 token | Rust 实际转发的是原 pending token。TLA+ 模型没有覆盖 `primeTouch` |
| TLA+ 覆盖 | 模型是否准确覆盖当前所有被覆盖文件 | 基线 SHA 失效，覆盖漂移检查无法执行 |

---

## 5. 落地计划

> 每个阶段内的任务互相独立，可以并行，各自提交。阶段之间的依赖已在说明中标出。所有 PR 提交前须通过 `just check`。

### Phase 1 — 已确认的高优先级缺陷

#### T1.1 PKG-01 Android 密钥创建的跨窗口协调
- **状态**：🔵
- **范围**：[StoragePlugin.kt](../../packages/storage/android/src/main/kotlin/dev/impasto/plugins/storage/StoragePlugin.kt)
- **步骤**：
  1. 在 `companion object` 中建立进程级锁表，键分为两类：`(prefsName, service, id)` 用于主密钥，`alias` 用于 Keystore key。
  2. `getOrCreateMasterKey`：加锁后先读取，存在就直接返回；不存在则生成、写入、再读回确认。
  3. `deleteMasterKey` 使用同一把锁。
  4. `getOrCreateKey`：在 alias 锁内执行“检查 Keystore 中是否存在 → 生成”。
  5. 生成后对原始 `ByteArray` 执行 `fill(0)`。
- **不在本任务内**：GCM AAD（放在 T6.14，涉及持久化格式迁移）；`when-unlocked` 降级时的信号。
- **验收**：
  - 两个 plugin 实例并发调用 `getOrCreateMasterKey(service, id)`，返回完全相同的密钥；同理验证 alias 场景。
  - 删除与创建并发时，最终状态一致。
  - 尽可能在真机上做双窗口验证。
- **风险**：低。锁只在密钥创建、删除时持有，不在加解密的热路径上。

#### T1.2 EMB-01 无 surface 时的截止时间推进
- **状态**：🟢
- **范围**：[frame_cmds.rs:129-138](../../crates/engine/src/host/runtime/frame_cmds.rs#L129-L138)、[host.rs:1000-1038](../../crates/engine/src/host/runtime.rs#L1000-L1038)（`refresh_wake`）、[session.rs:773-799](../../crates/javascript/src/session/player/session.rs#L773-L799)（`next_wake_ms`）、`engine::session::Session` trait
- **步骤**：
  1. 把 `next_wake_ms()` 拆分成三个来源，在 Session trait 上分别暴露：script timer、手势 deadline、列表可见性 deadline。
  2. 为无 surface、未暂停状态制定显式契约，每类来源只能二选一：**推进**（由对应入口实际消费）或**排除**（不参与 `refresh_wake` 的计算）。
     - script timer：推进。调用 `advance_script_deadline`，并包在 `session_call` 中。
     - 手势 deadline：实现时先确认是否有不依赖布局的消费入口。有就推进，没有就排除，等 surface 恢复后再处理。
     - 列表可见性：排除（它依赖布局和视口）。
  3. 把 `advance_motion_deadline` 也包进 `session_call`。
  4. `refresh_wake` 按上述契约组合截止时间。
- **验收**：
  - 用 `ManualTaskRunner` 固定时钟，三类来源分别到期：每类最多处理 1 次 Deadline，不出现 0 ms 重复投递。
  - script timer 在无 surface 时实际触发 1 次。
  - surface 恢复后，被排除的来源按时触发。
  - `just vsync-check` 通过。如果 TLA+ 模型涉及 wake 路径，要同步更新模型。
- **风险**：中等。改变了后台 JS timer 的触发时机，必须在 PR 描述中写明契约。

---

### Phase 2 — 证据明确的单点修复

| 任务 | ID | 状态 | 范围 | 步骤 | 验收 |
|---|---|---|---|---|---|
| T2.1 | PKG-03 | 🔵 | [transfer.rs:283-300](../../packages/http/rust/src/transfer.rs#L283-L300)（及 `:513-520`、`:810-818`）；`crates/impasto` 的 `CanonicalPathRegistry` | 给 `CanonicalPathRegistry` 增加多键原子 reserve：在同一个锁内一次性 reserve dest、`.part`、`.part.validator` 三个规范路径，任一冲突就全部回滚，`Drop` 时全部释放。规范化必须在拼出 `scoped` 路径之后进行 | 当 `a.bin` 以 resume 模式活跃时，reserve `a.bin.part` 和 `a.bin.part.validator` 失败，符号链接别名同样失败；租约释放后可以成功 reserve |
| T2.2 | TC-11 | 🟢 | [check-javascript-boundaries.py:1152](../../tools/check-javascript-boundaries.py#L1152) | `root` 改为 `ROOT`；在 `just boundaries` 中加入 `pyflakes tools/` | 构造缺失 workspace 成员的 fixture，能报出正确的路径 |
| T2.3 | JS-02 | 🔵 | [proxy.rs:312](../../crates/javascript/src/runtime/quickjs/store/proxy.rs#L312)、[produce.rs:488](../../crates/javascript/src/runtime/quickjs/store/produce.rs#L488) | 抽出共享的 `build_js_descriptor`，无论成功失败都消费或释放 getter 和 setter | 在堆限制下对 getter/setter 属性调用 `Object.getOwnPropertyDescriptor`：异常正确传播，VM 拆除干净 |
| T2.4 | PKG-05 | 🔵 | [socket.rs:914-960](../../packages/websocket/rust/src/socket.rs#L914-L960) | 改用 `tokio::sync::mpsc`，阻塞的传输循环一侧用 `blocking_recv` | 传输端卡住时连续入队超过 `CMD_CHANNEL_CAP + 10` 条命令再调用 `close()`：其他 Tokio 任务仍能响应，转发任务能正常退出 |
| T2.5 | TC-05 | 🔵 | [devtools.rs:250-260](../../crates/cli/src/diagnostics/devtools.rs#L250-L260) | 函数内部校验 package（`^[A-Za-z][A-Za-z0-9_]*(\.[A-Za-z][A-Za-z0-9_]*)+$`）和 token（hex） | 拒绝 `com.a;id`、`com.a$(id)`、非 hex 的 token |
| T2.6 | TC-08 | 🔵 | [file_lock.rs:47-60](../../crates/cli/src/project/file_lock.rs#L47-L60) | 先做词法归一化（去掉 `.`，处理 `..`），fallback 分支只容忍 `NotFound`，其他错误一律传播 | `real/missing/../lock` 与 `real/lock` 得到同一把锁；无权限时返回错误 |
| T2.7 | ENG-T-08 | 🔵 | [layout.rs:116-124](../../crates/engine/src/tree/list/driver/layout.rs#L116-L124)、[prefix.rs:115-128](../../crates/engine/src/tree/list/prefix.rs#L115-L128) | 测量值必须满足 `is_finite() && >= 0`，否则回退到估算值；`PrefixHeights` 改为基于 `set` 语义，非有限的 delta 直接拒绝 | 依次输入 NaN、+inf、-10 之后，再做有限值更新，`total()` 和 `find_index()` 结果精确 |
| T2.8 | ENG-T-16 | 🔵 | [retained.rs:470](../../crates/engine/src/tree/record/retained.rs#L470)（及 `:567`、`:573`）；[layout_arena.rs:240](../../crates/engine/src/tree/layout_arena.rs#L240)（及 `:334`） | 下标访问改用 `get` / `get_mut`，不一致时让 retained 失效并回退到完整录制；删除 `hoisted_count`，改用 `containing.is_empty()` 判断 | 往 patch 里注入失效的 NodeId，能回退且不 panic |
| T2.9 | RAS-07 | 🔵 | [bridge.cpp:12-19](../../crates/engine/src/raster/pipeline_cache/bridge.cpp#L12-L19)、[mod.rs:519](../../crates/engine/src/raster/pipeline_cache/mod.rs#L519)（及 `:733`、`:794`、`:899`） | static_assert 只在 64 位下生效；`sk_data?`；preload 完成后不再执行 `fs::read`；持有 preload 线程的 `JoinHandle`，在 `Drop` 时 join | armv7 交叉编译通过；preload 完成后冷 key 未命中时没有 `fs::read`；关闭后没有残留线程 |
| T2.10 | EMB-05 | 🔵 | [discovery.rs:45-58](../../crates/engine/src/host/diagnostics/discovery.rs#L45-L58)；CLI 扫描端 | 文件名改为 `{pid}-{port}.json`，CLI 同时兼容旧命名 | 同一 pid 注册两个端口，删除其中一个后另一个仍然存在 |
| T2.11 | TC-07 | 🔵 | [sdk.rs:212-264](../../crates/cli/src/project/sdk.rs#L212-L264) | 先获取 `SdkInstallGuard`，再检查缓存，拿锁后二次检查；`IMPASTO_SDK_BASE_URL` 只允许 https 或 loopback；`--archive` 改为流式解压，并支持可选的 `--sha256` | http 地址被拒绝；并发安装只下载一次 |

---

### Phase 3 — 待验证项调查与协议一致性

#### T3.1 RAS-01 扁平录制与 push/pop 约定对齐
- **状态**：🔵（只影响测试和检查用的 `Tree::record()` 输出，没有非测试调用方）
- **约束**：零值 blur 图层承载滚动绑定（[compositor_motion.rs:461](../../crates/engine/src/tree/compositor_motion.rs#L461) `ScrollTargetProp::BlurSigma => layers.blur?`），**不能**在图层推导阶段（[layers.rs:713-723](../../crates/engine/src/tree/record/layers.rs#L713-L723)）过滤零值。
- **步骤**：
  1. 只在扁平命令发射时（`push_effect_layers` 的扁平输出分支）跳过非法 blur，并且不计入 `pushed`。
  2. 为 4 个消费方（回放、`compute_picture_meta`、`damage.rs:900`、扁平录制）补一致性测试：对同一段 Command 序列，四方的压栈和出栈行为必须一致。
  3. **不改变**现有的 push/pop 协议语义。
- **验收**：用现有滚动合成测试的场景，确认合成轨道数和滚动绑定数保持不变，扁平输出中零值 `PushBlur` 为 0；raster 滚动合成像素测试通过。

#### T3.2 JS-01 store draft GC 调查
- **状态**：🟡
- **步骤**：构造以下场景：自环 store、`produce` 中把 draft 保存到全局、多轮 `run_gc`、清掉 draft 后再跑 GC、VM 拆除后重建。分别在 ASan 和 QuickJS debug 断言构建下运行。
- **退出条件**：有可靠复现，才进入所有权模型修改（候选方向：让 draft 持有 primary proxy）；没有复现则关闭并记录推导依据。期间**保持现有所有权实现**。

#### T3.3 EMB-03 Android 触摸 vsync 状态机验证
- **状态**：🟡
- **步骤**：在 [VsyncOwnership.tla](../../tools/vsync-ownership/VsyncOwnership.tla) 的 `HostClock` 中加入 `primedByTouch` 和 TOUCH_VSYNC 的转发语义，覆盖它与 Raster token、排队中的 `scheduleFrame`、`cancel_if_token` 的交错。
- **退出条件**：模型给出违反 `HostNoPhantomToken` 的反例才修改实现；否则记录为已证伪。**不能**单方面忽略触摸回调，那样可能丢帧。

#### T3.4 TLA+ 覆盖复核与基线更新
- **步骤**：逐个文件核对 [VsyncOwnership.tla](../../tools/vsync-ownership/VsyncOwnership.tla) 对 [SKILL.md](../../.agents/skills/verify-vsync-ownership/SKILL.md) 中所列覆盖文件的建模，补齐缺失的部分，`just vsync-check` 通过后再把 `sync_commit` 更新为当前 SHA。
- **验收**：覆盖漂移检查（`git diff <sync_commit>..HEAD -- <covered files>`）可以执行。

---

### Phase 4 — 生命周期与异常传播治理

> 闸门：每项都要覆盖 [AGENTS.md](../../AGENTS.md) Rule 5 的完整矩阵，并附专门的回归测试。

| 任务 | ID | 改造方式 | 关键测试 |
|---|---|---|---|
| T4.1 | RT-01 | 采用“摘下数据 → 释放 borrow → 调用 JS”的方式：在 `with_list_mut` / `clear_all` 内只弹出 `SlotCell` 并取出 EdgeSlot，`set_attached`、`detach_node`、`reactive::write`、`dispose_owner` 都在 borrow 之外执行；拆分 `rollback_cell`（保留原始异常）与 `dispose_cell`（传播或记录清理过程中的异常）；去掉清理路径上的 `let _ =` | cell 的 `onCleanup` 中读写视口、调用 `pool.clear()`；`onBlur` 中操作视口；cleanup 抛异常时异常能传播 |
| T4.2 | RT-02 | `opts` 解析和 `ctx.promise()` 提前到 `decode_spec` 之前；`owned_values` / `owned_bindings` 用 `Drop` guard 保护，成功后才解除 | 传入非法的 `startPolicy` / `frameRate` 后，`test_motion_counts()` 回到 0 |
| T4.3 | RT-06 | `bind_canvas` 增加 OwnerGuard | `paint_effect` 失败或 `bindCanvas` 不归属任何 owner 时，`test_reactive_slots()` 回到基线 |
| T4.4 | RT-03 | 修改 `engine::Tree` 之前先预置 EdgeSlot 并校验句柄，`tree.*` 失败时回滚；`retain_range` 改为增量 diff | 故障注入后 `test_verify_topology()` 通过；`list_ffi_counts` 中 edge 的增删次数不增加 |
| T4.5 | RT-04 | `apply_single_update` 在 borrow 内读出当前值，释放后调用 updater，再重新 borrow 写回；`updateMany` / `batch` 抛异常时先 flush 或回滚再返回 | 第 2 项 updater 抛异常后，store 与渲染结果一致；updater 内读写 store 不会触发 borrow panic |
| T4.6 | RT-05 | 每批 cell 绑定成功后立即写入 `list.cells`；用户通知回调在所有批次提交之后统一派发 | 列表 B 的 `onEndReached` 抛异常，列表 A 完好 |
| T4.7 | RT-07 | `set_clock` 移到 `dispatch_gestures` 之前，时间值先取整并检查有限性；`deliver_errors` / 本地 I/O 之后、`settle_timelines` 之后，在有待处理任务时执行 microtask 检查点 | 手势回调中读到的 `performance.now()` 是本帧时间；同一帧内 `.finished.then` 能执行 |
| T4.8 | JS-03 | `reactive` 新增 `Backend::on_node_disposed` hook，节点销毁时清理该节点的 `async_errors` 项 | 一万个可销毁 root 中的异步 memo 失败后，错误值被回收 |
| T4.9 | JS-04 | `propagating_async_error` 改为保存具体的错误值，并在每次调用退出时清除；判断时用 `JS_IsStrictEqual` 比较 | catch 住异步错误后，再抛出的同步错误能正常上报 |
| T4.10 | JS-05/07 | `resource::stop` 对不可捕获异常走 `route_current_exception`；`selector_call` 在 `on_cleanup` 返回 `Err` 时执行 `run_unsub`，订阅条件改为 `listener < DISPOSED` | abort 监听器超时或 OOM 时，中断能被保留；DISPOSED owner 下的订阅计数回到 0 |
| T4.11 | JS-06 | `EdgeMut` 实现 `Drop`（重新检查 runtime 有效性）；`finalize_managed` 中 hook 单独放在 `catch_unwind` 里执行，之后无论如何都释放 edges | 在 borrow 内 panic、在 `on_finalize` 中 panic 后，VM 都能干净拆除 |
| T4.12 | JS-17 | `loading_provide_scope` 复用 `run_render_effect`；`store::register` 对每个 atom 和符号检查 `JS_ATOM_NULL` / 异常，失败时清理已部分初始化的 `StoreClasses` | 堆限制下的 `store()` 返回干净的 `Err`；DISPOSED 状态下 `<Loading>` 不执行子节点 |
| T4.13 | EMB-02 | `stop()` 恢复 surface 之前先校验 `inbox.admits_surface` 和代次；`did_retire` 退役的若是当前 surface，则同时停止合成器 | 激活 id1 → `did_retire(id1)` → `stop()` 后，`surface.active` 为空 |
| T4.14 | EMB-11 | `UiEngine::drop` 调用 `stop_all_animations`；`Inbox::post` 返回 `bool`，关闭后 `on_animation_frame` 返回 false；`MigratedUi` 增加关闭时的处理路径 | 关闭 Inbox 后动画任务立即退出 |
| T4.15 | EMB-13 | `arm` / `deadline` / `on_frame` 加暂停守卫 | 暂停期间投递 `ImageReady` / `Settings` 不会 arm vsync，`session.frame` 调用次数为 0 |
| T4.16 | EMB-14 | macOS `Compositor::state`、`WindowSession::windows`、`aliases`：调用回调前先取快照再释放锁 | 参照现有测试 `coalesced_external_gpu_texture_drops_outside_inbox_lock` 的写法 |
| T4.17 | EMB-09 | 用 RAII 形式的 `Busy` guard 覆盖 `open_surface_target` / `retire_surface` / `poll_retired_leases`；`DropWait` 超时后告警但继续等待 | guard 在早退和 panic 时都能 leave |
| T4.18 | ENG-T-17、TC-09 | `style.applying`、`BUILD_DIAGNOSTICS`、`OFFLINE_MODE` 改用 RAII guard；`indicator_bounds` 加 NaN 守卫；`resized_pages` 在早退时不丢弃剩余项 | 在 `catch_unwind` 场景下标志能恢复 |
| T4.19 | ENG-S-08 | `TextEditor` 改为**延迟提交历史**：先在临时状态上执行编辑，确认超长限制通过且内容确实变化后，才推入 undo、清空 redo；超限时 undo、redo、revision 全部不变；`undo`/`redo` 改用 `VecDeque` | 回归用例：输入 `a`、限长 2 → 插入 `b` → 撤销 → 插入超限的 `zz` → 重做，结果应为 `ab`；在位置 0 按 Backspace、无选区时 Cut，不影响 undo/redo |
| T4.20 | ENG-S-03 | 把 `Edit::Composing(Option<String>)` 拆成 `SetComposing(String)`、`ClearComposing`、`CommitComposing`，并同步修改 Android `textinput.rs`、macOS `text_client.rs`、runtime-js `input.rs` | 有组字状态时分别测试三种变体；Android/macOS 的 IME 提交和取消 |
| T4.21 | ENG-S-04/05 | 新增 `Spring::try_from_params`，非法参数在准入时就拒绝；`ActiveTimeline` 对不收敛的弹簧设置上界，到期吸附到目标值；Decay 回弹按撞击时间解析，撞击后切换为临界阻尼弹簧；NaN 立即判定 settled | 撞击时刻前后各 1 ms 位置连续；k=0 或 c=0 被拒绝 |
| T4.22 | PKG-06 | 设置 `max_message_size` / `max_frame_size` 并加连接超时；iOS 的控制事件与数据队列分离；`events()` 接入 `CancelToken` | 超大帧在流式解码阶段被拒绝；连不上的对端在超时内失败；iOS 连续收到 16 个以上数据帧后仍能收到 Close |
| T4.23 | PKG-09 | `registerNativePlugin` 统一捕获异常；默认只允许 http/https scheme；`clearData` 限定作用范围，或者在多窗口活跃时加守卫 | 非法 JSON、`javascript:` / `file:` URL 被拒绝 |
| T4.24 | PKG-02/04 | CookieJar 和 mmkv 注册表迁移到 `CanonicalPathRegistry`；mmkv 采用 Opening/Open/Condvar 状态机，在全局锁之外执行 open；CookieJar 改为进程级单一 flusher，并在暂停或分离时 flush | `"Default"` 与 `"default"` 在 APFS 上得到同一实例（`ptr_eq`）；退出前 10 ms 内写入的 cookie 能持久化 |

---

### Phase 5 — 性能测量基线

> 可以与 Phase 1–4 并行启动。

#### T5.1 零分配断言（计数分配器，与计时分开运行）
覆盖以下稳态路径：
- `CompositorProgramRunner::sample`（包括 Loop 回绕）
- `raster::sample_compositor_tracks`
- pointer move 分发（engine gesture + runtime-js route）
- Canvas `fillStyle` 赋相同值
- `TextEditor` 普通字符输入

#### T5.2 复杂度场景基准（加入现有 bench 文件）
| 场景 | 观测对象 |
|---|---|
| 1 万节点 + 2 个 platform view + 5 个动画 | `record_layers`、`compositor_eligibility` |
| 1000 个 run owner 的完整录制 | `runs.retain` |
| 卸载 2000 节点子树，同时有 50 个动画、20 条滚动规则、20 个约束 | retire / discard |
| 120 Hz 单层 transform 轨道 | `sample_compositor_tracks` 的 CPU 时间与分配 |
| `bench_list_scroll` 开启语义树 | `semantics_patch` |
| 500 次 Canvas 操作的重绘 | FFI 次数与分配 |
| 80 个 SVG clip path + 20 个 polygon 的 hit-test | pointer move 延迟 |

#### T5.3 基线入库
每个场景记录 p50 / p99 帧时间、分配次数、dup/free 次数，作为 Phase 6 的对照基准。

---

### Phase 6 — 按实测收益推进的性能改造

> 每项都是 ⚪，要用 T5 的基线做 A/B；中位数和尾延迟都没有收益就不合入。

| 任务 | ID | 改造方式 | 前置条件 / 约束 |
|---|---|---|---|
| T6.1 | ENG-T-01/02/07/09/15 | 拓扑索引层：在 `sweep_subtree_layers` 中产出 Euler tour `[tin,tout]` 和 `NodePresenceFlags`（HAS_MOTION / CONSTRAINT / SCROLL_RULE / INTERACTION），`contains()` 变为 O(1)，retire 时按位跳过，`platform_view_conflict` 每帧只计算一次 | T5.2 中前三个场景 |
| T6.2 | ENG-T-04/12/14、RT-13、ENG-S-13 | O(N²) 改为集合或 epoch 戳 | 小规模场景不能退化 |
| T6.3 | ENG-T-06、ENG-S-07、RAS-08、JS-16 | 逐个 map 评估切换到 Fx：只切换键为内部整数 ID 的 map；`String` / `Arc<str>` 键单独评估 DoS 面；`scroll_locked_by_other` 改为对 hasher 泛型 | 每个 PR 只改一个子系统 |
| T6.4 | RAS-08、ENG-S-06 | 合成器增量化：在 `submit_scene` 时预计算静态元数据，tick 只更新被覆盖的子树；`CompositorProgramRunner` 的状态留在内部，只在 handoff 时导出 | T5.1 零分配断言 |
| T6.5 | RAS-03 | AHB 改为通过 semaphore 获取所有权，去掉 `wait_for_fences` | Vulkan validation layer 无报错；Android 60 fps 视频的帧时间 trace |
| T6.6 | RAS-04 | 第一步：damage 为空时跳过获取 drawable；`framebufferOnly` 按需设置。第二步（局部 blit）必须先证明目标 drawable 在脏区之外的内容有效 | 第二步要提供 drawable 内容有效性的证明 |
| T6.7 | RAS-05 | `DropShadow` / `ColorFilter` 的 saveLayer 带上 bounds；只有 Blur / DropShadow 才把 damage 按滤镜光晕扩大 | `matrix_effects_color` golden 测试 |
| T6.8 | RAS-11、RAS-06 | Android GLES 增加 retained FBO；`LinearFloat` 改用 RGBAF16 并走 GPU 渲染目标；producer 返回“未变化”时跳过纹理上传 | — |
| T6.9 | JS-08 | Track 3B 实验：`call_safe_binding` 改用借用式 atom，**用类型保证借用不能逃逸**，保留现有实现作为基线 | 完整 Rule 5 矩阵；在 binding 执行中重入并销毁 owner |
| T6.10 | RT-08/09/10 | Canvas 改用 `with_string`、惰性创建 `GcRoot`；`node::with_node` 只解析一次；`RoutedEvent` 改为原生 class；没有 overlay 时走快速路径 | `bench_calls`；`--features ffi-counters` |
| T6.11 | ENG-T-05 | `LayoutArena` / `StyleNodes` 改为真正的 SoA：热字段放并行 Vec，冷字段放稀疏 map，只保留一份 generation | `bench_memory_10k_nodes` |
| T6.12 | ENG-T-10、TC-15、RAS-14/18 | 缓存悬崖：raster 内部统一使用 `IndexedLru`；`CLIP_PATH_CACHE` 改为由 Tree 持有，或在解析阶段直接挂到 `ClipShape` 上；Tailwind 缓存改为两代或 clock 淘汰 | 越过容量阈值时没有帧时间尖峰 |
| T6.13 | TC-03/04/02 | `WatchLinker` 只在图被污染时才丢弃；hot 模式启用 ModuleCache；链接后的两次解析合并为一次；Tailwind 构建期检查使用应用的真实主题 | hot 重建耗时；语法错误修复后仍走增量路径 |
| T6.14 | PKG-01 后续 | GCM envelope v2 加入 AAD（`prefsName/service/key/tier`），保留 v1 读取兼容 | 篡改 AAD 后解密失败；v1 数据迁移测试 |

---

### Phase 7 — 契约收敛与护栏

#### 7.1 契约收敛
| 主题 | 目标形态 | 关联 ID |
|---|---|---|
| 渲染作用域 | 4 个 push/pop 消费方共享一个作用域跟踪器，协议语义不变；`compute_picture_meta` 拆分 | ENG-S-14、RAS-01 |
| 动画通道 | 不透明度在任何地方都用 0..1，只在写入 layer 时转为 u8；三套属性枚举收敛为一套通道类型；共享 `TransformAccumulator`；`MotionGraph` 加 freelist，编译后的子图保持稠密 | ENG-S-01/02/10 |
| Shader 契约 | raster 依赖 `impasto-shader`，`CompiledEffect` 带上 `reads_backdrop` / `uses_time` 标志，删除子串判断 | RAS-10 |
| 共享资源 | 以 `CanonicalPathRegistry` 作为唯一实现，迁移 discovery、file_lock、disk_cache、pipeline_cache 中的规范路径逻辑；CI 禁止在 `packages/**` 中自建路径注册表 | S4 |
| 插件契约 | 统一使用 `NativePlugin` + `#[impasto(scope, codes)]`；`notifications` 去掉 `invoke(op, json)`；`SocketError` 改为结构化错误；descriptor 增加 `abi_version` | PKG-13/19 |
| 平台去重 | 新增 `common/apple_compositor.rs` 和 `host_helpers.rs`；macOS 改为按句柄路由 | EMB-04/15 |
| 上帝结构 | `DiagnosticsStore` 拆成 Log / Network / Frame / Runtime / Capture 五个子 store；`UiEngine` 字段分组为 `FrameLoopState` 与 `SessionHost` | EMB-16 |
| 单一事实源 | 用 `define_props!` 生成 PropId 并校验 TS 声明；Canvas 访问器改用宏生成 | RT-15/19 |
| 测试位置 | 只依赖公共 API 的测试移到 `tests/`；`MonoShaper` 放到 `test-support` feature 后面；golden 资源移出 `src/` | ENG-S-16、RT-16、RAS-17 |

#### 7.2 护栏
1. [check-javascript-boundaries.py](../../tools/check-javascript-boundaries.py) 增加**函数行数预算**：非测试函数超过 150 行时**告警**（暂不阻断），测试文件另设单独预算。
2. 禁止新增生产 `thread_local!`（白名单除外）。
3. 属性测试：对任意 Command 序列验证 4 个消费方的 push/pop 行为一致；向 layout / list / motion 输入 NaN、inf，验证不变量成立。
4. CI 运行 `pyflakes tools/`；T3.4 完成后，TLA+ 覆盖漂移检查改为必跑项。
5. 每晚运行一次 release A/B 性能检查，阈值为 p50 ±3%、p99 ±5%；零分配断言回归即判定失败。

---

## 6. 架构决策

| 决策 | 结论 | 依据 |
|---|---|---|
| 是否新建共享原语 crate | **暂缓** | 只满足“多消费者”一个条件；LRU、路径协调、浮点规范化、FFI guard 之间内聚性不足。路径协调扩展现有的 `CanonicalPathRegistry`，其他原语留在各自的 crate 内 |
| JS-08 借用 atom 实验 | **作为 Track 3B 的首个实验，保留现有实现作为基线** | `FunctionGuard` 的存活保证不足以证明借用能安全跨越所有回调；需要用类型保证借用不能逃逸，并跑完 Rule 5 矩阵 |
| 函数行数预算 | **先告警，暂缓阻断** | 先观察告警分布，再定阈值和白名单 |
| X1 host slot / X2 `RUNTIME_STATES` / `reconcile_array_keyed` 手动释放 | 保持为基线 | 沿用 [framework-refactoring-plan.md](framework-refactoring-plan.md) §9 的结论 |
| `crates/scene` 独立成 crate | 不拆 | 已有测量表明它不在关键路径上 |

---

## 7. 执行顺序

```mermaid
flowchart LR
    P1["Phase 1\nPKG-01 / EMB-01"] --> P2["Phase 2\n证据明确的单点修复"]
    P2 --> P3["Phase 3\n待验证项调查\n协议一致性"]
    P2 --> P4["Phase 4\n生命周期与异常传播"]
    P3 --> P4
    P4 --> P6["Phase 6\n按实测收益的性能改造"]
    P5["Phase 5\n性能测量基线"] --> P6
    P6 --> P7["Phase 7\n契约收敛与护栏"]
```

| 阶段 | 可以并行的任务 | 出口条件 |
|---|---|---|
| Phase 1 | T1.1、T1.2 | 两项各自通过验收与 `just check` 并合入 |
| Phase 2 | T2.1–T2.11 | 每项都有失败测试，修复后转绿 |
| Phase 3 | T3.1–T3.4 | 每个待验证项都有结论（修复或关闭），TLA+ 基线已更新 |
| Phase 4 | T4.1–T4.24（同一文件内的任务串行） | 每项都通过 Rule 5 矩阵 |
| Phase 5 | T5.1–T5.3（可与 Phase 1–4 并行） | 基线数据入库 |
| Phase 6 | T6.1–T6.14 | 每项都有 A/B 报告 |
| Phase 7 | 7.1 各主题、7.2 护栏 | 护栏进入 CI |

---

## 附录：子系统编号与代码范围索引

| 编号前缀 | 子系统 | 代码范围 |
|---|---|---|
| `ENG-T` | Engine tree / layout / gesture / list | `crates/engine/src/{tree,input,session}/` |
| `ENG-S` | Engine scene / canvas / text / motion / semantics | `crates/engine/src/{scene,canvas,text,motion,semantics}/` |
| `RAS` | Raster / shader | `crates/engine/src/raster/`、`crates/shader/` |
| `JS` | QuickJS FFI / reactive / SDK / macros | `crates/javascript/`、`crates/reactive/`、`crates/impasto/`、`crates/impasto-macros/`、`crates/impasto-api/` |
| `RT` | Runtime JS bindings / headless test runner | `crates/runtime-js/`、`crates/cli/src/testing/` |
| `EMB` | Embedder（common / macOS / iOS / Android） | `crates/embedder/` |
| `TC` | CLI / bundler / style / protocols / tools | `crates/cli/`、`crates/javascript/src/bundler/`、`crates/style/`、`crates/dev-protocol/`、`crates/devtools-protocol/`、`crates/devtools-symbols/`、`tools/` |
| `PKG` | Native plugins 与 TS UI/VFX 库 | `packages/`（含 `glisse`、`sakuga`） |

---

## 8. 治理落地完成状态（Phases 1–7）

本治理方案的全部七个阶段已于分支 `refactor/architecture-governance-phases-1-7` 完成实施与验证，涵盖原 §5 全部主线任务以及 §4.2 登记的 8 项 P1 补齐任务（`T2.12–T2.13`、`T4.25–T4.30`）：

| 阶段 | 完成内容摘要 | 门禁验证 |
|---|---|---|
| **Phase 1** (`T1.1`, `T1.2`) | Android `StoragePlugin` 进程级密钥协调；无 Surface 时的三类截止时间拆分与推进契约 | `just check`, `just vsync-check` |
| **Phase 2** (`T2.1–T2.13`) | `CanonicalPathRegistry` 原子多键租约与 HTTP 断点续传锁定；`check-javascript-boundaries.py` 修复与 `pyflakes`；QuickJS Store descriptor 泄漏修复；WebSocket `tokio::sync::mpsc` 转发；`configure_android` 校验；`file_lock` 归一化；`PrefixHeights::set` 与非有限值清洗；`apply_layer_patches` 受检回退；`pipeline_cache` 32 位与零 `unwrap` C++ 桥接；DevTools `{pid}-{port}.json` 多窗口隔离；SDK 先锁后检与流式 `--archive`/`--sha256`；补齐 **T2.12 (`RAS-02`)** Android EGL 离屏 `make_current`/pbuffer 与 **T2.13 (`TC-06/18`)** `plugins.lock` 锁及 SHA-256 输入摘要 | `just check`, `just devtools-desktop`, `just raster-golden` |
| **Phase 3** (`T3.1–T3.4`) | 四方 push/pop 协议对齐；QuickJS Store 逃逸子草稿 GC UAF 修复；`VsyncOwnership.tla` Android `primedByTouch` 建模与竞态修复、同步 `sync_commit` | `just check`, `just vsync-check`, `just raster-golden` |
| **Phase 4** (`T4.1–T4.30`) | `<List>`/DOM/Observer/Store/Timer 生命周期与异常传播治理；Embedder/Image/Video/Audio/HTTP 并发与取消边界收敛；补齐 **T4.25 (`EMB-06`)** `TaskHandle` 取消钩子、**T4.26 (`EMB-07`)** ADPF 无锁合并槽异步线程、**T4.27 (`EMB-08`)** `DiskImageCache` 读写分离锁、**T4.28 (`PKG-07`)** 主密钥 `Zeroizing` 与阻塞异步入口、**T4.29 (`PKG-08`)** `file-system` 去 TOCTOU/流式读取/上限与 `sqlite` 查询上限、**T4.30 (`PKG-10`)** `@impasto/sakuga` 剥离内联资源与 `OffscreenLruCache` | `just check`, `just vsync-check` |
| **Phase 5** (`T5.1–T5.3`) | `alloc_counts` 稳态分配断言、`bench_rust` 复杂度基准与 `tools/bench-regression.py` 交错 Release A/B 驱动 | `just bench-alloc` |
| **Phase 6** (`T6.1–T6.14`) | `EulerSpan` O(1) 冲突判定、热路径零分配与缓存悬崖消除（`IndexedLru`、`CompiledClipPath` 移除 TLS、`TwoGenMap`）、`LayoutArena`/`StyleNodes` 真 SoA、`RoutedEventData` 与 Canvas 惰性 `GcRoot`、Tailwind 真实主题与 `WatchLinker` 增量保留、Android `StoragePlugin` GCM v2 AAD | `just check`, `just raster-golden`, `just bench-alloc` |
| **Phase 7.1** (`7.1.1–7.1.9`) | `Command::classify_scope` 四方共享；`AnimChannel`/`TransformField`/`TransformAccumulator`/`MotionGraph` freelist 与 `CompiledSubgraph`；`impasto-shader` 契约单一化；共享目录协调收敛至 `CanonicalPathRegistry`；`NativePlugin::subscribe_latest_with_params`、`#[impasto(transparent)]` 枚举委托、强类型 `Notifications`、结构化 `SocketError`、`PLUGIN_ABI_VERSION`；`apple_compositor` 与 `host_helpers` 共享及 macOS 显式 `host_id` C ABI（删除 `ACTIVE`/`APPKIT_CALLBACKS`/`WINDOWS.last()`）；`DiagnosticsStore` 五子 store 与 `UiEngine` (`FrameLoopState`/`SessionHost`) 分组；`define_props!` 与 Canvas 宏；测试与 Golden 外迁及 `test-support` feature 隔离 | `just check`, `just vsync-check`, `just raster-golden`, `just devtools-desktop`, `aarch64-apple-ios` check |
| **Phase 7.2** | 五项 CI 护栏全部上线：`check_function_line_budgets`（生产 150 行软告警 + 测试文件 2000 行硬棘轮）、`check_no_new_thread_locals`（精确白名单棘轮）、`check_no_ad_hoc_package_path_registries`、确定性种子属性测试（`crates/{raster,engine}/tests/proptest_invariants.rs`）、`CountingAlloc` 线程隔离与 `just bench-alloc`、`just boundaries` 接入 `tools/vsync-ownership/check.sh --check-sync-commit --check-drift` | `just check`, `just vsync-check`, `just bench-alloc` |
