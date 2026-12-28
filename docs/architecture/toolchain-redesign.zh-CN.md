# Impasto 工具链重构提案

**状态为设计评审。** 基线为 Impasto `26ab75df` 和同级目录 `../flutter` 的 [Flutter `e9c4dc6f`](https://github.com/flutter/flutter/tree/e9c4dc6f4e429488a2d30f98dc2cb3b596356812/packages/flutter_tools)。下文的接口名、插件 ID、文件布局和迁移命令均为建议，现有用法见[入门指南](../guides/getting-started.md)。

**建议保留可编辑的原生工程，把应用里复制的框架构建逻辑收回 SDK。** CLI 负责解析、准备工程、选择目标、调用平台工具和部署。Gradle / Xcode 负责构建应用，在自己的任务图内请求 Impasto 生成应用代码、原生库及资源。Cargo、SwiftPM、AGP 继续管理各自的依赖与增量编译。

验收场景是一个添加了相机插件的应用。应用作者声明依赖、按需选择权限功能、填写隐私用途和签名配置。首次拉取后运行一次 `impasto sync`，随后改 TSX、图片或 Rust 实现，直接在 Android Studio 或 Xcode 点 Run 就能得到新内容。移除插件后，最终安装包、注册表和权限一起更新。升级框架构建逻辑时，普通应用无需合并一份新的几百行脚本。

**优先修复原生入口的首次构建与增量构建。** 实测在干净工程里，Gradle 可以成功产出没有应用脚本的 APK。先用 CLI 构建一次再改 TSX，Gradle 还能成功产出包含旧脚本的 APK。iOS 首次直接构建则在链接阶段失败。仅将依赖列表移出应用脚本无法解决这些问题。

## 1. 先看一条真实的应用链路

以 [native-camera](../../examples/native-camera/app.toml) 为例，`@impasto/camera` 的 [plugin.toml](../../packages/camera/plugin.toml) 同时声明 Rust crate、Android 库和注册类、两个 Apple 平台的 Swift 产品、相机用途说明键，以及和 `openCamera` 关联的 Android 权限。应用还单独选择了 `@impasto/permissions` 的 camera 功能。两个插件可能同时贡献权限，不能只看一次 import 就推断最终权限。

| 环节 | 当前实现 | 影响 |
|---|---|---|
| 依赖解析 | [App::load_flavor](../../crates/cli/src/project/app.rs#L354) 调用 [discover](../../crates/cli/src/plugins/resolution.rs#L14)，结合 app.toml、package.json、锁文件与本地包查找插件，检查重名、依赖顺序、平台及功能 | 已有跨平台解析器，适合继续作为唯一决策点 |
| 准备工程 | [prepare](../../crates/cli/src/plugins/generated.rs#L17) 写平台文件、生成 Cargo workspace、本机运行描述符导出程序、验证导出并写类型和清单 | 工程同步、类型生成和构建共享可变文件，IDE 同步也可能触发 Cargo |
| Android | [sync::android](../../crates/cli/src/project/sync.rs#L270) 生成 settings 脚本、properties、Kotlin 注册器，按需生成权限及品牌资源库。[settings 模板](../../crates/cli/templates/app/android/settings.gradle.kts) 加载这些文件 | 正常应用已经自动发现模块。settings 的 include、应用的 implementation、运行时 register 是三件事 |
| 应用模板 | [create::android](../../crates/cli/src/project/create.rs#L104) 复制 [embedder 测试 APK 的脚本](../../crates/embedder/android/apk/app/build.gradle.kts#L35)。缺少 framework 配置才走硬编码列表，正常应用循环读取 plugin.modules | 新建应用继承测试分支、NDK 查找、Cargo、签名、打包等 424 行实现。四个已提交示例的 app 脚本共 1,661 行、三份不同内容。已有 android/ 会直接跳过 |
| Android 构建 | [workflow::build::android](../../crates/cli/src/workflow/build.rs#L433) 先链接、放置资源、设置导出环境，再启动 Gradle。脚本通过 onVariants 接入 JNI，应用资源只作为静态目录读取 | Gradle 知道如何构建 Rust 库，看不到生成 app.js 或 app.bin 的生产任务 |
| Apple | [sync::darwin](../../crates/cli/src/project/sync.rs#L505) 生成 SwiftPM 聚合包、注册器和基本 xcconfig。[iOS](../../crates/cli/src/platforms/ios/mod.rs#L129) 和 [macOS](../../crates/cli/src/workflow/build.rs#L672) 在调用 Xcode 前分别编译静态库、填链接参数和资源。[Runner](../../crates/cli/templates/app/ios/Runner.xcodeproj/project.pbxproj) 的脚本只复制资源 | Swift 包已自动接入。首次同步后直接构建缺少输入。使用过 CLI 的工程还可能读到上次的文件 |
| 交付 | [package_aar](../../crates/cli/src/workflow/build.rs#L588) 复制 host AAR，追加 JNI 和 assets，另发插件 AAR。[Apple delivery](../../crates/cli/src/platforms/ios/delivery.rs) 负责归档、IPA 和 XCFramework | CLI 依赖具体目录和任务名。嵌入式消费要单独验证传递依赖与注册，不能从 Runner 构建成功推出 |

### 可复现的检查

在仓库外的两个空目录分别只复制示例的 `app.toml`、`impasto.lock`、`src/`、`assets/`，由当前 CLI 创建全新平台工程。下列命令在临时应用根目录执行，Android 使用 JDK 17、arm64-v8a。SDK 和依赖已在本机就绪。命令省略了本机 SDK 绝对路径、Cargo 缓存目录和 DerivedData 路径。

```sh
impasto sync --platform android
(cd android && ./gradlew --offline :app:dependencies --configuration debugRuntimeClasspath)
(cd android && ./gradlew --offline :app:assembleDebug --dry-run)
(cd android && ./gradlew --offline :app:mergeDebugAssets)
(cd android && ./gradlew --offline -PimpastoAbis=arm64-v8a :app:assembleDebug)
unzip -l build/android/gradle/app/outputs/apk/debug/app-debug.apk
impasto sync --platform ios
xcodebuild -project ios/Runner.xcodeproj -scheme Runner -configuration Debug \
  -destination 'generic/platform=iOS Simulator' CODE_SIGNING_ALLOWED=NO ARCHS=arm64 build
impasto sync --platform macos
xcodebuild -project macos/Runner.xcodeproj -scheme Runner -configuration Debug -showBuildSettings
```

| 实验 | 原生工具直接构建 | CLI 对照 |
|---|---|---|
| Android 全新工程 | 依赖树有 host、camera、permissions 和生成的权限库。mergeDebugAssets 输出为空。assembleDebug 成功，解包可见 libimpasto.so，DEX 含相机类和注册器，但没有任何 assets 条目 | 同源独立工程运行 `impasto build apk --debug`，包内有 app.js、app.modules、plugins-manifest.json、字体和图片。清单包含 camera、permissions 和 CAMERA 权限 |
| Android 已有 CLI 产物，给 src/main.tsx 追加一条带唯一标记的 console.log | 再跑 assembleDebug，mergeDebugAssets 显示 UP-TO-DATE。解包后的 app.js 与改动前逐字节相同，不含标记 | 再次运行 `impasto build apk --debug`，解包后能找到新标记 |
| iOS arm64 模拟器 | SwiftPM 解析出 ImpastoHost、ImpastoCamera、ImpastoPermissions 和聚合包。链接失败，未定义符号包括 `_impasto_install_app_plugins` 和 `_impasto_ios_attach` | 在该工程执行 `impasto build ios --ios-simulator --debug` 成功，.app 含 app.js、插件清单和相机资源包 |
| macOS | SwiftPM 解析成功，Debug 设置中没有 IMPASTO_RESOURCES 和 Rust 静态库链接参数 | 仅检查配置，未做完整构建对照 |

两份 APK 的合并 Manifest 都包含 CAMERA。即使模块、权限和 JNI 都正确，[Android 宿主的 load_script](../../crates/embedder/src/android/app/assets.rs#L27) 默认仍需 app.bin 或 app.js，两者都缺失会返回运行时错误。上述验证检查了构建结果与文件内容，未安装到设备。Flutter 部分为源码追踪，未做跨框架性能比较。

## 2. Flutter 源码中值得借鉴的分工

以下 Flutter 路径相对 `../flutter/packages/flutter_tools/`。这里讨论的是本地版本，历史模板和其他版本的插件接入方式可能不同。

### 从 pub 到运行时注册

1. [FlutterCommand](https://github.com/flutter/flutter/blob/e9c4dc6f4e429488a2d30f98dc2cb3b596356812/packages/flutter_tools/lib/src/runner/flutter_command.dart#L1276) 根据命令准备所需 SDK 产物。需要依赖的命令有 pub get 和项目准备流程。`lib/src/project.dart` 的 `ensureReadyForPlatformSpecificTooling` 依次刷新插件、准备选中的平台工程、注入注册代码。
2. [flutter_plugins.dart](https://github.com/flutter/flutter/blob/e9c4dc6f4e429488a2d30f98dc2cb3b596356812/packages/flutter_tools/lib/src/flutter_plugins.dart#L166) 的 findPlugins 读取已解析的 package config 和传递依赖，区分仅开发使用的依赖。平台实现可以内联，也可以由其他包通过 implements / default_package 提供。候选冲突时考虑应用直接选择、默认实现，无法消歧就报错。依赖先于使用方注册。
3. refreshPluginsList 输出按平台组织的 `.flutter-plugins-dependencies`，包含路径、插件间依赖、native_build、dev_dependency 等信息。旧 dependencyGraph 为兼容保留。injectPlugins 负责各平台注册文件，Dart 注册另有构建目标。原生构建、注册类和纯 Dart 实现可以分别存在。各平台对开发依赖的过滤也有差异。
4. 这解释了为什么 Flutter 应用脚本很小。Flutter 工具准备了数据，平台适配器把它转换为原生工程依赖，运行时再调用生成的注册器。Gradle 单独无法完成这条链路。

### Android 有两个插件，还有一个独立的框架构建入口

| 源码位置 | 实际工作 |
|---|---|
| [settings.gradle.kts.tmpl](https://github.com/flutter/flutter/blob/e9c4dc6f4e429488a2d30f98dc2cb3b596356812/packages/flutter_tools/templates/app/android.tmpl/settings.gradle.kts.tmpl) 和 gradle/build.gradle.kts | 从 local.properties 找到 SDK，pluginManagement.includeBuild 加载 SDK 内构建，注册 settings 与 project 两个插件 ID |
| gradle/src/main/kotlin/FlutterAppPluginLoaderPlugin.kt 和 src/main/scripts/native_plugin_loader.gradle.kts | 在 Settings 阶段读取原生插件数据，include 项目并设置 projectDir |
| [FlutterPlugin.kt](https://github.com/flutter/flutter/blob/e9c4dc6f4e429488a2d30f98dc2cb3b596356812/packages/flutter_tools/gradle/src/main/kotlin/FlutterPlugin.kt#L289) 和同目录 plugins/PluginHandler.kt | 工程插件配置扩展、ABI 和变体任务，按构建类型接入插件、embedding 与插件间依赖，检查结构和版本。用户仍可配置应用 ID、签名、flavor 和原生依赖 |
| tasks/BaseFlutterTaskHelper.kt、CopyFlutterAssetsTask.kt、CopyFlutterJniLibsTask.kt、CopyFlutterApksTask.kt | 从变体参数选择目标，调用 flutter assemble 并传 depfile。将资产、JNI 和 APK 接回 AGP，APK 读取使用产物元数据 |
| lib/src/android/gradle.dart | CLI 驱动 Gradle 选择应用任务、处理错误、收集结果。AAR 路径还会输出供宿主消费的 Maven 仓库 |

关键调用是 `flutter build apk → Gradle → flutter assemble → AGP 打包`。Android Studio 可以从中间进入。内层 assemble 不会再次启动应用打包。Flutter 仍有 loader 脚本、反射桥和 afterEvaluate 兼容代码，Impasto 可以用同一个 Kotlin 数据模型服务两个插件，先验证当前 AGP 的公开 API。

### Apple、桌面和 Web 复用相同边界

- **iOS / macOS** 的 `lib/src/macos/darwin_dependency_management.dart` 与 `swift_package_manager.dart` 按项目配置生成 SwiftPM 聚合包，并兼容需要 CocoaPods 的插件。项目准备和构建前迁移各有时机。iOS scheme 的 prepare 用于解包引擎，Runner 的 build 与 embed_and_thin 分别构建和嵌入。[xcode_backend.dart](https://github.com/flutter/flutter/blob/e9c4dc6f4e429488a2d30f98dc2cb3b596356812/packages/flutter_tools/bin/xcode_backend.dart#L581) 接收 Xcode 的配置、平台、架构等信息再调用 assemble。macOS 通过 macos_assemble.sh 复用该后端，模板还有输入输出文件列表。不能指望在普通 Build Phase 才创建 SwiftPM 初次解析需要的包。
- **Linux / Windows** 由 flutter_plugins.dart 生成注册代码与 CMake 片段，模板的 flutter/CMakeLists.txt 通过 tool_backend 调 assemble。Linux 模板存在强制运行的规则，表明外层工具并非总能看到完整输入。**Web** 在构建时生成 Web 注册入口并走 Web 编译目标。统一接口只需表达产物和能力，无需每个平台都有原生库或签名。
- **构建系统** 的 [Target、Environment、FileStore](https://github.com/flutter/flutter/blob/e9c4dc6f4e429488a2d30f98dc2cb3b596356812/packages/flutter_tools/lib/src/build_system/build_system.dart#L127) 与 `commands/assemble.dart` 管理依赖、静态输入输出、动态 depfile 和跳过条件。`build_system/targets/native_assets.dart` 将依赖具体架构和配置的构建钩子放进 assemble。实验性的 extension 目标另有边界，普通应用插件无需变成工具扩展。

### 工具链贯穿工程的整个生命周期

| Flutter 源码 | Impasto 可以直接采用的原则 |
|---|---|
| lib/src/cache.dart、flutter_cache.dart、artifacts.dart | 区分 SDK 下载与版本校验、按目标选择产物、本地引擎覆盖。doctor 和真实构建共用同一套发现机制 |
| lib/src/build_info.dart、base/project_migrator.dart、android/migrations、ios/migrations | 规范化一次构建的参数。给长期存在的应用工程提供可重复的迁移，模板只解决新工程 |
| lib/src/commands/daemon.dart、resident_runner.dart、run_hot.dart、devfs.dart | IDE 协议、常驻开发会话、设备更新各自独立。Impasto 已有 QuickJS 热更新和回执，可直接复用 |
| test/integration.shard 下的 android_gradle_asset_merging、android_plugin_example_app_build、gradle_jni_packaging、swift_package_manager 系列测试 | 在外部新建工程，真正使用原生工具消费产物，覆盖插件作者、应用和嵌入宿主三种角色 |

## 3. Impasto 特有的约束决定了设计

**一个插件有三种不同的关系。** 包依赖回答“能引用谁”，平台构建依赖回答“谁要编译、链接和打包”，注册关系回答“宿主启动时按什么顺序初始化谁”。例如 [http](../../packages/http/android/build.gradle.kts) 有 Android 库，原生模块不一定有 Kotlin 注册类。[camera](../../packages/camera/android/build.gradle.kts) 通过 compileOnly 引用 host。一个 Rust 依赖也不必变成 Android implementation。三者保留独立的边，用稳定的包标识关联，禁止凭 crate 名反推所有关系。

**还要区分应用声明的集合与本次构建实际需要的集合。** [bundle_for_host](../../crates/cli/src/workflow/build.rs#L204) 只在非 Debug 调用 [NativeBuild::prune](../../crates/cli/src/plugins/mod.rs#L466)。它根据脚本链接结果保留 Rust 依赖闭包、无描述符项目及应用自己的 Rust，选择可裁剪导出、重算权限、移除原生项目并再次生成平台文件。动态或不透明引用必须保守处理。现有 [audio-only APK 测试](../../crates/cli/tests/commands.rs#L449) 甚至检查 DEX 中不存在 video 和 webview。

因此有两个时间点。

- **原生工程配置前**必须知道哪些库会进入变体、SwiftPM 产品、注册入口和影响原生工程的权限资源。把全部插件链接进包再跳过注册，会留下代码、资源或第三方 Manifest。
- **原生任务执行时**才有最终 SDK、架构、部署目标和本机工具路径。Rust 目标编译和资源暂存应在这里完成。若此时发现前一个时间点的结论已变化，应停止本次构建并明确如何刷新。

这是本方案选择“先确定依赖，再由原生任务构建”的原因。只把现有脚本挪进 Kotlin 插件会保留空资源问题。让 Gradle、Swift 或 shell 再算一次裁剪规则会产生第二个权限与 ABI 决策点。

## 4. 建议的模块与数据契约

起步时在 `crates/cli/src` 内拆分职责，沿用当前目录和 Rust 类型。对外契约是 SDK 内的进程接口与版本化文件。等有第二个真正的 Rust 调用方时，再决定是否拆 crate。

```text
project/      App、SDK、工具版本、工程版本和迁移
plugins/      解析包图、选择平台实现、导出描述符、计算原生闭包
workflow/     规范化请求、准备计划、assemble、build、run
platforms/    android、darwin 共用部分、ios、macos、设备与交付
quality/      doctor、analyze、test、size
SDK           Android Gradle 插件、Apple 后端、模板、兼容性清单
```

建议先把写文件与决策分开，让以下函数可以用固定输入独立测试。签名为示意。

```rust
fn resolve(project: &Project, sdk: &Sdk, target: Platform) -> Result<ResolvedGraph>
fn describe(graph: &ResolvedGraph, tools: &HostTools) -> Result<Descriptors>
fn link(request: &BuildRequest, descriptors: &Descriptors) -> Result<LinkedBundle>
fn select(graph: &ResolvedGraph, usage: &NativeUsage, mode: Mode) -> Result<NativePlan>
fn materialize(plan: &NativePlan, output: &GenerationDir) -> Result<PlanRef>
fn assemble(plan: &PlanRef, invocation: &NativeInvocation) -> Result<FrameworkOutputs>
fn package(request: &BuildRequest, plan: &PlanRef) -> Result<ArtifactReceipt>
```

`package` 启动平台工具，平台工具调用 `assemble`。后者只做框架工作，禁止再进入 `package`、`sync`、Gradle 或 xcodebuild。Standalone bundle、headless test、XCFramework 分别复用所需阶段，不必伪装成 Runner。保留 build bundle 针对已安装壳的兼容性检查，不能把它等同于裁剪后重建一个壳。

| 数据 | 写入者和读取者 | 内容与生命周期 |
|---|---|---|
| BuildRequest | CLI 或 IDE 适配器 → 规范化逻辑 | app 根目录、平台、产物种类、模式、flavor、入口、defines、目标设备条件。原生变体与 Impasto flavor 单独表示，未知组合报错 |
| ResolvedGraph + Descriptors | resolve / describe → 类型检查、测试、构建 | 锁定来源、平台能力、功能、依赖边、导出签名及其来源。宿主描述符导出和目标编译分开，禁止把筛选后的 IMPASTO_NATIVE_EXPORTS 传回描述符导出 |
| NativePlan | select → 平台工程配置、assemble | schema、SDK 标识、请求摘要、按序模块、产品、注册器、权限和属性、导出集合、入口及输入摘要。每个保留项附来源，可解释“为什么引入该权限” |
| NativeInvocation | Gradle 任务或 Xcode 阶段 → assemble | 固定 plan 引用、实际 variant / configuration、SDK、ABI / ARCHS、最低系统版本、独占输出目录。和计划冲突时在编译前退出 |
| FrameworkOutputs | assemble → 平台系统 | 脚本或字节码、资源、原生库、链接参数、动态依赖列表、安装契约、独立符号文件。成功后才发布 |
| ArtifactReceipt | 平台打包及验证 → run、CI、嵌入宿主 | 实际产物列表、应用 ID、架构、签名状态、符号和契约位置。平台适配器读取真实产物，禁止 CLI 猜文件名 |
| InstalledContract | 同一份选中结果 → 应用、热更新与 OTA | 维持现有 schema、script ABI、平台、构建身份、导出 ABI、Android 权限和按 chunk 的使用信息。不得写入开发机路径或构建凭据 |

[现有 Manifest 和 InstalledContract](../../crates/cli/src/plugins/mod.rs#L193) 已经承担部分职责。应复用其数据，给原生配置导出精简视图。构建协议版本和线上安装契约版本独立演进。当前 build identity 在有 flavor 时生成，不能借重构悄悄改变旧壳的兼容规则。

### 一次构建的时序

```text
首次拉取 / 增删包 / SDK 迁移
  sync → resolve → describe → 声明图、类型、Debug 工程和本机 SDK 定位

CLI build / run                                原生 IDE
  准备选定的工程视图，Release 先 link + select    打开已同步的工程视图
                 └───────────┬─────────────────────┘
                      Gradle / Xcode
                 校验计划，确定原生依赖
                             ↓
             impasto assemble --plan … --request …
             复用链接结果或重新链接并校验计划
             Cargo 目标编译、资源、安装契约
                             ↓
                 原生编译、打包、按需签名
                             ↓
               验证产物 → 回执 → 安装或交付
```

**Debug 日常开发**使用已声明的可用闭包，与现有 Debug 行为一致。框架内部代码变动只使相应任务失效。依赖、功能、平台工程声明或 SDK 变化时 CLI 自动刷新。原生工具读不到快照或快照过期，给出缺失文件、原因和精确的 sync 命令。禁止配置阶段联网、安装 SDK、改锁文件或回退到内置全量插件。

**Release 和 Archive** 由 CLI 在启动原生工具前执行一次链接和选择，缓存这次 bundle 及其输入清单。IDE 独立发布先通过拟议的 `impasto sync --release --platform ios --flavor prod` 或等价的 IDE 准备动作生成精确视图。Android 同一 settings 可 include 已声明项目的并集，但每个变体只能依赖自己选中的子集。Apple 用精确的聚合包和独立工程视图，Debug 工程不得直接用宽集合归档。初版允许发布前显式准备，普通 Debug 不需要每次预构建。

**失效处理**需要将影响配置的项目、注册源、权限和产品摘要与仅影响脚本、导出或二进制的摘要分开。计划固定工程依赖。任务重新链接后，必须从最新选择结果一起生成导出过滤、运行时注册表与安装契约，不能复用旧的导出列表。改文案后可在任务中重新链接并沿用相同工程。若新增调用导致原生库或权限变化，本次构建在产出前报错，要求刷新对应视图并重新配置。CLI 最多自动重新规划一次。不能在任务中修改已经求值的 settings、Package.swift 或 xcconfig。切换 flavor、多个变体同构建时若无法提供独立计划，明确拒绝该组合。

### 增量、并发与失败恢复

- 先采用固定的阶段依赖。Impasto 记录实际读取的 TS/TSX、动态 chunk、shader、资源目录成员、包和插件声明、描述符来源、锁文件、编译器和 SDK 标识。只记录既有文件会漏掉新增文件和平台入口覆盖。输入未知时重新执行并交给 Cargo 等底层工具判断，暂不开放不可靠的远端缓存。
- 建议将配置快照放在 `.impasto/plans/<id>/`，将构建输出按平台、flavor、模式、目标环境、变体和架构隔离。计划 ID 由规范化内容计算，本机路径绑定单独存放并验证。发布时先写同文件系统的临时目录，验证后原子切换引用。读者固定代次，clean 跳过仍在使用的目录。失败时保留旧版本供已启动的读者使用，当前请求不得把旧产物当成成功。
- [NativeBuild](../../crates/cli/src/plugins/mod.rs#L347) 现在持有 plugins.lock。如果父进程持锁调用 Gradle，子任务再走 prepare 会自锁。发布计划后释放写锁，子任务只读固定计划。Cargo 同名输出的编译和复制要处于同一保护范围，或使用隔离的 target-dir。按规范化物理路径协调共享 SDK、包缓存、workspace 和发布目录。Gradle BuildService 只能协调本次构建中的任务。
- 每个阶段记录输入变化原因、耗时和输出。先测冷启动、无改动、只改 TS、只改 Rust、增删插件五种路径，再决定是否缓存描述符、拆分引擎或增加常驻进程。对无法证明完整输入的 Cargo 任务，保留重新调用 Cargo 的行为。

## 5. Android 先交付一条完整路径

SDK 内建议新增 `crates/cli/gradle/`，独立 Kotlin included build，包含两个插件和共享的数据读取、版本诊断、任务类型。使用 [sync 已写入的 impasto.sdk](../../crates/cli/src/project/sync.rs#L407)，在 local.properties 保留用户的 sdk.dir 等设置。再记录与该 SDK 配套的 CLI 可执行文件位置，避免 IDE 依赖终端 PATH。

以下仅示意应用侧的接入点，省略仓库、AGP、Kotlin 版本及应用自己的 Android 配置。

```kotlin
// android/settings.gradle.kts
pluginManagement {
    val local = java.util.Properties()
    file("local.properties").inputStream().use { local.load(it) }
    val sdk = requireNotNull(local.getProperty("impasto.sdk")) { "Run impasto sync --platform android" }
    includeBuild("$sdk/crates/cli/gradle")
}
plugins { id("dev.impasto.plugin-loader") }
include(":app")
```

```kotlin
// android/app/build.gradle.kts
plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("dev.impasto.android")
}
impasto { source.set(layout.projectDirectory.dir("../..")) }
```

1. **Settings 插件**校验 schema、SDK、来源路径与模块名冲突，include host、声明的 Android 库和需要的生成库。保留现有模块名和 `:impasto-host` 兼容插件作者。只有数据跨进程传递，删除按包拼接生成的 settings Kotlin 脚本。依赖根目录由 settings 定位，支持非标准宿主显式指定，不能依赖稍后才读取的 app 扩展。
2. **工程插件**通过公开 DSL 设置默认值，在依赖解析前将选中项目接入相应变体配置，复用现有 manifest merger 和 Kotlin 注册逻辑。按变体提供唯一的注册源、资源和权限。第一版可保留生成的 permissions library，内容不同的变体使用隔离的模块或构建视图。库项目继续声明自身的 Maven 依赖、consumer rules、资源与 host 的 compileOnly 关系。Gradle 负责版本冲突与变体匹配。
3. **任务**用 androidComponents.onVariants 懒注册每变体的 assemble 任务，输出分开的 assets 与 jniLibs 目录，通过 generated source directory 连接消费者。任务显式输入包括计划、变体、ABI、SDK / NDK、最低 API、Cargo 工具链和动态依赖。首版一次调用生成脚本和所有目标 ABI，避免按 ABI 重复链接 TS。把现有 NDK linker、sysroot、bindgen 和导出环境逻辑迁入同一个 Android 原生编译实现，移除第二处 Cargo 调用。
4. **应用所有权**由应用维护 namespace、原生依赖、仓库、签名和原生定制。app.toml 提供跨平台标识、版本、品牌和功能选择。对 productFlavor、applicationIdSuffix 和自定义 buildType 建立显式映射，最终应用 ID 用于安装和契约校验。冲突时报告两个来源。保留本地安装签名选项，发布不得隐式选择调试证书。测试 APK 自行拥有测试依赖、friend paths 和示例资源。
5. **产物**使用 AGP Artifact API 与输出元数据读取 APK、split 和 AAB，保留现有公开路径。首轮保留 host 加 companion AAR 交付，验证宿主实际注册。之后可增加本地 Maven 仓库，发布包含注册入口的库、传递依赖与变体元数据，用空白 Android 宿主验证单个坐标接入。主应用和嵌入库要有独立的生产任务，避免依赖 `:app:cargoImpastoRelease` 的内部路径。

第一条验证只需要一个相机应用。外部工程执行 sync 后直接运行 wrapper，解包检查 assets、ABI、注册器和最终权限。然后改一处 TS 文案再次构建，检查 APK 内脚本确实改变。最后删去相机相关调用与声明，验证 DEX、权限、注册和资源同步消失，应用的 Gradle 脚本全程没有变化。

## 6. Apple 让 Xcode 成为可独立使用的构建入口

- **共享 Darwin 实现。** 抽出静态库编译、链接参数、资源、品牌、隐私校验和 Xcode 调用的公共部分。iOS 保留设备 / 模拟器选择、签名、归档、IPA 和 XCFramework。macOS 保留窗口、entitlements、应用目录与启动。共用配置结构，分别校验平台限制。
- **在工程打开前准备 SwiftPM。** 保留 ImpastoGeneratedPlugins 和现有 Swift 注册语义，包括 iOS prepare、按功能选择产品、资源和每个 host 的注册。应用引用稳定项目路径。将 SDK 定位写入同步时生成的本机配置，让第三方包从外部工程打开时也能解析同一个 ImpastoHost。尤其要覆盖 [create --plugin 模板](../../crates/cli/src/project/create.rs#L441) 依赖环境变量或相对源码路径的情形。可先用同步生成的本地包副本固定 host 路径并引用原始 Sources，验证 SwiftPM 身份、资源、更新和调试路径，后续再评估版本化 host 包。
- **在链接前执行 SDK 后端。** Runner 的 Prepare/Assemble 阶段读取 CONFIGURATION、SDK_NAME、ARCHS、部署版本、目标目录和计划。输出确定路径的静态库、链接参数及资源目录。同步时就让 xcconfig 引用这些路径。将 rustc 报告的系统库参数写为响应文件是待验证方案，需覆盖 Xcode 的依赖扫描、增量重链、含空格路径和 archive。若当前工具组合无法可靠消费，先在工程准备阶段计算链接参数。链接前禁止回写本次已读取的 xcconfig。
- **在签名前嵌入。** 通过声明了输入输出的复制阶段放入脚本、资产、插件契约、合规文件及品牌资源，只清理本工具拥有的文件。Info.plist、用途说明、后台模式与 entitlements 在对应 Xcode 步骤前已就绪。使用文件列表跟踪输入，尚未完整跟踪时让轻量校验每次执行。保持用户工程的 team、证书和 provisioning 配置可控。
- **分离视图。** 现有 [darwin_build_project](../../crates/cli/src/project/sync.rs#L660) 为 flavor 复制 shell 并替换工程字符串。先复用并加上源工程变化检查，随后将只影响 ID、品牌、defines 的差异移到 configuration / xcconfig。SwiftPM 依赖确实不同才生成独立工程视图。先验证单架构，遇到多架构请求必须完整产出或明确拒绝。
- **嵌入交付。** 让 XCFramework 各 slice 与 Runner 共享同一计划、Rust 编译及注册源。验证宿主不依赖原始 SDK checkout 即可解析交付的 Swift 产品，能在设备与模拟器完成注册，并正确带上资源和隐私清单。当前无需额外引入 CocoaPods。

## 7. SDK、插件作者、开发会话与升级

| 领域 | 具体改变 | 如何验证 |
|---|---|---|
| 安装和诊断 | 沿用 [SDK 发现顺序](../../crates/cli/src/project/sdk.rs#L63) 与 [发布包](../../crates/cli/src/workflow/distribute.rs#L107)，新增兼容清单，包含 CLI、构建协议、模板、Rust、JDK、Gradle、AGP、Kotlin、NDK、Xcode 与最低系统版本。doctor 使用与构建相同的工具解析结果，支持按目标检查 | [平台指南](../guides/platforms.md) 写 API 24，Runner 设置 26，[doctor](../../crates/cli/src/quality/doctor.rs#L45) 只确认存在某个 NDK。先统一实际支持矩阵，再从同一数据生成模板默认值和诊断。用解压的 SDK 在仓库外和离线环境测试 |
| 包管理 | 保留 [依赖事务](../../crates/cli/src/plugins/packages.rs) 和 impasto.lock。将修改依赖、下载、只读解析拆开，给 CI 增加锁定和离线模式。类型生成、analyze、test 读同一描述符快照 | 锁文件过期时指出依赖链。仅编辑 TS 不重跑解析。多平台类型放在独立位置，编辑器明确选择活动平台，防止最后一次同步覆盖其他平台视图 |
| 插件开发 | 从独立模板生成库和 example，移除 [从 camera 复制 Gradle](../../crates/cli/src/project/create.rs#L479) 的依赖。校验平台最低版本、模块名、功能、权限和产物。先支持既有 TS 包、Rust-only、无注册类的原生库和全平台插件 | 插件在仓库外独立编译、被 example 及另一个应用引用、移除后无残留。将来同一 API 有多个实现时，再引入应用显式选择、默认实现和冲突诊断 |
| 运行与 IDE | 复用 [watch 的四级分类](../../crates/cli/src/workflow/watch.rs#L404)、[dev 的差量与回执](../../crates/cli/src/workflow/dev.rs#L793) 和设备适配。run 消费产物回执。提供版本化 JSON 事件，覆盖设备、进度、诊断、重载、重启和取消 | 改图片只传资源，脚本变更先检查已安装契约，原生变化经标准构建重新安装。IDE 无需解析终端文本。原生 IDE Run 可独立打包，热更新需连接开发会话 |
| 发布与分析 | 让 size、symbolicate、崩溃符号和安装契约指向同一构建身份。对外仍支持现有 bundle、APK、AAB、AAR、app、archive、IPA 和 XCFramework | 检查导出 ABI、脚本 ABI、flavor、权限和分块契约，不允许跨应用误用。保留符号以便反查，禁止将密钥或本机依赖路径写入包 |
| 新平台 | 先用显式的目标和产物枚举，将准备工程、消费框架产物、发现设备、安装、运行、交付分开。按能力组合，第三方应用插件无需获得任意构建钩子 | 用只产出 bundle 的路径和无设备的嵌入宿主检验边界。新增平台不改 TS 链接、包解析和开发协议 |

预编译引擎可单独评估。Flutter 有成熟的 engine 缓存，Impasto 目前还将应用 Rust、动态选择的导出与引擎一起构建。先采集各阶段冷构建与增量数据，再决定哪些稳定部分能按 SDK、目标、ABI、工具链和特性组合分发。避免先承诺稳定 Rust 二进制接口。

## 8. 迁移顺序与退出条件

| 顺序 | 可独立合入的变化 | 通过条件 |
|---|---|---|
| 0 | 保存外部干净工程对照测试，建立新建、安装 SDK、CLI 和原生入口的基线。先给旧路径增加缺少脚本、链接输入及配置过期的明确诊断 | 能复现当前缺陷，有测试区分“打包成功”和“包可以运行”。不覆盖旧项目 |
| 1 | 提取纯选择逻辑、请求与计划，现有生成器先消费新计划。引入内部 assemble，缩小锁作用域 | 同一输入下，旧路径和新路径的注册顺序、导出、权限属性、包内容及 OTA 判定等价。失败恢复、并发和重入测试通过 |
| 2 | 发布 SDK 内两个 Gradle 插件，先打通 Debug 再接入精确 Release、AAB 和 AAR。新模板与测试 APK 分开 | 原生入口与 CLI 都通过外部工程测试。AGP 兼容范围、配置缓存、插件移除、双 ABI、16 KB 对齐和嵌入宿主有结果。迁移四个示例 |
| 3 | 共用 Darwin 后端，先 iOS 模拟器，再 macOS、设备、Archive、IPA、XCFramework | 首次同步后直接构建，改 TS / Rust 重建，应用 ID、权限、签名、符号与资源符合预期。验证第三方插件及独立 Swift 宿主 |
| 4 | 增加工程版本记录与拟议的 impasto migrate --dry-run，提供 SDK 升级和兼容清单，随后切换默认路径 | 识别已知模板版本，只替换框架拥有的片段。自定义工程输出最小补丁与冲突位置。重复迁移无差异，升级失败可回滚 |
| 5 | 在支持窗口结束且现有调用方已迁移后，删除旧脚本、双写和目录猜测。根据实测推进缓存、分发与 IDE 协议 | 新旧 SDK、外部工程、源码安装及发布包矩阵通过。保留历史安装契约读取与明确的升级诊断 |

### 最小回归矩阵

- **项目样本**覆盖空应用、native-camera、仅音频但声明视频与 WebView、包含本地 Rust 的应用、仓库外的第三方插件、定制原生工程。对比时检查有效内容，排除签名时间戳等非确定性字段。
- **增量与隔离**覆盖二次无改动、添加平台入口、删资源、改 Rust 签名、改插件声明、不同 flavor 与 debug/release 并发、同一物理目录的别名、SDK 移动、准备中断和构建取消。旧代次的残留文件不能进入新包。
- **Android** 在 Gradle TestKit 验证数据加载和错误，再用真实 AGP 跑同步、编译、打包、Manifest 合并与设备启动。检查 JNI、DEX、权限属性、脚本和实际注册。复用 [check-android-package.py](../../tools/check-android-package.py)，显式跑默认忽略的 audio-only 测试。
- **Apple** 用全新 DerivedData 验证包解析和直接构建，再检查真机签名、隐私键、entitlements、archive、符号匹配及嵌入。新增与删除插件都要验证链接和运行，不能只读 Build Settings。
- **CI** 保留 `just check`、`just android-build-check`、`just ios-build-check` 与现有设备测试，在 [平台任务](../../.github/workflows/check.yml) 增加外部 Runner 和已发布 SDK 的路径。记录新建、同步、无改动构建、脚本增量、原生增量的耗时和实际执行任务，先测基线再定门槛。

### 第一批提交

1. 在 CLI 集成测试中用仓库外的相机应用固定两种失败场景，分别检查首次构建缺脚本和增量构建使用旧脚本。把测试 APK 和应用脚本分开维护，防止新应用继续继承测试代码。
2. 从 NativeBuild::prune 提取无文件副作用的选择逻辑，先让旧生成器消费其结果。用 audio-only、camera 和不透明导入固定依赖闭包与权限规则。引入内部 assemble 命令和不可变的计划引用，验证父子进程不会互相等锁。
3. 在新应用模板接入两个 Gradle 插件，原生任务独立生产 assets 和 JNI。用同一组测试转为通过，再迁移存量工程。将这组输入输出约定用于 Apple 后端。

验收以“只同步一次，原生工具能构建并启动应用，再改一行 TSX 也能看见新内容”为准。
