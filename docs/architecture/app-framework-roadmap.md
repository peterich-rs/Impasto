# 把 Impasto 的窗口、输入和绘制能力组合成可交付的 App 框架

下方进度表记录当前实现与发布证据。详细设计采用 `750a8d5` 加审查时工作树为基线，所附行号和接口草案用于追溯设计。数字预算为发布验收目标，设备帧率留待实测。

## 审查结论与迁移影响

五条 P0 及 P1/P2 主链路均已落地；因框架尚未对外发布，工作树已直接清理过渡期兼容入口并让 `gallery-solid` 与 `devtools-desktop` 切到最新框架接口：

- **单一入口与默认行为**：引擎默认且仅保留 Edge-to-Edge 根视口（移除 `AutoInset` 与 `setViewportInsetPolicy`）；`@impasto/solid-ui` 主入口统一导出带默认主题皮肤的表单控件（移除 `./styled` 子入口），`Toast` 统一返回 `null`，`VirtualList` 统一为 `estimatedItemSize` + `controller`，`Theme` / `ButtonSize` 移除旧别名。
- **异步与强约束收口**：`@impasto/solid-router` 的 `push/pop/replace/popTo/reset` 统一返回 `Promise<NavigationResult>` 并仅保留 v2 持久化格式；`@impasto/form` 统一使用异步 `submit`；`KeyboardType::Multiline` 与旧 iOS 键盘 C ABI 符号、`--html` 旧版浏览器 DevTools 及 `strict_dependencies` 开关均已移除（应用默认强制校验 `[dependencies]`）。
- **示例 dogfooding**：`examples/gallery-solid` 与 `examples/devtools-desktop` 已接入 `@impasto/app`（`AppRoot`）、`SafeAreaView`、`useToast`、共享 `Divider` 与新版列表/路由接口；`PickedMedia` 的 `scope`/`relativePath` 与 `Button.label` 作为常规便利字段保留。

## 实现进度

下表以当前工作树为准。后续章节保留实现合约、依赖关系和发布门禁。设备证据只涵盖实际运行的环境。

|工作流|已实现能力|仍需验证的发布条件|
|---|---|---|
|P0-1 / P0-2|窗口 viewport 策略、安全区消费、键盘避让、iOS 键盘动画元数据、编辑连接动作键、Field 焦点控制和空白轻触失焦|iOS 实机的浮动键盘、中文组合、VoiceOver 和键盘动画。Android 真机矩阵覆盖到实际接入的设备与系统版本。|
|P0-3 / I1–I3|选图返回 scoped URI。图片按节点和代次回报加载结果，支持 HTTP 缓存、预取取消与缓存清理、占位、回退、淡入、tint 和九宫格。|三端选图到提交的实机流程、移动设备上的图像金图和缓存容量压力。|
|P0-4 / P0-5 / 1A / 1B|Button 默认样式来源、扁平 Field 与路由页壳、hitSlop、单边边框的布局和绘制、相同边宽兼容。|同设备的节点数、录制耗时和输入至呈现预算对照。|
|2A–2B / 3A–3E|局部原生样式环境、Portal 与回收槽环境传递、Recipe、Field 行为原语及 styled 皮肤、RTL Pager、Scaffold、Toast 和泛型表单。|不同系统的阅读方向、屏读与焦点矩阵、Pager 手势和隐藏页的设备行为。|
|4A–4C|Timing、取消与完成编排、独立缩放、颜色轨道、声明式过渡、手势组合和局部坐标。|高刷与后台恢复的设备时序、旋转和滚动争用的输入呈现预算。|
|5A–5C|URL 参数和 Link、守卫事务、Tab 栈持久化、嵌套 Outlet、按路由指定转场和透明 modal 焦点管理。|三端预测性返回取消与焦点恢复。|
|6A–6D / C3|统一资源目录和测试类型检查、模板严格依赖、构建风味与常量、OTA 风味身份、三端品牌资源生成、AppRoot 链接与生命周期适配及恢复、外部路径和 Git tag 添加。|iOS 模拟器及真机启动屏和资源签收、发行签名矩阵、真实壳配置冲突与迁移。|
|A1 / A2 / C1 / C2|嵌套滚动、横向和 RTL 虚拟列表、规则网格和索引定位、GIF/WebP 动图、零包装 Slot、声明式 Masonry。|设备复用与内存压力、动图后台行为、滚动和瀑布流负载预算。|
|B1 / B2|Android 能力查询、按原生工厂选择合成模式、纹理释放和触摸映射。WebView 保留矩形覆盖，场景合成由应用显式选择。|完整 WebView 设备矩阵仍是生产门禁。验收需覆盖透明弹层、键盘、TalkBack、焦点恢复、独立 Surface 和延迟。|

### 本轮发布验证

- 批次 3 门禁检查（`cargo fmt --all -- --check`、`just boundaries`、`just style-check`、`cargo clippy`、`cargo test --locked -p engine -p cli`、`just solid`、`just typecheck`）通过；框架无头测试新增多 span 样式 `runs` 与 BiDi 富文本选区用例及 `KeyboardAvoidingView` 动画增量用例。
- `blank` 和 `tabs` 均从空目录生成并通过类型分析和无头测试。macOS 风味样本启动并呈现首帧，核对了 `.app` 的 bundle identifier、显示名、ICNS 引用及签名。Android 品牌样本通过 Gradle 资源链接，核对了合并 Manifest 的应用 ID、显示名、启动主题、图标和 Deep Link。
- Android arm64 APK 构建、Lint、16 KiB ELF 对齐检查及 `:impasto-host:testDebugUnitTest` 通过。Pixel 9（API 37，1080 × 2424，120 Hz）真机 `just android-device-test` 通过 30 项执行用例（Vulkan/GLES 按后端预期跳过 3 项，0 失败）：
  - 修复 `PlatformViewLayer.CompositedSlot` 在 `SCENE_COMPOSITED` 下 `scrollTo(0, 0)` 与纹理坐标系对齐后，矩阵实测覆盖上/左边界部分裁切像素定位、圆角裁切角落像素与触摸穿透、`opacity: 0.5` + `scale: 0.75` 混合、HTML `<input>`/`<textarea>` 中文 IME 组合输入与和 Impasto `Field` 间的焦点往返恢复、嵌套滚动、`cancelIfCovered` 手势取消、TalkBack 遮挡隐藏（`IMPORTANT_FOR_ACCESSIBILITY_NO_HIDE_DESCENDANTS`），以及 GLES `RECT_OVERLAY` 回退。
  - Pixel 9 Chromium WebView `<canvas>` WebGL（`present=true`）在 `SCENE_COMPOSITED` Vulkan 场景采集到 `scenePixel=ff00ff00`（非受保护独立 GL `<canvas>` 可随纹理合成；DRM 隐私 `SurfaceView` 等独立硬件层仍需走 `RECT_OVERLAY`）。20 帧 Choreographer 帧间隔采样为 `p50=8.32 ms`、`p95=8.32 ms`（120 Hz 预算内零丢帧）。
  - `ViewportObserver` 新增 API 24–29 `adjustLegacyImeBottom` 防双缩守卫与 JVM/仪器测试。修复 Android GLES 实例默认剥离 `DEBUG | VALIDATION`、将 Android `PASSTHROUGH_SHADERS` 收窄至 Vulkan 1.2+（新增安全模式回退）并接入 `wgpu` 初始化日志桥后，在 `PBDM00`（Android 10 / API 29，Adreno 616）与 Pixel 9 上均已实机通过 `ImeResizeTest`（软键盘展开稳态与收起可见区无双缩）及 `CanvasRenderingTest`（Vulkan & GLES）与 `PlatformContentTest[GLES]` 等 25 项执行用例（`PBDM00` 仅剩 ColorOS `AutofillEditingTest` 与横竖屏 `InvalidProtocolBufferException` 3 项非渲染系统测试问题，5 项 Vulkan HardwareBuffer 合成用例按预期跳过）。
- `embedder-ios` 补齐 `metrics.keyboard_animation` 持久化、`keyboardFrameEndUserInfoKey` 立即采样及 `KeyboardAvoidingView` 的 `translate` 时序动画同步，`aarch64-apple-ios-sim` 编译检查通过。当前主机缺少可运行的 iOS 模拟器运行时且未连接 iOS 真机，真机键盘动画 Instruments trace 录帧与系统交互矩阵待连机验收。

## 必须先修订的设计判断

|风险|仓库证据|照原案实施的后果与裁决|
|---|---|---|
|高 · 安全区消费无所有者|`crates/engine/src/js/player/mod.rs:526` 用四边 max 缩 viewport，另在 532 设置物理安全区；`packages/solid-ui/src/KeyboardAvoidingView.tsx:23` 命令式重写四边|另写一个 Component padding 仍会被 Inline 覆盖。引入按窗口读取的“已消费边距”，明确宿主、根、Scaffold、嵌套组件各消费多少。普通背景仍能画到屏幕边缘。|
|高 · IME 编码和焦点身份|`packages/solid-ui/src/field/keyboard.ts:39` 附近与 `crates/engine/src/js/player/nodes.rs:62` 显式映射 0–7；`session/input.rs` 的 ReplaceIme 带 client/sequence|删除中间 Multiline 并按枚举顺序编码会使旧 bundle 的键盘错位。动作只发给产生它的 editing client；按下返回键后换焦时迟到的 action 不能提交下一个 Field。|
|高 · 本地图片授权与代次|`packages/image-picker/src/types.ts` 的 PickedMedia 交付相对路径；`crates/impasto/src/image.rs:85` 已有带 Subscription 的 provider；`host/cache_cmds.rs:85` 起会检查结果代次|仅改 TS 接口不会生成 URI。任意绝对路径与 URL 作为全局事件键会扩大读取面或把旧结果交给新节点。以 scoped URI 为公开表示，按节点绑定代次通知。|
|高 · 样式协议冲突|`crates/engine/src/style/property.rs:190` 的 110–113 已是 BorderCurve、Cursor、PointerEvents、ContainerType；`packages/solid-renderer/runtime/style.ts:22` 已创建三种样式来源|冻结旧编号，新增键从完整表分配，并审查 style/static_pool.rs 的版本化编解码；复用 bindBox/bindStyle。禁止为 Button 改变全局 origin 排序。单边条直接拼成四矩形会破坏圆角、半透明接缝与超椭圆。|
|高 · 对外返回类型和系统返回|`packages/solid-router/src/stack.ts:48` 起的 push/pop 等返回 boolean，约 311 行写 `[1,...paths]`；`packages/form/src/index.ts:5` 有同步 handleSubmit|原处返回 Promise 会令既有 `if (pop())` 或表单判断恒真。系统返回要求当场决定归属；异步授权和提交须另设可等待入口。|
|高 · Android 合成条件不成立|`crates/embedder/android/host/build.gradle.kts:12` 为 minSdk 24；`ExternalTexture.kt:54` 起存在 API 33 条件、受限回读；`tree/platform_view.rs:43` 只判断矩形 overlay 能力|相机已有 surface 不证明任意 WebView 可离屏、可输入、可访问。按帧从 overlay 切纹理会丢焦点或重建原生视图。设计验证通过后按宿主能力和 view kind 在创建时固定策略。|
|高 · 在布局期间回调 JS|`crates/engine/src/tree/layout.rs`、`layout_store.rs` 管理 Taffy 测量与缓存；`js/player/mod.rs` 通过内部 tree 借用进入树操作|允许任意 JS 在测量中改树、抛错或递归测量会破坏借用、缓存和帧预算。先交付已验证的声明式布局描述；任意 JS 回调要另做可重入协议的设计审查。|
|中 · 树预算与真实职责|`packages/solid-ui/src/toolchain.test.tsx:173` 统计创建节点、FFI、style resolve；`packages/solid-renderer/runtime/slot.ts:24` 创建独立 owner，支持 detach/discard；`geometry.ts:24` 的 Portal 返回 null|创建数、存活数、最深路径、绘制 pass 各量各的。直接用 render 的首个返回值为 root 无法保证动态行身份。Toast 当前返回 NodeHandle；关闭态改 null 涉及公开类型。|
|中 · 主题和入口兼容|`packages/solid-ui/src/use-theme.ts:5` 订阅主题；`primitives/forms.tsx:112` 导出 RadioGroup.Root/Item；`primitives/index.ts` 还导出 styled Field|最近 Provider 不能写整个窗口的原生环境。直接替换根导出的组件签名会破坏现有 compound 用法。行为、皮肤、标准 App 集成分别提供可单独导入的入口。|
|中 · CLI 工作量估错|`crates/cli/src/dependencies.rs:15` 已支持 builtin/path/git+tag，83 行接受 lock v2；`sync.rs:48` 扫描所有纯 TS 包，108 行只扫 src；`bundler/src/bundle.rs:293` 固定 assets|缺口是 add 入口、声明依赖的解析一致性和可复现的构建输入。复用 resolver/锁与现有 Generated.xcconfig，避免重写原生壳。|
|中 · 动画/图片接口许诺超出实现|`motion/mod.rs:171` 包含 ShaderUniform；`runtime/motion.ts` 的 spring 取消函数只退订完成通知；`ShaderEffect.tsx:44` 目前有内外两层|取消动画必须停止原生 track。shader 动画按窗口可见性停时钟。Spinner 的一节点目标需绑定到单个宿主并实测。纹理顶点乘色与按 alpha 蒙版替换颜色语义不同，tint 必须定义并用彩色输入验收。|

## 分层契约与两条消费路径

|所有者|承诺的能力|消费者|
|---|---|---|
|Engine / Session|以逻辑点表达几何、编辑连接、命中/竞技、布局、动作采样、不可变绘制快照。策略按窗口、子树或节点设定|JS bindings、非 JS Session、测试驱动|
|Raster|记录命令的单一编码和着色、已有纹理/字形资源、可合成属性的采样|Embedder 的 Raster TaskRunner|
|Embedder / Plugin SDK|宿主采集系统事实，管理窗口、IME、I/O、纹理租约、取消与投递；插件通过 AppPaths/ImageRegistry 等能力合约扩展|官方和第三方插件，无需 engine 私有类型|
|solid-renderer|类型化 scene 与宿主节点绑定、静态模板与动态挂载等价、按 owner 清理订阅|自建 UI 和 solid-ui/primitives|
|solid-ui/primitives → solid-ui|行为层负责输入/键盘/语义/受控状态；默认组件在同一行为上提供主题、slots、无障碍标签和惯用布局|设计系统直接组装原语；常规页面直接用 styled 组件|
|solid-router / form / 应用组合包|路由事务、表单状态各自独立；建议新增轻量 `@impasto/app` 统一安装窗口策略、主题、Overlay、Toast 和错误边界；接收路由、恢复、Linking、AppState 适配器|blank 模板可只用 renderer，标准 tabs 模板显式声明所用依赖；相机、数据、i18n 等插件按需接入|

例如全屏编辑器只在浮动工具栏消费 top inset，并自定义背景轻触策略。常规交易 App 可采用以下目标用法；Scaffold 统一分派顶部/底部消费，Field 按当前编辑连接移动焦点。两者共享同一个 Engine 与 Raster。

```tsx
<AppRoot viewport="edge-to-edge" dismissKeyboardOnBackgroundTap>
  <Scaffold header={<NavigationBar title="个人资料" />} avoidKeyboard>
    <Field label="邮箱" keyboard="email" action="next" />
    <Field label="昵称" action="done" />
    <Button variant="primary" onClick={save}>保存</Button>
  </Scaffold>
</AppRoot>
```

以下各卡中的接口为增量签名，保留已有字段/重载。路径缩写 E、R、H、SDK、CLI 分别指 crates/engine/src、crates/raster/src、crates/embedder、crates/impasto/src、crates/cli/src；Renderer、UI、Router 指 packages/solid-renderer、packages/solid-ui/src、packages/solid-router/src。标为“新增”的文件是拟建位置。

## P0 · 五个可独立合入的 PR

### P0-1 窗口指标、根布局与键盘

- **改动面** E/session/metrics.rs、js/player/{mod.rs,vm/bindings/scene.rs}、js/scene.js；H/common 窗口指标命令、ios/{include/impasto_ios.h,src/input.rs,host/ImpastoViewController.swift,host/ImpastoHost.swift}、Android ViewportObserver.kt、macOS window.rs；Renderer/src/scene.ts，UI/{SafeArea.tsx（新增）,KeyboardAvoidingView.tsx,props.ts,index.tsx}。
- **合约** `enum ViewportInsetPolicy { AutoInset, EdgeToEdge }`；`Metrics.keyboard_animation: Option<KeyboardAnimation>`，duration 用受检毫秒，curve 在 Swift 映射为命名枚举，未知保留 unknown。保留旧 C 符号；增加含窗口、bottom、duration、curve 的消息，与本次指标更新关联。ImpastoHost.swift:668 现在仅按 bottom/occlusion 去重；动画开始的通知可能早于 guide 几何变化，应以 transition id 保留或更新元数据，把同一 surface 的几何与动画作为一次快照投递。Android 逐帧数据直接布局，iOS guide 已给中间值时不得再次启动插值。macOS 从对应窗口取得可用 safe area，覆盖全屏切换。
- **JS** `scene.setViewportInsetPolicy(policy: "auto"|"edge-to-edge"): void`；windowMetrics 增 `viewportPolicy`、`consumedInsets: WindowInsets`、`keyboardAnimation?`。原 metrics 保持 viewport width/height，viewInsets 从原始指标读取。切策略即用缓存 metrics 重算、通知一次，热重载、旋转和第二窗口各自正确。hooks 为 `useWindowMetrics(): Accessor<WindowMetrics>`、`useSafeAreaInsets(): Accessor<WindowInsets>`、`useKeyboardHeight(): Accessor<{height:number,visible:boolean,occlusion?:WindowMetrics["keyboardOcclusion"],animation?:KeyboardAnimation}>`。visible 包含浮动遮挡；raw hook 始终返回原始值。
- **消费算法** 每条边传递已消费的物理遮挡 C，所需遮挡 D，布局增量为 max(0,D−C)，子树继承 max(C,D)。键盘和安全区重叠取 max。SafeAreaView(edges?, mode?:'padding'|'margin') 的作者盒与 inset 通过专用内层布局盒组合，可保留百分比、逻辑边、class 和动态 padding。KeyboardAvoidingView(behavior?,target?,enabled?,extraOffset?) 共用该机制，extraOffset 只在启用且有效避让时计一次；scroll 只滚实际受遮挡焦点；translate 需保留作者 transform。Portal 重新以目标窗口/容器坐标建立消费上下文。
- **验收** bottom safe=34、IME=300、作者 bottom=12，组合后的业务内容离物理底部 312，auto 与 edge 各跑一遍；嵌套两层、禁用/换行为、键盘已开再 mount、浮动键盘、横屏和模态锚点均测。原其他三边、metrics 宽高兼容。iOS 录入时序、Android edge-to-edge 宿主与实际根尺寸配对核验，防 OS 和 Engine 各缩一次。

### P0-2 编辑连接、轻触背景与动作键

- **改动面** E/session/input.rs、tree/gesture.rs、js/player/{nodes,mod}.rs 及 VM 映射；H/common/src/ime.rs、android/{src/textinput.rs,host 下 TextInput.kt 和 NativeBridge.kt}、iOS input.rs、头文件及 ImpastoTextInput.swift，macOS text_client.rs；Renderer/src/{jsx,scene}.ts；UI/field/{keyboard,controller}.ts、shell.tsx、UI/props.ts。
- **合约** `InputEvent::ImeAction { client: u64, action: TextInputAction }`；`ImeState.options: ImeOptions`，独立 multiline/secure/autocorrect/spellcheck/capitalization。保留 setImeConfig(k,a)，新增第三个 options，旧码 1 翻译 multiline，8 分配 decimal，native action code 显式翻译。Android IME flags 按输入 class 支持度设置；系统无对应选项时标记为 hint。Swift 对邮箱、URL、密码默认关闭纠错和大小写。secure 同时控制显示、宿主安全输入及辅助功能值暴露。
- **行为** `FieldController.blur():void; isFocused():boolean` 只作用自身存活焦点，blur 后不影响刚激活的其他 Field。Field 增上述选项、onFocus/onBlur、`onImeAction?(action):boolean` 与 autoFocusNext。动作只分发一次：先检查 client/组合输入，由用户 handler 消费或执行默认；next/previous 保留已有 onSubmit 通知后，仅在原焦点仍有效时按 scope 前进/后退一次。普通硬 Enter 复用相同决策，newline 编辑仅一次。树提供窗口级背景轻触策略；已确认单指轻触空白、当前是编辑连接才 blur，按下/抬起路径跨控件、选择手柄、捕获、长按、滚动、取消、模态之外不误判。“包含交互祖先”不能泛化成包含整个根。
- **验收** 原两参 bundle 和新三参等价；三端实体键盘、移动端软键盘、中文组合、emoji UTF-16、邮箱多行、密码及 decimal、禁用字段、最后一个字段、scope 内下一项和迟到 action；一次提交一次切焦。旧模板默认兼容，新模板点空白收起，编辑器可关。

### P0-3 图片来源与生命周期的最小闭环

- **改动面** SDK/{image,context}.rs；packages/{file-system,image-picker}/rust/src、image-picker/src/{types,index,driver}.ts；H/common/src/{images.rs,host/image_loader.rs,host/cache_cmds.rs}，E/session/mod.rs、js/player、Renderer/runtime/image.ts、src/scene.ts、crates/bundler/src/jsx.rs 及测试驱动。
- **所有权** 首选 file-system 插件注册 `sandbox:` provider 并持有 Subscription；picker 已在 plugin.toml 声明此依赖，从真实返回入口统一提供 uri。复用 scope/path 校验；SDK 仅在多个独立消费者确实共用时提取 `open_scoped_read(paths:&AppPaths,scope:ReadScope,relative:&Path)->Result<File,ScopedReadError>`。从授权根打开并约束符号链接解析，把已验证的文件句柄交给限量读取；不把校验后的 PathBuf 再次按名字打开。兼容 `file://` 时只接受本机、授权根下的普通文件，用相同读取能力；未安装文件能力时返回 unsupported。data:image 的 png/jpeg/webp 由 host 有界解码，先限制编码长度、验证 MIME/签名，再限制解码尺寸/字节；沿用 HTTPS 策略。
- **签名** `PickedMedia.uri:string`（保留原字段、正确转义路径段）；`ImageProps.onLoad?(e:{source:string,width:number,height:number}):void`、`onError?(e:{source:string,code:ImageErrorCode,message:string}):void`。宽高约定为原图定向后像素，与 target 下采样尺寸分开。Engine 仅接收 owned `ImageCompletion { generation, source, outcome }`；host 在 Raster 确认当前代次后经 UI runner 投递。JS 绑定按节点、session 与 source revision 扇出；同 URI 缓存命中也可在订阅建立后得到一次终态。外部纹理 alias 在首次有效 frame 后确认；required 模式保留现有失败语义。复用既有插件 provider 优先级和卸载取消。
- **验收** pickImage → Image 真机、scope/temp/cache 及清理、坏图/过大/data、本地文件拒绝和边界目录、两个节点共享同源、A→B→A 快速换源、卸载后迟到结果、热重载、静态模板/动态 source 和测试 stub 一致。后续缓存和展示独立排入 P1-I，不阻塞此链路。

### P0-4 默认样式与按钮

- **改动面** UI/{element,Button,Pressable,Dialog,Sheet,Menu,Tooltip,Tabs,Switch}.tsx、primitives/{overlay,tabs,split-pane,modal,tooltip}.tsx、props.ts、pressable.ts；Renderer/runtime/style.ts。Popover 随实际导出链处理。直接复用 bindBox(node,props,defaults)；布局必需的 portal 几何与用户可替换的视觉 defaults 分开绑定。
- **签名** `Pressable.style?: StyleInput | ((s:PressableState)=>StyleInput)`；`Button` 保留 label、icon、onClick，增加 children/render prop、trailingIcon、loadingIndicator、`highlight?: "default"|"opacity"|"scale"|"none"|{hover?:ViewStyle,active?:ViewStyle,selected?:ViewStyle}`。有 children 时替换 label 内容；图标按钮须有可访问名称。静态 style 走 Rust 状态；仅函数订阅 JS 状态。五个 variant × 六种 size 使用同一 token 表，移动端保留触控下限。
- **覆盖规则** 默认状态按 variant 成对设置可读的前景与背景，并采用独立 opacity 反馈覆盖自定义背景场景；避免根据 props.style 对象猜测最终颜色（classes、数组、token 都可改色）。自定义高亮与作者 style 在同一 Inline 源按明确顺序合并，作者显式状态值优先；禁用/loading 的事件拦截不依赖样式。默认 Spinner 在本 PR 提供内部实现，P1 仅公开同一实现。
- **验收** primary/danger/secondary/quiet/ghost 配浅深两套主题，class/inline 自定义色保留反馈，作者可禁用或重定义高亮；同时 hover/active/disabled、焦点环、键盘激活、loading 连点、无样式 callback 时无额外状态派发。对每个迁移组件覆盖 class、inline、清理/重挂载，标准 Button 保持 2 节点。

### P0-5 按语义角色缩树

|改动面|实施与验收|
|---|---|
|UI/field/{shell,caret}.tsx|每个选区矩形和 caret 各用一个绝对定位、无命中节点；保持文本滚动坐标、选择层次、clip、IME caret 和 blink 局部重绘。空文本无 label/error 默认形态目标 5–6 个节点、深度 ≤5；选区每矩形增 1。|
|UI/VirtualList.tsx、Renderer/runtime/{slot,list-binding}.ts、E/tree/list/driver.rs|横纵各一拇指节点承载偏移和尺寸，Rust 支持同 id 的两项更新。单根回收只在显式“稳定宿主”契约下复用，动态单根、Fragment、条件替换保留 shell；反复 detach/place/discard 检查 owner、ref(null)、焦点、行内样式和顺序。|
|Renderer/runtime/geometry.ts、UI/Toast.tsx、overlay/、primitives/overlay.tsx|Portal 保持 null 返回，mounted 时分配/挂入目标，exit 完成后再统一释放 layer、owner、订阅、timer、焦点陷阱。Toast 关闭时 0 个自有节点；简单文本面板 + Text 目标 2，公共 Portal layer 单列。旧 Toast 返回宿主节点的调用先迁往声明式 UIChildren 入口，再切换返回类型。反复开关、换 target、关中重开和两个 overlay 的 z-order 均验。|
|Router/view.tsx、UI/NavigationBar.tsx|同一 page surface 承担位移、opacity 和一次 snapshot，保留 RouteHost 的 scope、返回遮罩和独立退场确认。普通页目标额外壳 ≤2；不透明页、透明 modal 分开计。NavigationBar 移除 flex:1，minHeight 44，SafeArea 归容器；背景层合并需金图证明 blur 强度与填色 opacity 可独立变化。|
|UI/toolchain.test.tsx、Router/router.test.ts|沿用屏幕尺寸、70 行数据和两帧采样，分别记录创建节点/存活节点/深度、FFI、styleResolves、布局/记录耗时。同设备同构建比较冷挂载与稳态；不以透明层无 draw 推断 CPU 时间。上述为形态目标，未达到者附树差异，禁止通过取消语义节点达标。|

P0 并行约定：P0-1 负责 metrics 协议，P0-2 负责输入协议，P0-3 负责图片协议，分别在独立测试块增量接线。P0-4 改默认样式来源；P0-5 只改结构。如果共享 HostView 需要同时迁移，后合并者重放样式/节点双预算。P0-5 Field 在既有 props 上实现，NavigationBar 直接可用，均不等待新 hooks。共享导出仅追加；不把五条线绑定到一个未发布的 AppRoot。

## P1 · 分开交付基础能力、应用组件与工具链

表中每行是一个独立 PR，可用括号里的依赖生成 issue 关系。一个 PR 同时交付公开导出、最小用例、必要的绑定和测试。无依赖的卡可提前开始；Per-side borders 与 ThemeProvider 没有先后关系。

### 图片增强（承接 P0-3）

|PR|接口、文件与实现|验收|
|---|---|---|
|I1 HTTP 实体缓存（P0-3）|H/common/src/images/{remote.rs,disk_cache.rs〔新增〕}、host/image_loader.rs。给 fetch 补状态、响应头与条件请求；私有宿主接口 `DiskImageCache::lookup(&CacheKey) -> Result<Option<Entry>,CacheError>`、`commit(&CacheKey, CacheRecord) -> Result<(),CacheError>`。默认建议 128 MiB，可按 app 禁用，用 AppPaths.cache_dir 分区。仅持久化明确可缓存的 GET；no-store、敏感或不支持的 Vary 直接跳过；过期 ETag 再验证，处理 304、重定向各跳 HTTPS、无缓存和错误。缓存原始压缩字节，下采样桶复用同一实体。|冷启动第二次命中新鲜实体零网络；过期/304 保留实体并刷新元数据；并发同键合并、取消单个消费者、磁盘满/半写/损坏/清理同时写入均可恢复。原子提交、带容量的淘汰、后台 I/O、清理代次防旧请求回填，不持久化 data/file。|
|I2 展示、预取、缓存维护（P0-3）|Renderer/runtime/image.ts 保持 Image 叶子与生命周期；UI/Image.tsx 新增 `placeholder?,fallback?: ImageSource 或节点工厂`、`fadeDurationMs?:number`。简单 source 走原叶子。renderer 提供 `prefetchImage(source, {signal?}?):Promise<void>`；有界的宿主请求队列、低优先级、可取消，共用需求引用计数。缓存管理在宿主服务上暴露 `clearImageCache(scope):Promise<void>`，无磁盘能力返回明确定义的结果。|无需求挂载时预取也结束，随后显示命中；fallback 自身失败只终止一次；切 source 不展示旧 placeholder；解码完成与“已经呈现”区分，reduceMotion 跳过淡入，required 资源错误可诊断。|
|I3 图片 paint 合约（P0-3）|E/scene/{image,command,paint}.rs、tree/record/、style/{property,codec}.rs，R/{compiler.rs,compositor/,pipelines/ui.wgsl}，Renderer/runtime/image.ts。`tintColor?: Color` 取 tint RGB，以源 alpha×tint alpha 合成；`nineSlice?: readonly [left,top,right,bottom]` 单位源图像素，按实际解码比例换算；与普通 objectFit 二选一，新增 none/scale-down、保留旧值。使用已有 image pipeline、顶点/实例数据，运行 just gen。|测试透明彩色图、含 alpha 的 tint、尺寸变化、@2x、九宫小于边距之和、静态/动态绑定、带裁剪变换的 goldens；单图普通路径保持既有 pass 上界。|

### 样式、主题与组件库

|PR|接口、文件与实现|验收|
|---|---|---|
|1A 单边边框|E/style/{property,codec,values,taffy}.rs、style/classes/、tree/{style,node}.rs、tree/record/、scene/{paint,corners,command}.rs、R/compiler.rs 和 pipelines/ui.wgsl。新增四边 Width/Color，shorthand 展开为四边后按声明顺序和 origin 求值。布局接 Taffy 边宽；圆角内外轮廓和不同边色在同一 rect 实例路径定义分界。保留相等边宽旧结果。|just gen/style-check、旧二进制样式样本、逻辑方向、border-box/content-box、只换颜色不 relayout。四种边色、零宽边、非均匀 radius、超椭圆、半透明、分数 DPR 金图无重叠深边；普通帧一个主 pass。|
|1B hitSlop|E/tree/{hit,gesture}.rs、input/gesture.rs、style/property.rs、Renderer/src/{scene,jsx}.ts，UI/props.ts。布局外的可命中边距单位为逻辑点，`hitSlop?:number \| Partial<WindowInsets>`，只影响命中；实际 pointer 路径和 up 检测共用逆矩阵与扩展区域。更新粗筛剪枝；先真实命中，再同级扩展候选按稳定绘制顺序裁决。|相邻小按钮、旋转与圆角、父 clip、pointerEvents、禁用、滚动启动、鼠标 hover 与触摸、重叠目标回归；布局/绘制边界不扩张，辅助功能以实际语义框单独核验。|
|2A 局部主题（P0-4）|UI/{theme,use-theme,theme-bind}.ts、ThemeProvider.tsx〔新增〕。签名 `ThemeProvider({brightness?,density?,tokens?:ThemeOverrides,children})`、`useTheme():Accessor<Theme>`。按 owner/窗口共享系统订阅；嵌套从父继承再合并，保留 textScale、高对比与动态系统变化；根桥单独安装并随窗口销毁。组件 recipe 用局部 token。要让静态 class/token 与局部 brightness 同步，另加 E/style/environment.rs、tree/style.rs 的子树环境边界，继承/失效仅及后代，portal 按逻辑 owner 传递。|亮页面双局部暗区、两个窗口、portal、热重载、系统切换、无 Provider 和原 installThemePort 调用方；局部改色不改兄弟。验证生成的静态模板 class 与 JS recipe 同色，gallery-solid 与 workflow-studio 去掉强转桥。子树环境通过前只发布局部 recipe 范围。|
|2B Recipe/Slot（2A）|UI/recipe.ts〔新增〕，`defineRecipe({base,variants,defaultVariants,compoundVariants})(theme,selection):ViewStyle`，`defineSlotRecipe({slots,base,variants,defaultVariants})(theme,selection):Record<Slot,ViewStyle>`。slots、variant 键从配置推断；合并伪类对象，数组类值按属性约定替换；按主题和有限选择复用，禁止为动态颜色建无界缓存。|类型负例覆盖错 slot/variant，组合顺序固定；slotProps 默认源、class、inline 和显式状态排序与 P0-4 相同。|
|3A 行为原语及表单皮肤（2B）|UI/primitives/{forms,overlay}.tsx、field/、index.tsx 及 Checkbox/RadioGroup/Slider/Select/Combobox.tsx〔新增〕。抽出 Field.Root/Input/Label/Error、Pressable 与各控件的状态动作；styled 复用同一交互。新增 `Checkbox({checked?,defaultChecked?,indeterminate?,onChange?,boxProps?,labelProps?})`；RadioGroup 保留 Root/Item；Slider 增 track/fill/thumbProps、onChangeEnd；Select/Combobox 沿用 Choice[]、option/trigger/menu slots，Combobox 暴露输入、过滤、选择；Switch 无标签可用显式 aria 名称。|受控不私自提交状态、非受控回显；pointer/键盘/禁用/屏读/焦点回返，mixed、min=max、step、禁选项和空列表。旧 compound 与自定义 children 示例编译并行为等价。更改默认视觉先以 styled 子入口发布，主入口迁移附示例。|
|3B 视觉基础件（2B）|UI/{Divider,Card,Badge,Avatar,Spinner,ProgressBar}.tsx〔新增或公开 P0 内部件〕。核心参数分别为 orientation/thickness/inset、variant/pressable、count/dot/max/tone、source/name/size、size/color、value/indeterminate；全部支持作者样式与语义。Spinner 绑定现有 animated shader 到宿主，进度动画复用其时钟。|Divider/Card 各 1 自有节点，Badge/Avatar ≤2，Spinner 目标 1，普通 ProgressBar ≤2；头像加载失败回首字母、0/max 边界、减少动态效果、不可见停止更新；仅可交互卡片进入 Tab 顺序。|
|3C Pager/Tabs（不依赖新竞技场）|UI/{ViewPager,ScrollArea,ScrollController,Tabs}.ts(x)、primitives/tabs.tsx。新增 `createViewPagerController(initial?):{scroll,page:Accessor<number>,setPage(i,opts?):void}`，`ViewPager({count,page?,defaultPage?,orientation?,offscreenLimit?,keepMounted?,scrollEnabled?,controller?,renderPage,onPageScroll?,onPageSelected?})`。以 viewport 主轴尺寸设置 snap 和页偏移；挂载窗外保留空间，默认有界卸载，显式 keepMounted 才保留访问过的页。位置进度只在订阅时送 JS；indicator 直接用 setBoundsLink。Tabs.Content.keepAlive 默认 false。|初始宽 0 后测量、旋转/折叠保持页、RTL、count=0/删当前页、受控拒绝切页、程序跳页与手势中断；settle 仅通知一次，未订阅时每帧 JS 回调为 0。隐藏页暂停 frame/input/focus/a11y；可见页状态按策略保留。|
|3D 应用布局与消息（P0-1/5、2B）|UI/{BottomTabBar,Scaffold,Toast}.tsx、overlay/。签名 `BottomTabBar({items,active,onSelect,safeArea?,translucent?})`、`Scaffold({header?,bottomBar?,floatingAction?,safeAreaEdges?,avoidKeyboard?,children})`、`createToastManager({maxVisible?,position?})→{show(spec):ToastId,dismiss(id):void}`、useToast()。路由返回按钮由 app 适配，UI 仅接收 action。|全屏/滚动/表单布局共用消费边距；toast 排队、超限、动作、销毁后无 timer，多窗口队列互不串扰；tab 独立栈恢复与屏读选中态。|
|3E 泛型表单（P0-2）|packages/form/src/index.ts。`createForm<T extends object>`；field(key) 返回 typed value/error/touched/dirty/setValue/setTouched；文本绑定限定 string，其他类型提供 parse/format 或 bindChecked；另增 `submit(onValid,focusTargets?):Promise<boolean>`、reset、isSubmitting，保留 setField 与 handleSubmit(fields):boolean。嵌套字段用不可变 tuple 路径，路径段限制为实际键与数组索引；只克隆路径，定义 reset 基线。|字符串/boolean/数字/嵌套列表，异步校验与同步错误合并、仅最新快照提交、重复点击合并、抛错恢复 submitting、重置/销毁使旧结果失效；既有 debounce 和 focus first error 继续工作。|

### 动画、手势与路由

|PR|接口、文件与实现|验收|
|---|---|---|
|4A Timing 与完成协议|E/motion/{curve,mod}.rs、tree/compositor_motion.rs、scene/compositor_track.rs、H/common/src/host/compositor_animation.rs、R/compositor_tracks.rs、Renderer/runtime/motion.ts 及 scene bindings。`animateTiming(id,prop,from,to,durationMs,easing?,delayMs?):MotionId`、`cancelAnimation(id:MotionId):void`、`finished:Promise<"finished"\|"cancelled">`。原 spring API 保留。Bezier 控制点 x∈[0,1]、有界求逆；原生轨道携带曲线；公开 opacity 0..1，桥接既有内部量纲。|首样本、延迟、结束、retarget、取消/旧 completion、卸载、减少动态、0ms；UI 与 compositor 对同时间采样一致，后台/回前台没有悬空 promise。sequence/parallel/stagger 在完成事件编排，取消连带未启动步骤。|
|4B 属性与声明过渡（4A）|E/style/{property,values,codec}.rs、tree/{style,hit,record/}、R/compositor/ 与 renderer style 类型生成。`scaleX/Y` 与统一 scale 规定组合顺序；颜色用有类型的颜色轨道，避免塞进 f32；radius 与色彩按能力在 UI paint 或 compositor 上采样。声明 `transition:{properties,durationMs,easing?}` 只比较作者 resolve 前后目标；采样写 Animation origin，不回触发自己。|旋转+非均匀缩放命中、透明色端点/中间色、圆角 clip、取消后暴露最新作者值；区分要重录的属性与可卸载属性。JS 无逐帧写样式；不宣称布局宽高可免费合成。|
|4C 手势数据和组合|E/input/{gesture,pointer}.rs、tree/{gesture,hit}.rs、js/player、Renderer/src/{jsx,scene}.ts、UI/element.tsx。`dragClaim?: "none"\|"horizontal"\|"free"` 与现有码一致；保留 dx,dy/vx,vy 参数，末尾追加 event 含 pointerId、localX/Y、sceneX/Y、pointer type，局部位置相对接收节点。组合 API 采用有 scope 的 recognizer id，声明 simultaneous(a,b)、exclusive(a,b)、requireFailure(a,b)，配置时查环与失效引用。swipe 用位移/速度阈值，native scroll 对同一 delta 只有一个写者。|轻扫、单双击等待、父 scroll/子 drag 同时观察、捕获外移、失焦/卸载 cancel、旋转坐标和旧回调；补充双指 rotate/触点快照需要按 pointerId 跟踪并测试中途抬指。跨原生视图协商单列入 P2-B。|
|5A URL 与上下文|Router/{path,stack,view,index}.ts(x)。`parseRouteUrl(input):ParsedUrl\|null` 保留 pathname/search/hash，以有序键值对及 getAll 表示重复 query；只用 pathname 匹配。规范化相对地址与 scheme/host 映射由 linking 配置，错误转义安全失败。`useRouter/useRoute/useParams/useSearchParams` 从当前 RouteHost 读取；Link(to,replace?) 使用可访问的 press 行为。|绝对/相对、重复/空参数、hash、编码斜杠、畸形编码、自定义 scheme、未知域；一次冷启动链接、一处订阅，嵌套页面取得自己的参数。|
|5B 导航事务与持久化（5A）|Router/stack.ts、router.test.ts。新 `router.navigate(intent):Promise<"committed"\|"blocked"\|"superseded">`，beforeLeave/Enter 可取消、重定向、报错；guard 完成后原子更新栈，防环、有上限、后请求取代旧请求。旧同步 API 仅能同步提交，有异步守卫时返回 false，引导改用 navigate。系统 back 同步声明可处理并接管请求，异步期间取消 preview，获准后对同一 entry 再提交，避免宿主同步误退。保存 `{v:2,activeTab,stacks}`，stack 存带 search/hash 的规范 URL；保留各分支逻辑历史独立于挂载 LRU。|离开/进入顺序、二次点击、guard 中发起导航、系统返回取消/提交、Modal > Selection > Router 优先级；v1 数组迁移、损坏/失效 route 恢复到合法分支，trim 后历史可恢复；每次事务只持久化一次。|
|5C 嵌套与 modal（5A/B、P0-5）|Router/{stack,view,index}.ts(x)。`RouteDef.children?,presentation?,transition?,meta?`，Outlet 解析匹配链下一个 entry。公共祖先只挂载一次，leave 从叶到根、enter 从根到叶；transparentModal 保留底页绘制但隔离输入与可访问树；transition 收到完成/取消回调。|tabs 内 modal、两级 outlet、lazy 报错与重试、透明底页呈现、返回手势取消恢复焦点、自定义转场中再次 pop，一次销毁。|

### CLI、构建输入与 AppRoot

|PR|接口、文件与实现|验收|
|---|---|---|
|6A 统一构建输入与检查范围|CLI/{app,build,run,sync,watch,analyze}.rs、crates/bundler/src/bundle.rs。BundleOptions 接显式 assets_dir；pack/run/build/watch 使用同一解析结果；测试 declarations 进入 tests include。显式依赖约束同时应用于 bundler、analyze、generated tsconfig、插件闭包。先对旧工程诊断缺失声明，给出迁移，再开启严格模板模式。|自定义 assets 路径、增量资源修改/删除、测试文件单独类型错误、非法隐式 import 在编译与分析一致报错；插件测试和旧 App 可迁移。|
|6B Flavor 与可编辑原生壳（6A）|CLI/{main,app,build,run,sync,create}.rs、templates/{android,darwin}/。增加 `--flavor NAME --define KEY=JS_EXPR`，`[flavors.<name>]` 的 application_id/bundle_id/display_name/defines 与 `[branding]` 明确 schema。顺序为基础配置→flavor→CLI，同层重复报错；如支持 .env，仅显式 allowlist 的键按字符串注入，构建产物中均可见。缓存键/输出目录、安装目标、签名、manifest/placeholders/entitlements、OTA 兼容检查使用同一 resolved 配置。|dev/prod 并行构建不串、run/build/pack 常量一致、错误 flavor 失败；Android merged manifest 和 Apple 最终 Info.plist 读取实际值。权限/deep-link/隐私只写工具拥有的声明区或生成片段；冲突指明键，幂等跑两次无差异，保留用户键与原生文件。|
|6C Branding（6B）|CLI/sync.rs、create.rs、templates/；共用原始 PNG 生成三端 app icon/尺寸与平台 launch 资源，Android 处理 adaptive icon 与系统启动主题，iOS asset catalog/launch screen，macOS app icon 与启动窗口按平台能力实现。|明暗底色、透明边距、缺源/错尺寸、换图/移除、两种 flavor；检查 APK 和 app bundle 实际资源名与引用，模拟器冷启动截图，避免只检验文件存在。|
|6D 标准应用包与模板（2A、3D、5A、6A）|新增 packages/app、CLI/create.rs、templates/、sync.rs。`AppRoot({viewport?,dismissKeyboardOnBackgroundTap?,theme?,router?,services?,errorFallback?,children})`；一个窗口每项适配器只注册一次，按 owner 释放。Router 独立持有返回事务；AppRoot 注入或转交 linking、restoration、生命周期，避免双订阅。blank 仅最小依赖，tabs 自带 routes、theme、tests/app.test.tsx；品牌、语言、持久化服务按声明选装。|从空目录 `create --template blank\|tabs` → sync → analyze → test → run/build；tab 独立历史、打开链接、错误边界重试、切换主题、键盘、弹层、系统返回；卸载重建与多窗口不残留 listener。生成工程可删除 router 或替换整个 UI 皮肤。|

## P2 · 有条件交付的高级能力

### A1 高级滚动协调（依赖 3C）

E/tree/scroll.rs、scene/scroll.rs、tree/compositor_motion.rs，UI/{ScrollArea,ScrollController,ScrollGroup}.ts(x)、NestedScrollView.tsx〔新增〕。引擎提供有界消费 `set_scroll_chain_mode(node, mode) -> Result<(),Error>`，其中 PreScroll 包含可消费范围和方向。每次手势将输入 delta 分为 parent + child + remainder，同一轴上的总和等于输入；上推先折叠头部，再滚列表，下拉先将内层回到起点，再展开。只在最后的接受者启动 overscroll；fling 所有权交接记录剩余速度。wheel、触摸和程序滚动定义各自参与条件。

上层 `NestedScrollView({headerHeight,collapsedHeight?,header:(scroll,progress)=>UIChildren,pinned?,children})`，header 只需原生滚动曲线，靠已激活页选择内层 scroll。验收覆盖部分折叠换 tab、不同列表偏移、横向 pager 与纵向拖动、内层刷新、header 改高、低速反向和惯性跨边界。无 JS 进度订阅时滚动不新增逐帧 JS 唤醒。

### A2 轴无关 ListDriver 与网格（依赖 P0-5）

E/tree/list/{driver,prefix,window,controller}.rs、Renderer/runtime/{driver,list-binding,slot}.ts、UI/VirtualList.tsx、VirtualGrid.tsx〔新增〕。继续使用 PrefixHeights 的前缀索引，把主轴尺寸、视口和对齐参数化。规则网格按每行最大主轴尺寸聚合，行索引映射到稳定 item key。接口建议如下。

```rust
enum ListAxis { Vertical, Horizontal }
enum ListAlign { Start, Center, End }
struct ListLayout { axis: ListAxis, columns: std::num::NonZeroU16, main_gap: f32, cross_gap: f32 }
impl ListDriver {
    fn configure_layout(&mut self, layout: ListLayout) -> Result<(), ListConfigError>;
    fn offset_for_index(&self, index: usize, align: ListAlign, viewport: f32) -> Option<f32>;
}
```

`VirtualList<T>({axis?,estimatedItemSize?,listController?,header?,footer?,...existing})`，沿用 estimatedHeight 和 controller；`listController.scrollToIndex(index,{align?,animated?}?):boolean` 表示是否接受定位，有估值时首次按估值跳、测量后按 key 有界纠正。VirtualGrid(columns,rowGap?,columnGap?) 复用相同池。验收含可变行高/行宽、横屏 RTL、最后一行不满、数据变更/换列/异步重测保持 key、滚到末端、过期 handle、header/footer 与恢复偏移、纵向老用例及大量数据窗口上界。瀑布流需要不同的列分配，作为独立布局扩展消费。

### B1 Android PlatformView 可行性 PR → B2 有依据的生产合成

- **B1 输出** 以 examples/media-webview-acceptance 建最小真实 WebView 案例，记录 minSdk 24、一个中间 API、API 33+ 硬件导入/导入不可用的结果，分别记录设备、GPU 后端、屏幕分辨率。对照当前矩形 overlay，在透明 Dialog、圆角、旋转、键盘输入、网页滚动、TalkBack、焦点恢复、生命周期、截图和内嵌独立 Surface 的场景记录像素、事件归属与失败模式。不能把“能拿到一张纹理”当作输入和无障碍通过。
- **B2 入口** E/tree/platform_view.rs 提供几何、clip、paint order 及独立 input occlusion；alpha/背景色只决定视觉，不可直接推导 pointer 拦截。SDK/宿主工厂声明 `compositionCapabilities(kind):{rectOverlay,sceneComposited,accessible,interactive}`，公开能力可供 UI 提供等价交互。H/android 的 PlatformViewLayer.kt、ExternalTexture.kt、src/app/、拟新增 PlatformViewSurfaceBridge.kt，H/common/src/platform_views.rs、SDK/texture.rs 跟踪 owner/generation、尺寸、帧释放。优先直接把稳定 producer surface 交给可用的原生承载，消费沿已有 ExternalTexture 合成；生命周期仅挑选一种模式，禁止遮挡时临时重建 WebView。
- **触摸与退出** `dispatchMappedTouch(event,inverse,clip):Boolean` 保留 pointerId、多指历史、downTime、坐标和 cancel。首触确定 owner；模态插入、视图拆卸、从 Android 转交 Impasto 时只发一次 cancel；所有 View 操作在平台队列，GPU 租约随 fence/消费者释放。支持能力不足时旧矩形覆盖保留明确限制；App 可在 modal 期间显式隐藏并恢复原生面板，或用原生导航页，不能静默丢弃。
- **发布条件** 同一 WebView 在不同遮挡下保持同一实例/输入连接；可合成设备上的 Dialog 像素与命中一致，API 24 基本功能正常；旋转、后台/恢复、快速销毁无 buffer 泄漏。受保护 surface、硬件视频和设备失败逐项报告；若不能同时满足延迟预算、IME、可访问性，交付能力查询和已验证矩阵，保留 B2 未通过项。ImageReader 的并发持有受 maxImages 约束，因此桥接需显式归还每个取得的图像。[Android ImageReader](https://developer.android.com/reference/android/media/ImageReader)

### C1 动图（依赖 P0-3）

H/common/src/{images.rs,images/,host/image_loader.rs} 管理每个源的解码实例和播放时钟；iOS/Android 使用 src/decode.rs，Android 同时更新 src/app.rs 的 AssetDecoder；macOS 从 src/app.rs 的 PngDecoder 接入，src/assets.rs 只负责路径查找。接口采用 `AnimatedDecoder::open(bytes,target) -> Result<Box<dyn AnimatedStream + Send>,ImageError>`，实例持有自己的输入，`AnimatedStream::next_frame(&mut self)->Result<Option<DecodedFrame>,ImageError>` 提供展示时长、合成后的像素和循环信息。对 disposal/blend 和循环次数做格式映射，短帧设置最小周期；后台串行解码，同源共享，按展示时间推进，只保留当前/下一帧及格式需要的恢复画布。沿同一 Image 图元更新纹理，避免每帧构造 JS 节点或另建 raster 通路。

验收覆盖 GIF 和 Animated WebP 透明叠加、部分更新、有限/无限循环、坏中间帧及降采样；可见订阅归零、后台、内存压力、取消后释放；有多个订阅者时只暂停不可见的实例或无人消费的源。与静态图共用像素/内存预算，低性能设备迟到时丢展示帧并保持正确合成状态。

### C2 零包装 Slot 与可验证的自定义布局

- **C2a** UI/primitives/slot.tsx〔新增〕、Pressable.tsx、primitives/{tabs,overlay,tooltip,modal}.tsx。`asChild?: (props:SlotHostProps)=>NodeHandle` 限制为一个拥有绑定生命周期的宿主；合成 ref 的 mount/null、键盘/鼠标 handler、语义、disabled、style origins。先调用作者可取消事件，再决定是否执行业务默认动作；禁用仍阻止激活。验收以自定义 Tab/弹窗触发器为例，节点净增 0、两个 ref 都清理、Enter 只激活一次、深度换肤不丢默认语义。自定义行为层可独立导入。
- **C2b** E/tree/{layout,layout_store,constraints}.rs、Renderer/src/scene.ts。先提供可序列化的 `scene.setLayoutSpec(node,spec:LayoutSpec|null):void`，用一个常规 Flex/Grid 无法满足的真实需求（如稳定 key 的瀑布流）验证。UI queue 消费纯数据，测量缓存键包括约束、内容/子树版本、可用宽和字体环境；有界次数测量每个子项，产出 owned placements 并用于绘制、命中与语义。具备两个独立消费者后，再评估 SDK 的纯数据 layout provider；复杂图形保留 Canvas/GpuView 出口。
- **任意回调的准入** 若必须支持原提案中的 JS layout，另立实验 PR 定义阶段不可变快照、禁止读写真实树与重入、有限约束/无限约束的显式表示、测量/时间预算、异常回滚、确定性和缓存失效。先在测试驱动验证同输入同输出、子项随字体改变重测、无无限 layout 循环和 UI 阻塞。未达标前不公开 setCustomLayout，避免让用户依赖无法稳定支持的 ABI。

### C3 外部包的 add 工作流

CLI/{main,packages,dependencies,local_registry,sync}.rs 与 plugins/resolution.rs。第一 PR 将 `impasto add NAME --path DIR` 和 `--git URL --tag TAG` 接到现成 resolver。后续如需 branch/rev，扩展 source 选择器为互斥枚举，仍把解析后完整 revision 固定，只有 update 主动移动引用；能读旧 lock v2 和 legacy。区分第三方 Git/路径与公开 registry 目录，公开索引、签名和发布另行设计。路径依赖按 manifest 所在目录解析。

验收从干净克隆运行 get/sync，验证传递图、名称冲突、同一包多源、不可达 tag、缓存可用的离线构建；解析失败保留原 app.toml/Cargo.toml/lock 一致，成功后幂等生成。第三方示例通过 SDK 注册图片或系统服务，cargo graph 内无 engine/raster/QuickJS 私有依赖。

## 跨 PR 的绑定协议与未决范围

以下签名固定跨层交接点，细部类型以落地 PR 对现有 ABI 的兼容测试为准。Engine 不导入插件或图片缓存实现，Raster 不运行 JS。host 把完成消息投递回拥有订阅的窗口，不从栅格或 I/O 回调直接执行用户函数。

```rust
// E/session，宿主可传值的窗口状态。保留旧 Session implementor 的默认实现。
enum ViewportInsetPolicy { AutoInset, EdgeToEdge }
enum KeyboardCurve { Linear, EaseIn, EaseOut, EaseInOut, PlatformKeyboard, Unknown }
struct KeyboardAnimation { duration_ms: u32, curve: KeyboardCurve }
enum ImageOutcome {
    Loaded { oriented_width_px: u32, oriented_height_px: u32 },
    Failed { code: ImageErrorCode, message: String },
}
struct ImageCompletion { source: std::sync::Arc<str>, generation: u64, outcome: ImageOutcome }
// fn image_completion(&mut self, event: ImageCompletion) { /* 默认忽略 */ }

// SDK/image 保留 ImageProvider::load(ImageRequest) 与 ImageRegistry::register_scheme。
// R 与 E 共享绘制数据，只在 scene 的现有 Image/Rect 记录上追加字段。
struct EdgeBorders { widths: [f32; 4], colors: [[u8; 4]; 4] }
// Command::Image 增 tint: Option<[u8; 4]>；顺序、预乘及色域在记录边界约定。
```

```ts
// Renderer/src/scene.ts 与 runtime 绑定。公开层用名字，桥内固定映射。
type ViewportPolicy = "auto" | "edge-to-edge";
type ImeOptions = {
  multiline?: boolean; secure?: boolean; autocorrect?: boolean; spellcheck?: boolean;
  autocapitalize?: "none" | "words" | "sentences" | "characters";
};
interface SceneAdditions {
  setViewportInsetPolicy(policy: ViewportPolicy): void;
  setImeConfig(keyboard: number, action: number, options?: ImeOptions): void;
  setBlurOnOutsideTap(enabled: boolean): void;
  onImeAction(node: NodeHandle, handler?: (action: ActionName) => boolean): void;
  onImageLoad(node: NodeHandle, handler?: (event: ImageLoadEvent) => void): void;
  onImageError(node: NodeHandle, handler?: (event: ImageErrorEvent) => void): void;
  setImageNineSlice(node: NodeHandle, insets: readonly [number, number, number, number] | null): void;
  animateTiming(node: NodeHandle, prop: ScalarAnimProp, from: number, to: number,
                durationMs: number, easing?: EasingName, delayMs?: number): MotionId;
  animateColor(node: NodeHandle, prop: "backgroundColor" | "borderColor" | "color",
               from: string, to: string, durationMs: number, easing?: EasingName): MotionId;
  cancelAnimation(motion: MotionId): void;
}
```

绑定 PR 同时修改 Rust 入口、场景导出、TS 类型、runtime owner cleanup、编译器静态模板判定及 crates/testing 的测试端。新增复杂 props 在编译器尚不能正确降级时，整节点走现有普通创建路径；通过静态/动态对照用例再启用模板优化。平台 C/JNI 接口保留旧符号，例如 P0-1 新增 `impasto_ios_keyboard_inset_animated(host,surface,bottom,duration_ms,curve)`；Android P0-2 新增 `nativeImeAction(handle,client,action)` 同步更新生成壳入口。每个新增字段检查所有 Rust struct literal、外部 Session 实现、序列化与宿主协议版本。

对原审计其余诉求作如下处置，以防“完整规划”被理解为一期全上：

|能力|落点与升级条件|
|---|---|
|Carousel、Swipeable、Sheet 跟手拖动|3C + 4C 后在 UI/primitives 组合 Pager 和单轴拖动。循环以稳定业务 key 区别镜像页；侧滑操作和整面拖拽须支持键盘替代操作，内滚到边界后才转交 Sheet。以相册、消息列表、弹层三个示例验收。|
|Stepper、SegmentedControl、ListItem、ActionSheet、DatePicker、AppBar|在 3A/3B/3D 后分别以表单、选择、行、Sheet、日期选择、NavigationBar 的组合先做参考实现。日期选择如需系统原生面板，用插件提供值/取消合约，覆盖 locale/时区。两种独立应用复用后冻结公共 slots。|
|ListBox/Tree/VirtualTable 皮肤、大标题、流式标签|集合控件复用 2B/3A 的交互和 slot 规则；大标题由 A1 的 header progress 驱动。标签流先验证已有 wrap/gap，小范围排列先用现有布局，瀑布流交 C2b。|
|Keyframes、手势驱动值、布局动画、Hero|4A/4B 之后先提供有界 keyframe 序列及按 gesture progress 绑定单个受支持属性的声明式数据。属性只有一个活动 writer。布局宽高先测 UI relayout 成本；共享元素须定义跨 route 匹配、焦点、取消与快照寿命，通过预测性返回测试后再发布。|
|SVG、独立 scale、复杂跨端原生能力|scaleX/Y 属 4B；构建期 SVG text/clipPath/mask 的语义、字体来源和兼容样本另开 bundler/矢量工具链卡；运行时 SVG 解析、第三方注册中心、任意 RenderObject 不是常规 App 首发条件。|

### 标准应用包的可替换接口

AppRoot 只在挂载时连接传入的服务，卸载时按相反顺序释放；没有 router 的窗口仍可使用 safe area、输入、图片和 toast。原生返回的同步归属由现有 renderer/runtime/back.ts 仲裁。标准模板显式组装如下接口，以便业务替换品牌、路由、持久化或整个输入策略。

```ts
type Dispose = () => void;
type AppServices = {
  subscribeUrl?: (receive: (url: string) => void) => Dispose;
  subscribeActive?: (receive: (active: boolean) => void) => Dispose;
  restoration?: { get(key: string): string | null; set(key: string, value: string | null): void };
};
type AppRootProps = {
  viewport?: "auto" | "edge-to-edge";
  dismissKeyboardOnBackgroundTap?: boolean;
  theme?: ThemeOverrides;
  router?: Router;
  services?: AppServices;
  errorFallback?: (error: unknown, reset: () => void) => UIChildren;
  children: UIChildren;
};
```

恢复适配器必须在创建 Router 时可用。模板由同一个 app 工厂先读 restoration、构造 Router，再把其传给 AppRoot；接受外部 Router 时，由创建方配置恢复，不能在挂载后再恢复并覆盖当前导航。对 autolinking 已开启的外部 Router，不再安装 subscribeUrl。业务传入的服务和异步请求由各自 owner 取消；应用包不创建无使用者的网络、数据库或平台插件。

### 三个易遗漏的集成测试

1. **可回收的局部主题行。** Renderer/runtime/slot.ts 通过 runWithOwner(null) 延长行的生命周期。局部主题与 i18n 不能假定 slot 总能取得调用方 Context。创建池时显式传递所需的环境 accessor，并保持回收所有权独立；同一数据在两种主题的列表之间移动时核对颜色、事件、ref 和释放次数。
2. **清理缓存时继续显示。** 磁盘缓存清除只影响后续命中；内存清除应先保留仍在用的 GPU 资源到已提交帧结束，再让活跃节点按需重新请求。prefetch 与同源可见需求共享任务，预取取消不得使正在显示的图片失败。SDK/ImageProvider 现有错误是 String；需要标准化 provider 错误时增加适配层，将旧实现映射为 provider 错误，保留旧 trait 签名。
3. **主包与模板升级。** 给旧样例直接导入的 Checkbox(children)、RadioGroup.Root/Item、Toast 返回类型、Router.pop 布尔值、Field password、createForm.handleSubmit 各留编译样本；新样例覆盖 styled 入口、AppRoot 与自定义设计系统。若需要更改公开返回类型，保留旧入口至下一不兼容发布并提供逐项替换说明。

## 合入顺序与发布门禁

1. **第一批** P0-1/2/3/4/5 并行，各自附失败用例、修复、兼容数据和回归。先让旧示例通过，再让新模板启用策略。P0-3 优先以 picker 直显验通组件、SDK、宿主、绘制、回调一整条链；I1/I2/I3 各自可回滚。
2. **第二批** 1A、1B、2A、3C、4A、5A、6A 独立推进；2B→3A/3B，3D→6D，5A→5B→5C，6A→6B→6C。3E 不依赖皮肤。标准模板发布等其实际 import 的能力通过；动画/Android 合成专项不会阻塞普通表单 App。
3. **第三批** A1/A2、B1、C1/C2a/C3 分线验证。B2 受 B1 设备证据门控，C2b 的动态扩展受缓存与重入证明门控。每条线保留可交付的前一阶段。
4. **建议的最小发布演练** native-order 走表单→键盘 next→选图片→回显→提交；gallery-solid 走局部换肤→Pager→切 tab 恢复；workflow-studio 走自建皮肤和手势；media-webview-acceptance 验证透明弹层在原生视图上的交互。另以脚手架从空目录生成一份相同的标准 App，防止示例借用工作区隐式包或测试宿主专用能力。

|门禁|触发范围|可核验产物|
|---|---|---|
|Rust 边界与安全|所有跨 crate/绑定 PR；生产禁 unwrap/expect，遵守 unsafe_code=deny；已有平台 FFI 的局部许可须限域、有 reason 与 SAFETY 不变量，不通过新增全局 allow 放行。Owned 消息过队列，UI/JS 后台启动和迁主线程仍通过 TaskRunner，Raster 使用专用 runner。|just boundaries；cargo fmt --all -- --check；RUSTFLAGS="-D warnings" 的适用 clippy/test，集成阶段 just check。检查 javascript 无默认特性纯 std、runtime 独立、engine 默认无渲染/JS 依赖、raster 无 QuickJS、插件仅走 SDK。|
|样式和二进制协议|改 style key、value、class、motion property、模板格式的 PR|just gen 后 just style-check；提交生成 TS 与文档，检查旧编号、旧 bundle/旧 host 兼容样本，协议不兼容时显式升级并拒绝错误配对。|
|应用 API 与 CLI|JS 组件、路由、类型、脚手架|just solid、just solid-app、cargo test --locked -p cli；表单/路由同步 API 编译用例、静态/动态模板等价、tests 类型检查、生成目录 diff 与最终 bundle 检查。|
|绘制和调度|图片、边框、转场、动图、PlatformView|支持 Metal/Vulkan/GLES 的机器跑 cargo test --locked -p raster 或 just raster-golden。固定设备、刷新率、场景、构建模式，对照基线记录 p50/p95 输入到呈现、UI/layout/encode、掉帧、内存、pass/draw、逐帧 JS 次数。普通帧单主通路；透明布局不强加 layer；仅有特效按需离屏。合入前锁定同机噪声区间，超区间须解释或修复。|
|三端宿主|输入法、safe area、系统返回、文件、原生视图、壳配置|macOS clippy/test embedder-macos、just host、just devtools-desktop；just ios-build-check 与 just ios-sim-test --debug --udid <UDID>；just android-build-check 与 just android-device-test。真实 IME、选图、TalkBack/VoiceOver 和高刷交互附设备记录。只构建 APK 或模拟器启动不能签收实机能力。|

## 文件归属与回退

- **crates/bundler、crates/cli** 拥有 JSX 降级、资源根、依赖解析、模板和原生生成物；回退模板不修改已创建的业务源码。
- **crates/engine** 拥有 session、input、tree、scene、motion、style 与 JS 绑定；每项策略或 wire 增量由对应 PR 同步测试，跨线程只传所有权明确的数据。
- **crates/embedder、crates/impasto** 分别拥有平台事件投递/缓存/资源释放和插件合约；文件能力按应用授权，缓存失败仍可走既有解码。Android 未通过能力验证的视图维持公开限制。
- **crates/raster、crates/testing** 分别负责单绘制路径及像素金图、无头交互/预算观察；不为性能对比留下可切换的双实现。
- **packages/{solid-renderer,solid-ui,solid-router,form,app,image-picker,file-system}** 分别按各卡承担桥接、组件、导航、业务组合和能力适配。示例覆盖标准包与自建 UI 两条使用路径；每个新增导出附迁移或最小使用示例。
- **docs/guides、docs/style-utilities.gen.md** 随相应实现 PR 更新正式使用指南；生成文件仅由 just gen 写入。本文是拆单与验收基线，未通过的设备结论不得写成用户文档里的支持承诺。
