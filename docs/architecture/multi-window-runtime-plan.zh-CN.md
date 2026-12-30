# Impasto 多窗口与嵌入式宿主目标架构规划

> 本文是 Impasto 面向 **Android / iOS / macOS / HarmonyOS (OHOS)** 四端同步落地的统一多窗口、单窗口多表面与嵌入式宿主架构规范。设计完全回归 Impasto 四层架构（`embedder → engine → impasto → javascript`）与同步响应树/渲染管线的物理本质；**不做旧 `ImpastoHost` / `ImpastoWindowSession` / `ImpastoWindowGroup` 兼容层，直接切换至目标四对象模型并清理历史冗余代码**。

---

## 1. 设计目标与不可妥协的工程铁律

### 1.1 目标场景
1. **默认壳开箱即用**：继承 `ImpastoActivity` / `ImpastoFragment` / `ImpastoViewController` / `ImpastoWindowController` / `ImpastoAbility` 即可运行单页或多窗口应用，内部完全基于底层四对象组合实现。
2. **原生 App 深度嵌入（四端对称）**：四端一律由原生宿主拥有事件循环控制权（含彻底解除 macOS 当前 `AppDelegate` 独占 `main()` 的控制权反转）；开发者显式控制框架总入口的创建、持有作用域（进程单例或业务域多实例隔离）与确定性释放。
3. **PC / 平板真正多窗口**：同一应用可同时打开多个独立 OS 窗口（Android Multi-Window、iPadOS `UIWindowScene`、macOS 多 `NSWindow`、OHOS 多 `UIAbility` / 自由多窗），共享重资源与显式跨窗口状态，互不干扰。
4. **单窗口多表面嵌入**：一个原生 `Window`（`Activity`、`UIWindowScene`、`NSWindow`、`window.Window`）内可同时挂载多个独立的 `ImpastoSurface` 区域，系统监听仅注册 1 份，且具备窗口级焦点/IME/预测性返回仲裁与局部安全区投影。
5. **可控预热、无损迁移与分级回收**：支持在无窗口时提前创建并预热 `ImpastoScriptContext`；支持跨窗口/Activity 重建无损搬移活会话；支持分层 `trimMemory` 及显式 `evictScript(keepSnapshot = true)` 卸载后台脚本并保留两级末帧快照与恢复态，切回前台零白屏闪现。

### 1.2 核心约束与架构本质
1. **单一公共编排入口，拒绝多头 Manager**：外部只面对四个一等对象——`ImpastoRuntime`、`ImpastoWindow`、`ImpastoSurface`、`ImpastoScriptContext`（外加可选的跨窗口状态组 `SharedStateGroup`）。90% 状态机、仲裁逻辑与生命周期管理下沉至 Rust 单一实现，四端原生代码收敛为薄 OS 适配器。
2. **所有权严格单向，代数令牌隔离**：宿主 → `ImpastoRuntime` → `ImpastoWindow` → `ImpastoSurface`（强树状归属，物理 `ImpastoSurface` **不跨窗口搬移**）；`ImpastoRuntime` → `ImpastoScriptContext`。`ImpastoScriptContext` 绝不强持有 `Runtime`、`Window` 或 `Surface`，仅持有带递增 `AttachmentGeneration(u64)` 的弱句柄 `WeakSurfaceEndpoint`。
3. **尊重 `JsVm ↔ Tree` 同步闭环，切分缝隙落在 `LayerTree / FrameOutput`**：
   - `Tree`（DOM + Style Cascade + Taffy Layout + `SkiaShaper` + `MotionGraph` + `ListStore`）与 QuickJS VM 存在同步几何测量、4 轮样式/布局收敛及 `preventDefault` 手势闭环，因此 `SceneRoot(Tree)` 留在 `ImpastoScriptContext` 的单线程执行域内（维持零 FFI 退化，严格遵守 `check_engine_tree_boundaries` 禁止 `embedder` / `engine::host` / `engine::raster` 触碰 `engine::tree` 的门禁）。
   - `ImpastoScriptContext` 与 `ImpastoSurface` 之间的真正解耦缝隙（Seam）是 `SurfaceEndpoint(generation)`：上行投递视口 `Metrics` / 输入 / `FrameTime`，下行提交不可变 `FrameOutput`（`Arc<LayerTree>` + `SceneDelta` + `ImeUpdate` + `SemanticsPatch` + `PlatformViewPlacement`）。
   - 如此一来，`detachScript → attachScript` 跨窗口迁移可无损搬移整棵活 UI 树与滚动/输入状态；`evictScript()` 可将 `JsVm` 与占内存更大的 `Tree` / Taffy / Paragraph 缓存一并彻底释放。
4. **共享单渲染线程 `SharedRasterEngine`**：每个 `ImpastoRuntime` 共享 **1 条渲染线程 + 1 个 `Rasterizer`（共享 GPU Device/Context）**，复用 `RasterBackendHost` 已有的多 `RenderSurfaceId(u64)` 能力，实现全窗口/全表面 100% 共享字形图集、SkSL 管线、GPU 图片纹理与快照纹理，且彻底避免多线程共享 GPU Context 同步风险与多卡片线程爆炸。
5. **物理文件锁必须进程全局**：遵循 [AGENTS.md](../../AGENTS.md) Rule 3，`CanonicalPathRegistry` 保持**进程级全局**（跨同一进程内多个 `ImpastoRuntime` 协调 SQLite WAL/SHM、MMKV、DiskCache 与 HTTP `.part` 租约），不可降级为 `ImpastoRuntime` 私有表。
6. **保留动态线程迁移与 Vsync 形式化不变量**：遵守 `check-javascript-boundaries.py` 禁令，不重新引入静态 `ThreadTopology`；保留后台冷启动 `ui-boot` → 首帧后迁入主线程（`MainInteractive`）的动态机制，并提供受限后台池（`BackgroundPool { max_lanes }`）。`ImpastoWindow` 复用单个 OS Vsync 源为每个 `ImpastoSurface` 分发独立虚拟 `SurfaceVsync`，完整保持 [VsyncOwnership.tla](../../tools/vsync-ownership/VsyncOwnership.tla) 六条形式化不变量。
7. **默认回收策略与 0 新增 Crate**：`evictionPolicy` 默认为 **`Never`**（仅执行分级 `trimMemory` 缓存回收与显式 `evictScript()`）；整个重构在现有 `embedder` / `engine` / `impasto` / `javascript` 四层内完成，不新增 Crate。

---

## 2. 总体架构与对象模型

### 2.1 四对象拓扑图

```text
宿主 App（原生工程 / 默认壳 ImpastoActivity / ImpastoFragment / ViewController / WindowController / UIAbility）
   │  决定 ImpastoRuntime 为进程单例，或按业务域多实例隔离
   ▼
┌──────────────────────────────────────────────────────────────────────────────┐
│ 1. ImpastoRuntime  （框架级总入口 · Rust RuntimeCore）                         │
│    ├─ WorkerPool                 // 显式拥有的 Tokio / 异步 IO / 解码线程池     │
│    ├─ SharedFontRegistry         // 共享字体字节与 Typeface 注册表              │
│    ├─ SharedImageService         // 跨窗口去重请求、解码缓存与磁盘缓存          │
│    ├─ SharedRasterEngine         // 共享单渲染线程 + 单 GPU Context + 多 Surface│
│    ├─ ScriptLanePool             // 后台预热队列 + MainInteractive / 后台池     │
│    ├─ EvictionController         // 分级 trimMemory + 淘汰策略（默认 Never）    │
│    ├─ SharedStateGroup[]         // 跨窗口/跨表面 KV 状态广播组（防自回显）      │
│    └─ RuntimePluginScope         // 应用级长生命周期插件（HTTP/SQLite/Storage） │
└──────────────┬──────────────────────────────────────────────────┬────────────┘
               │ owns (1 : N)                                     │ owns (1 : N)
               ▼                                                  ▼
┌──────────────────────────────────────────┐  ┌─────────────────────────────────────────┐
│ 2. ImpastoWindow (1:N OS 窗口·WindowCore)│  │ 4. ImpastoScriptContext (ScriptCore)    │
│  ├─ WindowLifecycle & Focus              │  │  ├─ JsVm (QuickJS) + Solid2 Reactive    │
│  ├─ WindowDisplayClock (1 OS Vsync → N)  │  │  ├─ SceneRoot (DOM/Style/Taffy/Motion)  │
│  ├─ FocusArbiter (焦点/IME 互斥)          │  │  ├─ ScriptPluginScope (CancelToken/     │
│  ├─ BackArbiter (预测性返回锁定路由)      │  │  │    Timers/EventEmitters/Resources)  │
│  ├─ InsetProjector (安全区/键盘局部投影)  │  │  ├─ WeakSurfaceEndpoint (generation)    │
│  ├─ Configuration / Settings / Power     │  │  └─ 状态: Created -> Preparing -> Ready │
│  ├─ Platform WindowAnchor & WindowPlugins│  │          -> Attached -> Detached        │
│  └─ owns (1 : N 强归属，不跨窗搬移)        │  │          -> Disposed                   │
│       ▼                                  │  └────────────────────▲────────────────────┘
│  3. ImpastoSurface (视口·SurfaceCore)     │                       │ attach / detach / evict
│     ├─ Platform ImpastoView (原生视图)    │                       │
│     ├─ NativeSurfaceHandle               │◄──────────────────────┘
│     │    (RenderSurfaceId + DropWait)    │   SurfaceEndpoint (generation: u64)
│     ├─ Virtual SurfaceVsync / Scheduler  │   上行: Metrics / Input / Vsync / Lifecycle
│     │    / CompositorMode (独立 TLA+ 域) │   下行: FrameOutput (Arc<LayerTree> / IME /
│     ├─ Pointer / Hover / IME / A11y /    │         Semantics / PlatformViews / Back)
│     │    PlatformViewLayer               │
│     ├─ 两级 SnapshotBuffer               │   // Tier1 GPU SkImage + Tier2 0.5x 位图
│     ├─ SurfaceStateStore (Restoration)   │   // 脱离 ScriptContext 存活，可导入导出
│     └─ SurfacePluginScope                │
└──────────────────────────────────────────┘
       ┆ 遵守 AGENTS.md Rule 3（进程级全局协调）
       ▼
Process-Global CanonicalPathRegistry（跨所有 ImpastoRuntime 的物理文件/目录租约表）
```

### 2.2 基数关系表

| 关系 | 基数 | 说明 |
| :--- | :--- | :--- |
| `App` ↔ `ImpastoRuntime` | `1 : 1` 或 `1 : N` | 宿主决定单例或业务域隔离；跨 Runtime 共享进程级 `CanonicalPathRegistry` |
| `ImpastoRuntime` ↔ `ImpastoWindow` | `1 : N` | 共享 `WorkerPool`、`SharedRasterEngine`、`SharedFontRegistry`、`SharedImageService` |
| `ImpastoRuntime` ↔ `ImpastoScriptContext` | `1 : N` | 可脱离窗口提前创建与 `prepare()` 预热 |
| `ImpastoWindow` ↔ `ImpastoSurface` | `1 : N` | **强树状归属，物理 Surface 不跨窗口搬移**；共享窗口级系统监听与四大仲裁器 |
| `ImpastoSurface` ↔ `ImpastoScriptContext` | `1 : 0..1` | 允许为 `0`（等待挂载占位 / 卸载或淘汰后保留 `SnapshotBuffer` 与 `SurfaceStateStore`） |
| `ImpastoSurface` ↔ `NativeSurfaceHandle` | `1 : 0..1` | OS 后台回收 Drawable 时仅释放 backing handle（同步 `DropWait`），逻辑表面存活 |
| `SharedStateGroup` ↔ `ImpastoSurface` | `1 : N` | 显式 opt-in 跨窗口/跨表面 KV 状态同步组（携带来源端点 ID 与版本号，避免自我回显） |
| `ImpastoScriptContext` ↔ `ImpastoSurface`（远期扩展） | `1 : N` | 未来如需单脚本驱动多视口/弹窗，在同一脚本 Lane 内挂载多个 `SceneRoot` 即可，不改 `SurfaceEndpoint` 契约 |

---

## 3. 核心对象契约设计（四端同构语义）

> 下方伪代码以类型化签名展示四端统一的领域模型（Android Kotlin、iOS Swift、macOS Swift、OHOS ArkTS 仅做语言惯例映射，**禁止在公共跨端接口泄漏 `onNewIntent` / `ActivityResult` 等单平台具象方法**）。

### 3.1 `ImpastoRuntime`（框架级总入口）
- **职责**：拥有共享线程池、共享字体/图片服务、共享单线程 GPU 渲染器、脚本执行池、内存压力与淘汰控制器、`RuntimeScope` 插件及子对象注册表。
- **不包含 `start()` / `stop()`**：多窗口下可见性归属于各自 `ImpastoWindow`。

```kotlin
class ImpastoRuntime private constructor(...) : AutoCloseable {
    companion object {
        fun create(config: ImpastoRuntimeConfig): ImpastoRuntime
    }

    fun createSharedStateGroup(): SharedStateGroup
    fun createWindow(anchor: PlatformWindowAnchor, config: ImpastoWindowConfig = ...): ImpastoWindow
    fun createScriptContext(config: ImpastoScriptContextConfig): ImpastoScriptContext

    fun openUrl(url: String): Boolean // 应用级 DeepLink 路由（支持 macOS 无窗口唤醒）
    fun trimMemory(level: MemoryPressureLevel)
    override fun close() // 严格逆序: Windows(含 Surface DropWait) -> ScriptContexts -> SharedRaster/Image/Font -> WorkerPool
}

data class ImpastoRuntimeConfig(
    val executionPolicy: ScriptExecutionPolicy = ScriptExecutionPolicy.MainInteractive,
    val memoryBudget: MemoryBudget = MemoryBudget.default(),
    val evictionPolicy: ScriptEvictionPolicy = ScriptEvictionPolicy.Never, // 默认 Never
    val graphicsBackend: GraphicsBackend = GraphicsBackend.AUTO,
    val cacheDir: Path? = null,
    val debugConfig: DebugConfig? = null,
)

sealed interface ScriptExecutionPolicy {
    /** 后台预热（ui-boot），首帧就绪后自动迁入 OS 主线程（默认，零输入/IME/PlatformView 延迟） */
    data object MainInteractive : ScriptExecutionPolicy
    /** 驻留在 Runtime 受限后台脚本池（maxLanes = 1 等价于共享脚本线程，maxLanes = N 等价于隔离脚本线程） */
    data class BackgroundPool(val maxLanes: Int = 1) : ScriptExecutionPolicy
}
```

### 3.2 `ImpastoWindow`（OS 窗口级 + 四大仲裁器）
- **职责**：绑定一个 OS 窗口锚点（`ComponentActivity` / `UIWindowScene` / `NSWindow` / `window.Window`），统一注册系统监听，并内建四大窗口级仲裁器：
  1. **`WindowDisplayClock`**：聚合单窗口单个 OS Vsync，按子 `Surface` 最高帧率投票，分发独立虚拟 `SurfaceVsync`。
  2. **`InsetProjector`**：按各 `ImpastoSurface` 在窗口中的 `frameInWindow` 裁剪安全区、挖孔与软键盘遮挡，并将桌面 `WindowDragRegion` 反向偏移到窗口坐标。
  3. **`FocusArbiter`**：保证单窗口同一时刻最多一个 `ImpastoSurface` 持有键盘焦点与活跃 IME。
  4. **`BackArbiter`**：汇总激活 `Surface` 的 `backEnabled` 驱动窗口级返回手势可用状态；一旦手势开始（`Started`），锁定目标 `SurfaceId` 直至 `Committed` 或 `Cancelled`。

```kotlin
class ImpastoWindow internal constructor(...) : AutoCloseable {
    val id: WindowId
    val lifecycle: WindowLifecycle // Hidden / Inactive / Resumed（与 focus 联动）

    fun createSurface(config: ImpastoSurfaceConfig = ...): ImpastoSurface
    fun setLifecycle(state: WindowLifecycle)
    fun setFocus(focused: Boolean)
    fun openUrl(url: String)
    override fun close() // 自动关闭并同步等待名下所有 ImpastoSurface
}
```

### 3.3 `ImpastoSurface`（窗口内嵌逻辑视口与呈现单元）
- **职责**：强隶属于所属 `ImpastoWindow`（不跨窗口迁移）；暴露原生视图 `view` 供宿主挂载；独立维护 `NativeSurfaceHandle`（`RenderSurfaceId` + 同步 `DropWait`）、局部视口、IME/A11y/Pointer/`PlatformViewLayer`、两级 `SnapshotBuffer` 与 `SurfaceStateStore`。

```kotlin
class ImpastoSurface internal constructor(...) : AutoCloseable {
    val id: SurfaceId
    val view: ImpastoView // Android FrameLayout / iOS UIView / macOS NSView / OHOS ArkUI View

    // 脚本挂载、无损迁移解绑与显式淘汰（与 NativeSurfaceHandle 生命周期彻底正交）
    fun attachScript(context: ImpastoScriptContext, options: AttachScriptOptions = ...)
    fun detachScript(keepSnapshot: Boolean = true): ImpastoScriptContext?
    fun evictScript(keepSnapshot: Boolean = true)

    // 显式状态导出/导入（脱离 ImpastoScriptContext 存活，可接入 SavedStateRegistry / NSUserActivity）
    fun exportState(): String?
    fun importState(snapshot: String)

    // 区域级原生视图与外接纹理
    fun registerPlatformView(kind: String, factory: PlatformViewFactory)
    fun openExternalTexture(spec: ExternalTextureSpec): ExternalTexture

    override fun close()
}
```

### 3.4 `ImpastoScriptContext`（脚本与界面树执行单元）
- **职责**：拥有 QuickJS VM、Solid2 响应式图、本地 `SceneRoot(Tree)` 及 `ScriptPluginScope`（定时器、Promise、事件订阅、原生资源句柄）。
- **硬边界**：不强持有 `Runtime` / `Window` / `Surface`；通过 `WeakSurfaceEndpoint(generation: u64)` 交换 `FrameOutput` 与输入事件。每次 `attachScript` 生成递增 `generation`，`detachScript` / `evictScript` 瞬间递增吊销旧代，所有在飞提交与回调 O(1) 丢弃。

```kotlin
class ImpastoScriptContext internal constructor(...) : AutoCloseable {
    val id: ScriptContextId
    val state: ScriptContextState // Created / Preparing / Ready / Attached / Detached / Failed / Disposed

    fun prepare(onReady: ((Result<Unit>) -> Unit)? = null) // 后台预热，无需窗口或 Surface
    fun runGc()
    override fun close()
}
```

### 3.5 插件四级作用域与延迟能力路由

JS 在 `ImpastoScriptContext.prepare()` 期即静态 `import` 所有原生模块（此时可能尚无 `Window` / `Surface`），挂载后还可能跨窗口迁移。因此**模块表在 `ImpastoRuntime` 统一声明，运行时按 `(ScriptContextId, CurrentAttachment)` 延迟寻址到四级能力作用域**：

| 作用域 | 实例归属与创建时机 | 典型能力 / 插件 | 预热期（无窗口）行为 | 跨窗口迁移行为 | `evictScript()` 行为 |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **`RuntimeScope`** | `ImpastoRuntime` 创建时建 **1 份** | `http`、`sqlite`、`storage`、`crypto`、`file-system`、`connectivity`、`system-info`、`intl` | 正常可用 | 无感共用 | 保持存活；仅按 `ScriptContextId` 取消该脚本名下请求 |
| **`WindowScope`** | `ImpastoWindow` 持有平台 `WindowAnchor` | `permissions`、`share`、`image-picker`、`biometrics`、`linking`、系统栏 | 模块可 `import`；调用弹窗能力返回确定性 `HostDetached` | 自动路由到新 `WindowAnchor` | 保持存活；取消已淘汰脚本挂起回调 |
| **`SurfaceScope`** | `ImpastoSurface` 视口容器 | `webview`、`video`、`camera` 预览、`ExternalTexture`、`haptics` | 延迟到首次挂载提交首帧时实例化 | 旧 Surface 释放视图，新 Surface 首帧重建 | 先截入 `SnapshotBuffer`、可选保存轻量恢复态至 `SurfaceStateStore`，**默认立即销毁原生 `PlatformView`** |
| **`ScriptScope`** | `ImpastoScriptContext` 独占 | 定时器、`Promise`、`EventEmitter`、`websocket` / `audio` 句柄、`CancelToken` | 正常可用 | 完整保留存活 | **触发根 `CancelToken`，原子清空全部订阅与句柄** |

---

## 4. 内存管理、两级快照与零白屏恢复

### 4.1 `trimMemory` 分级回收矩阵

| 资源 | 归属 | `Moderate` | `Background` | `Critical` | `evictScript()` | `Runtime.close()` |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| GPU Device / Pipeline Cache | `SharedRasterEngine` | 保留 | 持久化并按预算收缩 | 收缩 | **保留** | 释放 |
| `SharedFontRegistry` | `ImpastoRuntime` | 保留 | 淘汰冷字形图集 | 收缩 | **保留** | 释放 |
| `SharedImageService` & GPU 纹理 | `ImpastoRuntime` | 淘汰冷项 | 清空非可见 GPU 纹理 | 清空冷缓存 | **保留**（受预算控制） | 释放 |
| `RuntimeScope` 插件连接池 | `ImpastoRuntime` | 保留 | 关闭空闲连接 | 关闭空闲连接 | **保留** | 释放 |
| `NativeSurfaceHandle` / Swapchain | `ImpastoSurface` | 保留 | 非可见由 OS 回收 | 非可见由 OS 回收 | 视可见性 | 同步 `DropWait` 销毁 |
| `SnapshotBuffer`（两级快照） | `ImpastoSurface` | 保留 Tier 1 GPU 纹理 | **降级为 Tier 2 0.5x 压缩位图** | 释放位图，**保留末帧 Theme 底色** | 按参数保留 | 释放 |
| `SurfaceStateStore`（恢复态） | `ImpastoSurface` | 保留 | 保留 | 保留 | **保留** | 释放 |
| `ImpastoScriptContext`（`JsVm + Tree`） | `ImpastoScriptContext` | 可选增量 GC | 强制 GC | 强制 GC（`Never` 默认不淘汰；若策略开启 LRU 则淘汰） | **彻底销毁** | 销毁 |

### 4.2 `evictScript(keepSnapshot = true)` 与零白屏恢复时序

```text
[淘汰阶段]
1. SurfaceCore 原子递增 attachment_generation（立即阻断所有在飞 FrameOutput / IME / 回调）
2. 停止该 Surface 的 CompositorMode 并 cancel_vsync（满足 VsyncOwnership.tla 不变量）
3. 若 keepSnapshot == true：在 SharedRasterEngine 零拷贝锁存 Tier 1 GPU SkImage 快照（含已合成的 PlatformView 画面）与末帧背景色
4. 导出最新 SurfaceStateStore 快照（含可选的 PlatformView 轻量恢复元数据）
5. 触发 ScriptScope CancelToken；销毁该 Surface 的 PlatformView 实例并清空 IME/A11y
6. 在目标脚本 Lane 销毁 ImpastoScriptContext（同时释放 JsVm 堆 + 整棵 Tree / Taffy / Paragraph 内存）

[前台切回恢复阶段]
7. OS 触发 SurfaceReady -> SharedRasterEngine 第 0ms 立即将 SnapshotBuffer（Tier 1 / Tier 2 / Theme 底色）绘制上屏
8. 宿主创建新 ImpastoScriptContext 并调用 surface.attachScript(newCtx, restoreFromSurfaceState = true)
9. 渲染线程保持展示 SnapshotBuffer，直至新脚本提交第一帧非空 LayerTree，在同一 present() 中原子切换 -> 零白屏闪现
```

---

## 5. 四端同步映射与平台关键重构点

| 概念 | Android (Kotlin + JNI) | iOS / iPadOS (Swift + C ABI) | macOS (Swift/AppKit + C ABI) | OHOS (ArkTS + N-API + NDK) |
| :--- | :--- | :--- | :--- | :--- |
| `ImpastoRuntime` | `Application` 或 DI Scope 持有；对接 `onTrimMemory` | `@main App` / `AppDelegate` 持有；监听内存告警 | `NSApplicationDelegate` 或业务模块持有（解除进程单例） | `AbilityStage` 持有（跨多 `UIAbility` 窗口共享） |
| `ImpastoWindow` | 绑定 `ComponentActivity`（统一收口 Lifecycle / Settings / Back / Insets / ActivityResult） | 绑定 `UIWindowScene`（原生支持 iPadOS 多窗与独立刷新率） | 绑定 `NSWindow`（以 `NotificationCenter` 监听，**不劫持宿主 `NSWindow.delegate` / `main()`**） | 绑定 `window.Window` + `UIAbilityContext`（原生支持多窗） |
| `ImpastoSurface` | `surface.view: ImpastoView` (`FrameLayout`) | `surface.view: ImpastoView` (`UIView` + `CAMetalLayer`，不再强绑 `UIViewController`) | `surface.view: ImpastoView` (`NSView` + `CAMetalLayer`，支持 `NSSplitView` 单窗多表面) | `@Component ImpastoView({ surface })`（优先 `OH_ArkUI_SurfaceHolder`，**废除 `'impasto_surface_0'` 冲突**） |
| `ImpastoScriptContext` | 后台预热，跨 Activity 重建通过 `detachScript` → `attachScript` 无损搬移 | `async throws prepare()`，支持跨 `UIWindowScene` 迁移 | `async throws prepare()`，支持标签页撕出独立 `NSWindow` | `prepare(): Promise<void>`，支持 `AbilityStage` 预热 |
| 默认薄壳 | `ImpastoActivity`、`ImpastoFragment`（同 Activity 多 Fragment 通过 `decorView` tag 自动共享同一 `ImpastoWindow`） | `ImpastoViewController`（自动关联所在 `UIWindowScene` 的 `ImpastoWindow`） | `ImpastoWindowController` + CLI 运行器 `main_with_launcher`（退化为四对象上层薄壳） | `ImpastoAbility`（自动关联 `AbilityStage` 默认 Runtime 与 Window） |

---

## 6. Rust 四层 Crate 落位与分阶段落地路线（无历史包袱，四端同步切换）

所有改动限制在现有 `crates/embedder`、`crates/engine`、`crates/impasto`、`crates/javascript` 与 `crates/cli/templates`、`examples/*` 内，**不新增 Crate**。

| 阶段 | 核心交付 | 清理与重构动作 | 验收门禁 |
| :--- | :--- | :--- | :--- |
| **Stage 1：Rust 核心四对象正交化 + `SharedRasterEngine`** | `crates/embedder/src/{bridge.rs, window_session.rs}`、`crates/engine/src/host/*` | 1. 建立正交 `EngineBackendFactory` / `RuntimeHandle` / `WindowHandle` / `SurfaceHandle` / `ScriptHandle` 契约。<br>2. 落地 `WindowDisplayClock`、`FocusArbiter`、`BackArbiter`、`InsetProjector` 四大窗口仲裁器。<br>3. 拆分 `RuntimeCore`、`WindowCore`、`SurfaceCore`、`ScriptCore` 与单线程多 `RenderSurfaceId` 的 `SharedRasterEngine` + `SharedFontRegistry` + `SharedImageService`。<br>4. 升级 `WindowSession` 消除自回显。 | `just check` 全绿；`just vsync-check` 全绿；`bench_calls` / `bench_list_scroll` / `bench_gc_animation` 无退化 |
| **Stage 2：插件四级作用域与无窗预热路由** | `crates/embedder/src/plugin/*`、`crates/engine/src/host/plugins.rs`、`crates/impasto` | 1. 确立进程级全局 `CanonicalPathRegistry`。<br>2. 实现 `RuntimeScope` / `WindowScope` / `SurfaceScope` / `ScriptScope` 延迟路由与 `ScriptContextId` 级 `CancelToken`。<br>3. 跑通无窗口 `prepare()`、挂载、跨窗迁移、销毁取消八项 FFI/生命周期单测矩阵（[AGENTS.md](../../AGENTS.md) Rule 5）。 | 全套预热/迁移/销毁取消压力测试通过，零泄漏与零悬空回调 |
| **Stage 3：四端原生层同步切换终态四对象 API 并彻底清理旧代码** | `crates/embedder/{android,ios,macos,ohos}`、`crates/cli/templates`、`examples/*` | 1. Android / iOS / macOS / OHOS **同步切换**到 `ImpastoRuntime` / `ImpastoWindow` / `ImpastoSurface` / `ImpastoScriptContext` / `SharedStateGroup`。<br>2. **彻底删除**旧 `ImpastoHost`、`ImpastoWindowSession`、`ImpastoWindowGroup`、旧 `EngineLauncher::start_async_with_exit`、以及四端散落的全局 `HOSTS` / `WINDOW_SESSIONS` / `SHARED_RUNTIME` 静态表和 OHOS 全局插件覆盖 Bug。<br>3. 完成 macOS 控制权反转（可嵌入 `NSView`/`NSWindow` + 薄 CLI 默认壳）。 | 四端同步验证：<br>① 双 OS 窗口共享 `SharedStateGroup` 与 GPU 缓存；<br>② 单 OS 窗口内嵌 2 个 `ImpastoSurface`（监听 1 份，焦点/IME/返回仲裁与局部 Insets 正确）；<br>③ 预热与跨窗口迁移无损 |
| **Stage 4：两级 `SnapshotBuffer` + 分级 `trimMemory` + 淘汰控制器** | `crates/engine/src/host/*`、`crates/engine/src/raster/*`、四端内存告警接入 | 1. 落地 Tier 1 GPU `SkImage` + Tier 2 0.5x 压缩位图 + Theme 底色兜底，及首帧非空 `LayerTree` 原子替换。<br>2. 落地 `EvictionController`（默认 `Never`，支持显式 `evictScript(keepSnapshot)` 与可选 LRU 策略）。<br>3. 扩展 [VsyncOwnership.tla](../../tools/vsync-ownership/VsyncOwnership.tla) 形式化验证 `DetachScript` / `AttachScript` 跨代转换。 | 后台 `evictScript(keepSnapshot = true)` 且 OS 回收 Surface 后切回：**首帧 0 白屏**，`PlatformView` 与恢复态重建完整，`Runtime.close()` 后零残留线程与内存；`just check` + `just vsync-check` 全绿 |
