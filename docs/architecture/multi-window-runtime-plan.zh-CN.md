# Impasto 多窗口与嵌入式宿主架构规划

> 本文基于真实 App 开发者的精细化控制诉求（原生嵌入、多窗口、单窗口多表面、预热、可控销毁与回收）设计，不以当前代码的历史结构为前提；最后两节给出与当前仓库现状的映射差距及分阶段迁移与验证路线。

---

## 1. 设计目标与工程铁律

### 1.1 目标场景
1. **默认壳开箱即用**：继承 `ImpastoActivity` / `ImpastoViewController` / `ImpastoAbility` 即可运行单页或默认多窗口应用。
2. **原生 App 深度嵌入**：开发者可自行控制框架总入口的创建、持有方式（全局单例或业务域多实例）与彻底释放。
3. **PC / 平板真正多窗口**：同一应用可同时打开多个独立 OS 窗口，共享重资源与可选跨窗口状态，互不干扰。
4. **单窗口多表面嵌入**：一个原生 `Window`（如 Android `Activity`、桌面分栏窗口）内可同时挂载多个独立的 Impasto 区域。
5. **可控预热与内存回收**：支持提前创建/预加载 `JavaScriptContext`、分层响应 `trimMemory`，并支持在超 LRU 上限或显式触发时销毁后台 `JavaScriptContext` 而保留共享热缓存、恢复状态与末帧快照。

### 1.2 核心约束（避免常见反模式）
1. **单一公共编排入口，拒绝多头 Manager**：不拆出平级的 `EngineRuntimeManager` / `JavaScriptRuntimeManager` / `SessionManager` 造成状态分裂；外部只面对 `ImpastoRuntime`、`ImpastoWindow`、`ImpastoSurface`、`JavaScriptContext` 四个一等对象，策略通过接口/配置注入。
2. **所有权严格单向**：`JavaScriptContext` 只持有一个可吊销的窄接口句柄（`SceneEndpoint`）向 `ImpastoSurface` 提交变更，**绝不强持有** `ImpastoRuntime`、`ImpastoWindow` 或 `ImpastoSurface`。
3. **逻辑表面与 OS 缓冲分离**：`ImpastoSurface` 是跨平台统一的逻辑渲染/交互单元；随前后台销毁重建的 `android.view.Surface` / `CAMetalLayer` drawable / `XComponent` 作为内部 `NativeSurfaceHandle`（`SurfaceId` + 同步 `DropWait`）挂载其下。
4. **先回收缓存，再淘汰脚本**：遵循移动端真实内存分布（GPU/图片/Raster 缓存通常远大于轻量 QuickJS 堆），`trimMemory` 默认顺序为：非可见 Surface 缓冲 / 冷 GPU & 图片缓存 → JS GC → 仅在策略允许或显式调用时淘汰后台 `JavaScriptContext`。
5. **内部调度抽象，外部受约束预设**：内部使用 `RuntimeThreadDispatcher` 管理 Lane 亲和性；对外只暴露经过全平台验证的 3 种 `ThreadTopology` 预设，避免自由拼装线程引发死锁和 ANR。
6. **遵守仓库既有工程标准**：不为了拆分模块而新建多余 crate（遵循 [framework-refactoring-plan.md](framework-refactoring-plan.md) 的 0–1 新 crate 原则）；跨窗口共享物理文件/目录资源继续按规范化路径协调（见 [AGENTS.md](../../AGENTS.md)）。

---

## 2. 总体架构与对象模型

### 2.1 四层对象拓扑图

```text
宿主 App（原生工程 / 默认壳 ImpastoActivity / ViewController / UIAbility）
   │  决定 ImpastoRuntime 为进程单例，或按业务域多实例隔离
   ▼
┌─────────────────────────────────────────────────────────────────────────┐
│ 1. ImpastoRuntime  （框架级总入口：create / trimMemory / close）         │
│    ├─ SharedResourcePool                                                │
│    │    └─ GPU Device/Context, Pipeline/Shader Cache, FontCollection,   │
│    │       ImageCache, HttpClient, Canonical PathRegistry               │
│    ├─ WorkerPool                  // 共享 Tokio / 异步 IO / 解码线程池   │
│    ├─ SharedStateGroup[]          // 可选跨窗口/跨表面 KV 状态广播组      │
│    ├─ RuntimeThreadDispatcher (internal)                                │
│    │    └─ 按 ThreadTopology 分发 platform / js / layout / raster / io  │
│    ├─ EvictionController (internal)                                     │
│    │    └─ 执行 JavaScriptEvictionPolicy（默认 Never，支持 LRU/显式）    │
│    └─ AppPluginScope              // 应用级长生命周期插件与共享服务       │
└──────────────────────────┬──────────────────────────────────────────────┘
                           │ owns / tracks (1 : N)
            ┌──────────────┴─────────────────────┐
            ▼                                    ▼
┌─────────────────────────────────┐  ┌────────────────────────────────────┐
│ 2. ImpastoWindow  (1:N OS 窗口) │  │ 4. JavaScriptContext (脚本执行单元) │
│  ├─ WindowLifecycle             │  │  ├─ JS VM 堆 / 定时器 / Promise     │
│  │    (Hidden/Inactive/Resumed) │  │  ├─ ScriptScoped 插件代理与订阅     │
│  ├─ WindowFocus & Display       │  │  ├─ 仅持 SceneEndpoint 弱/可吊销句柄│
│  │    (刷新率 / DPI / 色域)      │  │  └─ 状态机: Created -> Preparing ->│
│  ├─ Configuration & Settings    │  │             Ready -> Attached ->   │
│  │    (暗黑 / 语言 / 字体缩放)   │  │             Detached -> Disposed   │
│  ├─ Back 分发 / DeepLink /      │  └────────────────────────────────────┘
│  │  ActivityResult / 权限回调    │                    ▲
│  ├─ WindowPluginScope           │                    │ bind / unbind
│  │                              │                    │ (支持预热 / 迁移 /
│  └─ 3. ImpastoSurface (1:N)     │                    │  卸载保快照重建)
│       ├─ Scene / Layout /       │                    │
│       │  Compositor (独立视口)  ├────────────────────┘
│       ├─ Pointer / Hover / IME /│    SceneEndpoint (窄接口 + generation)
│       │  A11y / PlatformViews   │
│       ├─ SnapshotBuffer (可选)  │    // 卸载 JS 后保留末帧，避免白屏闪现
│       ├─ SurfaceStateStore      │    // 独立于 JS 存活的恢复态快照
│       ├─ SurfacePluginScope     │
│       └─ NativeSurfaceHandle    │    // 底层 OS drawable（SurfaceId +
│            (可反复销毁重建)      │    // 同步 DropWait 退出契约）
└─────────────────────────────────┘
```

### 2.2 基数关系表

| 关系 | 基数 | 说明 |
| :--- | :--- | :--- |
| `App` ↔ `ImpastoRuntime` | `1 : 1` 或 `1 : N` | 宿主决定单例或业务域隔离 |
| `ImpastoRuntime` ↔ `ImpastoWindow` | `1 : N` | 共享 `SharedResourcePool` 与 `WorkerPool` |
| `ImpastoRuntime` ↔ `JavaScriptContext` | `1 : N` | 可预热创建，不绑定任何 `ImpastoSurface` |
| `ImpastoWindow` ↔ `ImpastoSurface` | `1 : N` | 同一窗口内可嵌多个独立区域，共享窗口级系统监听 |
| `ImpastoSurface` ↔ `JavaScriptContext` | `1 : 0..1`（常规） | 允许为 `0`（预热占位 / 卸载保快照） |
| `ImpastoSurface` ↔ `NativeSurfaceHandle` | `1 : 0..1` | OS 后台回收 Surface 时仅置空 backing handle，不销毁逻辑表面 |
| `SharedStateGroup` ↔ `ImpastoSurface` | `1 : N` | 显式 opt-in 的跨窗口/跨表面 KV 状态同步组 |
| `JavaScriptContext` ↔ `ImpastoSurface`（远期扩展） | `1 : N` | 如未来支持单业务驱动多窗口，仅需允许挂载多个 `SceneEndpoint` |

---

## 3. 核心对象契约设计

### 3.1 `ImpastoRuntime`（框架总入口）
- **职责**：持有共享重资源、线程池、内部线程分发器、淘汰控制器、应用级插件及所有子对象注册表。
- **不包含 `start()` / `stop()`**：多窗口下各窗口可见性独立，顶层不存在单一运行/暂停状态。

```kotlin
class ImpastoRuntime private constructor(...) : AutoCloseable {
    companion object {
        fun create(config: ImpastoRuntimeConfig): ImpastoRuntime
    }

    fun createSharedStateGroup(): SharedStateGroup
    fun createWindow(config: ImpastoWindowConfig): ImpastoWindow
    fun createJavaScriptContext(config: JavaScriptContextConfig): JavaScriptContext

    fun trimMemory(level: MemoryPressureLevel)
    override fun close() // 严格逆序: Windows/Surfaces -> JavaScriptContexts -> SharedResources -> WorkerPool
}

data class ImpastoRuntimeConfig(
    val threadTopology: ThreadTopology = ThreadTopology.MERGED_UI,
    val memoryBudget: MemoryBudget = MemoryBudget.default(),
    val evictionPolicy: JavaScriptEvictionPolicy = JavaScriptEvictionPolicy.Never,
    val graphicsBackend: GraphicsBackend = GraphicsBackend.AUTO,
    val appPlugins: List<ImpastoAppPlugin> = emptyList(),
    val cacheDir: Path? = null,
    val debugConfig: DebugConfig? = null,
)
```

### 3.2 `ImpastoWindow`（OS 窗口级）
- **职责**：聚合单一 OS 窗口（`Activity` / `UIWindowScene` / `NSWindow` / `WindowStage`）的全部系统监听，避免同窗口多 `ImpastoSurface` 时重复注册 `SettingsObserver`、`OnBackPressedCallback`、`ActivityResult` 等。

```kotlin
class ImpastoWindow internal constructor(...) : AutoCloseable {
    val id: WindowId
    val lifecycle: WindowLifecycle // Hidden / Inactive / Resumed（叠加 focus）

    fun createSurface(config: ImpastoSurfaceConfig): ImpastoSurface
    fun attachSurface(surface: ImpastoSurface)   // 支持跨窗口迁移
    fun detachSurface(surface: ImpastoSurface)

    fun setLifecycle(state: WindowLifecycle)
    fun setFocus(focused: Boolean)
    fun onDisplayChanged(display: DisplayInfo)
    fun onConfigurationChanged(settings: PlatformSettings)
    fun onBackPressed(): Boolean
    fun onNewIntent(url: String)

    fun registerPlugin(plugin: ImpastoWindowPlugin)
    override fun close()
}
```

### 3.3 `ImpastoSurface`（可嵌入逻辑渲染与交互区域）
- **职责**：真正的 UI 合成、交互与脚本挂载点；拥有独立视口、`Scene / Layout / Compositor`、`SnapshotBuffer`、`SurfaceStateStore` 与 `NativeSurfaceHandle`。

```kotlin
class ImpastoSurface internal constructor(...) : AutoCloseable {
    val id: SurfaceId
    val view: PlatformSurfaceView // 供宿主挂载到原生 View 层级

    // 脚本挂载/卸载/淘汰（与底层 NativeSurfaceHandle 生命周期解耦）
    fun attachScript(context: JavaScriptContext, options: AttachScriptOptions = ...)
    fun detachScript(keepSnapshot: Boolean = true): JavaScriptContext?
    fun evictScript(keepSnapshot: Boolean = true)

    // 显式状态保存/恢复（脱离 JavaScriptContext 存活）
    fun saveState(): SurfaceStateSnapshot
    fun restoreState(snapshot: SurfaceStateSnapshot)

    // 区域级扩展点
    fun registerPlugin(plugin: ImpastoSurfacePlugin)
    fun registerPlatformView(kind: String, factory: PlatformViewFactory)
    fun openExternalTexture(spec: ExternalTextureSpec): ExternalTexture

    override fun close()
}
```

### 3.4 `JavaScriptContext`（脚本执行单元）
- **职责**：纯粹的 JS 执行环境（堆、模块、字节码、定时器、Promise、脚本级事件订阅）。
- **硬边界**：不强持有 `ImpastoWindow` / `ImpastoSurface` / `Activity`；通过窄接口 `SceneEndpoint` 通信：

```text
JavaScriptContext ──commitMutations(gen, batch)──► SceneEndpoint ──► ImpastoSurface (Scene/Layout)
JavaScriptContext ◄──dispatchEvent(gen, event)──── SceneEndpoint ◄── ImpastoSurface (Input/Vsync/Lifecycle)
```

每次 `attachScript` 生成递增的 `generation: u64`；一旦 `detachScript` / `evictScript`，`SceneEndpoint` 立刻标记该 `generation` 失效，所有在飞的提交/Vsync/回调全部静默丢弃。

### 3.5 插件作用域划分（解决“杀 JS 不崩插件”）

| 层级 | 生命周期归属 | 典型插件 | `evictScript()` 时的行为 |
| :--- | :--- | :--- | :--- |
| **`ImpastoAppPlugin`** | `ImpastoRuntime` | HTTP 连接池、SQLite（路径锁）、日志、全局缓存 | **保持存活**，仅取消被卸载脚本名下的请求/订阅 |
| **`ImpastoWindowPlugin`** | `ImpastoWindow` | 权限申请、ActivityResult、DeepLink、系统 UI | **保持存活**，释放已卸载 Surface/脚本的回调引用 |
| **`ImpastoSurfacePlugin`** | `ImpastoSurface` | 局部 PlatformView（WebView/Video/Map）、区域级手势桥接 | 按插件声明选择“随脚本销毁”或“随 Surface 保留” |
| **Script 订阅 / 回调** | `JavaScriptContext` | 定时器、`EventEmitter`、未完成 Promise | **强制取消并清理**，禁止回调到已销毁 VM |

---

## 4. 线程模型：`RuntimeThreadDispatcher` 与 `ThreadTopology`

内部 `RuntimeThreadDispatcher` 维护 5 类带亲和性约束的逻辑 Lane：
- `platform`：OS 主线程（Window、Surface 回调、IME、A11y、PlatformView）
- `js`：每个 `JavaScriptContext` 强钉死在单一串行 Lane
- `layout`：Scene/Layout 计算队列
- `raster`：每个 `ImpastoSurface` 的 GPU 提交队列（共享 `SharedResourcePool` 的基础资源）
- `io`：全局共享 `WorkerPool`（Tokio + 图片解码 + 后台任务）

对外仅开放 3 种经过全平台回归验证的预设枚举：

| 预设 | `js` Lane | `layout` Lane | `raster` Lane | 适用场景 |
| :--- | :--- | :--- | :--- | :--- |
| **`MergedUI`**（默认） | 主线程（启动后迁入） | 主线程 | 独立渲染线程 | 移动端最低输入/IME/PlatformView 延迟 |
| **`DedicatedJS`** | 每 `JavaScriptContext` 独立线程 | 跟随 JS 或独立 | 独立渲染线程 | 重 JS 计算，隔离主线程手势/转场 |
| **`SharedJS`** | 同组多 `JavaScriptContext` 共享 1 条 JS 线程 | 跟随 JS | 独立渲染线程 | 多卡片/多标签，控制线程数与栈内存 |

**不可妥协的同步契约**：无论哪种拓扑，OS `surfaceDestroyed` 返回前，渲染线程必须已通过 `beginDestroy(id)` + 同步 `DropWait.wait(id)` 停止触碰底层 `NativeSurfaceHandle`。

---

## 5. 内存管理与 `trimMemory` 分级矩阵

| 资源 | 归属 | `Moderate` | `Background / Critical` | `evictScript()` | `Runtime.close()` |
| :--- | :--- | :--- | :--- | :--- | :--- |
| GPU Device / Pipeline Cache | `SharedResourcePool` | 保留 | 按预算收缩 | **保留** | 释放 |
| FontCollection / Shaping Cache | `SharedResourcePool` | 保留 | 淘汰冷字体 | **保留** | 释放 |
| Image Decode / GPU Texture Cache | `SharedResourcePool` | 淘汰冷项 | 清空非可见纹理 | **保留**（受预算控制） | 释放 |
| HttpClient / DiskCache / 路径锁 | `SharedResourcePool` | 保留 | 关闭空闲连接 | **保留** | 释放 |
| `NativeSurfaceHandle` / Swapchain | `ImpastoSurface` | 保留 | 非可见由 OS 回收 | 视可见性 | 同步销毁 |
| `Scene` / `Layout` 树 | `ImpastoSurface` | 保留 | 保留/降级 | 释放（可留快照） | 释放 |
| `SnapshotBuffer`（末帧纹理） | `ImpastoSurface` | 保留 | 丢弃释放 | 按参数决定 | 释放 |
| `SurfaceStateStore`（恢复态） | `ImpastoSurface` | 保留 | 保留 | **保留** | 释放 |
| `JavaScriptContext` VM / 堆 | `JavaScriptContext` | 可选 GC | 强制 GC | **销毁** | 销毁 |

---

## 6. 关键状态机与安全时序

### 6.1 `evictScript(keepSnapshot = true)` 时序
```text
1. 递增/吊销 SceneEndpoint generation（立即阻断在飞提交与回调）
2. 若 keepSnapshot == true，从 Compositor 截取/锁存一帧轻量 SnapshotBuffer
3. 保存最新 SurfaceStateSnapshot 到 ImpastoSurface.SurfaceStateStore
4. 取消 Script 级订阅、未完成原生请求与定时器；通知 SurfacePlugin 解绑脚本
5. 清理 Scene/Layout 树（按声明决定 PlatformView 暂挂或销毁）
6. 在该上下文绑定的 jsLane 上执行 JavaScriptContext.dispose()
7. 若之后重新 attachScript(newCtx, restoreFrom)：
   新脚本首帧提交完成 -> 原子替换 SnapshotBuffer -> 恢复正常帧循环
```

### 6.2 多窗口/嵌套场景组合验证
| 场景 | 对象组合 |
| :--- | :--- |
| 移动端全屏单页（默认壳） | `1 Runtime` → `1 Window` → `1 Surface` → `1 JavaScriptContext` |
| PC / iPadOS 多窗口 | `1 Runtime` → `N Window` → 各 `1 Surface` → 各 `1 JavaScriptContext` |
| 原生 Activity 内嵌多 Impasto 区域 | `1 Runtime` → `1 Window` → `N Surface` → 各 `1 JavaScriptContext` |
| 启动预热 | `1 Runtime` → 提前创建 `JavaScriptContext.prepare()`，打开窗口再 `attachScript()` |
| Activity 配置重建 | `oldWindow.detachSurface(surface)` → `newWindow.attachSurface(surface)`（`JavaScriptContext` 无感存活） |
| 后台 LRU 回收重 JS 页面 | 保留 `Runtime` + `Window` + `Surface`（含 Snapshot & StateStore），仅销毁 `JavaScriptContext` |

---

## 7. 跨平台映射表

| 概念 | Android (Kotlin) | iOS (Swift) | OHOS (ArkTS) | macOS (Swift) | Rust (`embedder` + `engine`) |
| :--- | :--- | :--- | :--- | :--- | :--- |
| `ImpastoRuntime` | `ImpastoRuntime` | `ImpastoRuntime` | `ImpastoRuntime` | `ImpastoRuntime` | `RuntimeHandle`（显式持有 `WorkerPool` + 共享资源 + Dispatcher） |
| `SharedStateGroup` | `SharedStateGroup` | `SharedStateGroup` | `SharedStateGroup` | `SharedStateGroup` | `WindowSession`（现有 [window_session.rs](../../crates/embedder/src/window_session.rs)） |
| `ImpastoWindow` | `ImpastoWindow` | `ImpastoWindow` | `ImpastoWindow` | `ImpastoWindow` | `WindowHost`（聚合生命周期 / Display / Focus / Configuration） |
| `ImpastoSurface` | `ImpastoSurface`（+ `ImpastoView`） | `ImpastoSurface`（+ `UIView`） | `ImpastoSurface` | `ImpastoSurface`（+ `NSView`） | `SurfaceHost`（`Scene` / `Layout` / `Compositor` / `StateStore` / `SnapshotBuffer`） |
| `NativeSurfaceHandle` | `ImpastoSurfaceView` | `CAMetalLayer` | `XComponent` | `CAMetalLayer` | `Surface` + `SurfaceId` + `DropWait` |
| `JavaScriptContext` | `JavaScriptContext` | `JavaScriptContext` | `JavaScriptContext` | `JavaScriptContext` | `ScriptHost`（QuickJS VM + `SceneEndpoint`） |
| 默认壳 | `ImpastoActivity` / `ImpastoFragment` | `ImpastoViewController` | `ImpastoAbility` | `ImpastoWindowController` | — |

---

## 8. 与当前仓库现状的差距及分阶段落地计划

### 8.1 当前代码主要差距
- **全局隐式状态**：Android 与 OHOS 的 `SHARED_RUNTIME (WeakWorkerPool)`、`WINDOW_SESSIONS`、`HOSTS` 均放在 Rust 全局 `static` 表中（见 [android/app/mod.rs](../../crates/embedder/src/android/app/mod.rs)、[android/app/lifecycle.rs](../../crates/embedder/src/android/app/lifecycle.rs)、[ohos/host.rs](../../crates/embedder/src/ohos/host.rs)）。
- **macOS 仍为单例**：[macos/host/ImpastoHost.swift](../../crates/embedder/macos/host/ImpastoHost.swift) 强校验 `Self.current == nil`，[macos/app.rs](../../crates/embedder/src/macos/app.rs) 独立创建 `WorkerPool::new()`。
- **OHOS 未暴露共享状态组**：`ImpastoHost.ets` 固定在 `start()` 内新建 `windowSessionId`。
- **Window 与 Surface 未显式分层**：Android 上每个 [ImpastoHost.kt](../../crates/embedder/android/host/src/main/kotlin/dev/impasto/host/ImpastoHost.kt) 各自注册一份 `SettingsObserver`、`OnBackPressedCallback` 与 `ActivityResult` 监听；同 Activity 内嵌多表面时存在重复监听。
- **JS 与 Engine 紧耦合**：[crates/engine/src/host/runtime/boot.rs](../../crates/engine/src/host/runtime/boot.rs) 中 `UiEngine` 直接拥有 QuickJS VM/`Session`，尚无 `SceneEndpoint` 解绑与 `generation` 吊销协议。

### 8.2 分阶段迁移路线（每阶段独立可交付、可回滚）

| 阶段 | 核心交付 | 风险与兼容性 | 验收标准 |
| :--- | :--- | :--- | :--- |
| **Phase 1：引入 `ImpastoRuntime` + 统一四端多窗口** | Android/iOS/OHOS/macOS 暴露 `ImpastoRuntime`（显式持有 `WorkerPool`、`SharedStateGroup`、`close()`、`trimMemory()`）；消除 macOS 单例限制；补齐 OHOS 外部 `SharedStateGroup`；保持 `ImpastoActivity` 等默认壳兼容 | 低（不改 JS/渲染核心） | 四端均可创建双窗口共享 `SharedStateGroup`；最后一个实例释放后无残留线程/内存；现有 `SharedWindowsTest.kt` 等全绿 |
| **Phase 2：拆分 `ImpastoWindow` 与 `ImpastoSurface`** | 将窗口级 `Lifecycle / Focus / Display / Settings / Back / Permission` 上移到 `ImpastoWindow`；`ImpastoSurface` 专注区域级渲染/交互/迁移；同步支持“单 Window 挂多 Surface” | 中（涉及各平台宿主壳重构） | Android 单 Activity 内嵌 2 个 `ImpastoSurface` 时系统监听仅注册 1 份，且独立视口、独立焦点/IME、可单独关闭 |
| **Phase 3：解耦 `JavaScriptContext` 与 `SceneEndpoint`** | 在 `crates/engine` 与 `crates/javascript` 间定义窄接口 `SceneEndpoint` + `generation` token；支持 `prepare()`、`attachScript()`、`detachScript()`；划分 `App/Window/Surface/Script` 插件作用域 | 高（触碰核心 FFI 与线程迁移） | 覆盖异常传播、getter 重入、GC/finalizer、VM 销毁重建、跨代丢弃、线程切换、提前退出清理等全套单测与压力测试；release A/B 基准（`bench_calls` / `bench_list_scroll` / `bench_gc_animation`）无退化 |
| **Phase 4：分级回收 + `SnapshotBuffer` + `ThreadTopology` 预设** | 落地 `SnapshotBuffer` 原子替换、`JavaScriptEvictionPolicy`（默认 `Never`，提供 LRU 与显式 `evictScript()`）；收敛内部 `RuntimeThreadDispatcher` 与 3 种对外预设，替换分散的 `dedicated_ui: bool` | 中 | 后台 `evictScript(keepSnapshot = true)` → 切回重建首帧无白屏闪现；无悬挂回调与内存泄漏；`just check` 及各平台 GPU/表面生命周期测试通过 |

---

## 9. 动手前需拍板的关键决策

1. **首期重点优先级**：是优先推进 **Phase 1（`ImpastoRuntime` + 解除 macOS 单例 + 四端对齐）**，还是先做 **Android 端的 `ImpastoWindow` / `ImpastoSurface` 拆分原型**？
2. **后台 `evictScript` 时的 `PlatformView` 语义**：当某 `ImpastoSurface` 的 `JavaScriptContext` 被销毁但表面保留快照时，其内部挂载的原生 `WebView` / `Video` / `MapView` 默认是**一并销毁**，还是允许插件声明**暂挂保留**？
3. **`SharedResourcePool` 的 GPU Context 策略**：Phase 1–2 是否先共享 `WorkerPool` + `ImageCache` + `FontCollection` + `PipelineCache` 文件缓存（实现简单、无跨上下文同步风险），还是在目标平台（如 Vulkan/Metal）进一步推进进程级共享 GPU Device/Context？
4. **旧 API 兼容策略**：现有的 `ImpastoHost` / `ImpastoWindowSession`（Android）/ `ImpastoWindowGroup`（iOS）是直接作为薄适配层保留并标记 `@Deprecated`，还是在 0.x 阶段直接切换为新 API？
