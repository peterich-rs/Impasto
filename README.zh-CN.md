# [![Impasto 首页 · 用 TSX 写界面，让 Rust 来画](docs/assets/impasto-home.png)](examples/gallery/src/pages/stocks.tsx)

<div align="center">

[![CI](https://github.com/peterich-rs/Impasto/actions/workflows/check.yml/badge.svg)](https://github.com/peterich-rs/Impasto/actions/workflows/check.yml)
[![License: Apache-2.0](https://img.shields.io/badge/License-Apache--2.0-blue.svg)](LICENSE)
![Platforms](https://img.shields.io/badge/Platforms-macOS%2013%2B%20%C2%B7%20iOS%2015%2B%20%C2%B7%20Android%20API%2026%2B%20%C2%B7%20OHOS%20(experimental)-informational)

[English](README.md) | 简体中文

</div>

用 TSX 为 macOS、iOS 和 Android（以及实验性 HarmonyOS / OpenHarmony 6.1.1）写原生界面。Impasto 在 QuickJS 中运行业务代码，Rust 引擎提供细粒度响应式依赖图、Taffy 布局和 Skia Graphite/Ganesh GPU 绘制。

## Impasto Studio

[![朱红扭环、群青螺旋球和兰紫绸带的实时着色效果](docs/assets/studio.webp)](docs/assets/studio.mp4)

[看 16 秒 Metal 录屏](docs/assets/studio.mp4) · [TSX 交互](examples/showcase/src/studio/app.tsx) · [SkSL 着色器](examples/showcase/src/studio/material.sksl)

在 macOS 上从仓库根目录运行 `just studio`。点色块切换材质，拖动雕塑查看不同角度的反光，点 **Play** 继续自动变形。

> **当前状态（1.0 之前）：** Impasto 处于活跃开发阶段。v0.1.0 首发支持范围为统一四对象运行时上的 **Android（API 26+）**、**iOS（`ImpastoViewController`，iOS 15+）** 与 **macOS（单窗口默认模板，macOS 13+）**。**HarmonyOS / OpenHarmony 6.1.1（`ohos`）**、跨窗口迁移、独立嵌入视图及未实机验证的 GPU/插件路径均标记为 **experimental（实验性）**。

## 第一个 TSX 组件

```tsx
import { mount, signal, Text, View, windowMetrics } from "impasto";

function Counter() {
  const count = signal(0);
  return (
    <View class="gap-3 p-6" style={{ width: windowMetrics().width }}>
      <Text class="text-xl">{count()}</Text>
      <View class="self-start rounded-md bg-blue-600 px-4 py-2"
        role="button" focusable onClick={() => count.update(n => n + 1)}>
        <Text class="text-white">+1</Text>
      </View>
    </View>
  );
}

mount(Counter);
```

## 核心特性

- **5 个原生 JS 模块导出面**：`"impasto"`（核心 UI、响应式、布局、输入、38 种 `SemanticsRole`、`focusScope`/`tabOrder`）、`"impasto/motion"`（原生 `MotionGraph`/`MotionTimeline`）、`"impasto/canvas"`（`Path2D`、离屏画布、SkSL 着色器）、`"impasto/debug"` 与内部 `"impasto:rt"`（[Architecture Overview](docs/architecture/overview.md)）。
- **原生布局与样式**：Taffy Flex/Grid 布局、Tailwind v4 工具类、增量主题令牌、RTL 自动识别及交互状态（[样式与主题](docs/guides/styling-and-theming.md)）。
- **独立光栅与滚动合成线程**：Skia Graphite 与 Ganesh 渲染（`Metal` / `Vulkan` / `GLES`）、`SkParagraph` 文字排版、SkSL `RuntimeEffect` 着色器、同步输入-Vsync 武装，以及经 TLA+ 形式化验证的离线程 `CompositorMode` 合成滚动与动画（[Scrolling & Gestures](docs/guides/scrolling-and-gestures.md)、[Rendering Pipeline](docs/architecture/rendering-pipeline.md)、[Animation Architecture](docs/architecture/animation-architecture.md)）。[JS 阻塞对照实验](examples/bench/README.md#motion-lab)
- **统一四对象运行时与 Rust 插件 SDK**：`RuntimeCore` / `WindowCore` / `SurfaceCore` / `ScriptCore` 架构，配合 `#[impasto::module]` / `#[impasto::export]` 宏、`PluginContext` 宿主原语、Android Gradle 权限裁剪、Apple SwiftPM 集成与全平台统一 `rustls + aws-lc-rs + webpki-roots` TLS 栈（[Plugins & Rust](docs/guides/plugins-and-rust.md)、[Network & TLS Stack](docs/architecture/network-tls-stack.md)）。
- **原生 Rust 编译工具链（无需 Node.js）**：Oxc JSX 降级、Rolldown 链接、支持路由分包的 IQJS 字节码、固定版本 TypeScript 7 检查、内存增量热重载与无头/GPU `impasto test`（[Toolchain](docs/architecture/toolchain.md)）。
- **独立 DevTools 与 Perfetto 剖析**：独立安装或构建的 macOS `Impasto DevTools.app` 工作台（`examples/devtools-desktop`，不随 SDK 打包），支持多窗口 DevTools v2 路由、有界遥测环与 GPU 时间戳采样（[DevTools & Profiling](docs/guides/devtools-and-profiling.md)）。
- **独立平台能力包**：[`packages/`](packages) 下的官方包（HTTP、WebSocket、SQLite、相机、权限、文件系统、存储、生物识别、定位、通知、本地化、`@impasto/glisse`、`@impasto/sakuga` 等）属于独立包，**不随 Framework SDK 发布**，统一通过 `{ path = "..." }` 或 `{ git = "...", tag = "..." }` 显式声明。

## 快速开始

### 环境要求

- **Rust**：stable 工具链 **1.97+**（`rust-version = "1.97"`，见 [`rust-toolchain.toml`](rust-toolchain.toml)）
- **[just](https://github.com/casey/just)** 与 **Python 3**
- **Linux**：`libfontconfig-dev` 与 `mesa-vulkan-drivers`（用于无头 GPU 测试）
- **macOS / iOS**：Xcode 及对应 Apple Rust target（`aarch64-apple-ios`、`aarch64-apple-ios-sim`、`x86_64-apple-ios`）
- **Android**：JDK 17、Android SDK 35、NDK `28.2.13676358` 及 `aarch64-linux-android`、`x86_64-linux-android` target
- **HarmonyOS / OpenHarmony（实验性）**：OpenHarmony 6.1.1-LTS SDK / DevEco Studio 与 `aarch64-unknown-linux-ohos` target（见 [Platform Targets](docs/guides/platforms.md)）

### 运行内置示例

<p align="center">
  <img src="docs/assets/gallery.png" alt="Impasto Gallery 行情自选与交互图表示例" /><br />
  <sub><b>Gallery</b> — 虚拟列表、Canvas 图表与路由（<code>just host</code>）</sub>
</p>

```sh
just studio                                  # 实时材质与拖动交互（macOS）
just host                                    # macOS 桌面窗口（Gallery 示例）
just android                                 # 构建 Android 调试 APK
just ios-sim-test --debug --udid <UDID>      # 构建并在 iOS 模拟器校验首帧
just test-ts                                 # 在无头 QuickJS 中运行框架包 TSX 测试
```

### 创建并运行应用

```sh
cargo install --path crates/cli --locked
impasto create my-app
cd my-app

impasto doctor                               # 检查本机 SDK 与工具链
impasto run                                  # 启动 macOS 调试会话并启用热重载
impasto run -d android                       # 在 Android 设备或模拟器运行
impasto analyze --all-targets --deny-warnings
impasto test                                 # 在无头 QuickJS 中运行 *.test.ts(x)
impasto build macos                          # 或 apk / appbundle / aar / ios / ios-xcframework
```

完整 CLI 参数与工程说明见 [Getting Started](docs/guides/getting-started.md) 与 [Examples Index](examples/README.md)。

## 架构概览

独立分发的 Framework SDK 仅包含 **6 个核心 crate**（`impasto-embedder`、`impasto-engine`、`impasto-macros`、`impasto`、`impasto-javascript`、`impasto-cli`）。

```text
语言层:    impasto-javascript（TSX 编译打包 · QuickJS 运行时 · 响应式依赖图 · 5 模块会话）
                 │
框架接口:  impasto + impasto-macros（统一框架门面 · 插件 SDK · 应用宿主入口）
                 │
核心引擎:  impasto-engine（UI 树 · 样式 · 着色器 · 动画 · Skia Graphite/Ganesh · 四对象运行时）
                 │
平台壳层:  impasto-embedder（OS 壳：macOS / iOS / Android / 实验性 OHOS · Vsync · ABI · TLS）
```

| 目录 | 职责 |
|---|---|
| `crates/javascript`（`impasto-javascript`） | QuickJS 运行时、IQJS 字节码编译器、Web 标准子集、Rust 响应式依赖图、5 模块 UI 会话适配层（`api.rs`）与可选 Oxc/Rolldown TSX 打包器（`bundler` / `bundler-wasm`） |
| `crates/impasto`、`crates/impasto-macros` | 统一公开框架 API、Rust 原生插件 SDK、`#[impasto::module]` / `#[impasto::export]` 过程宏与 `impasto::app` 宿主入口 |
| `crates/engine`（`impasto-engine`） | UI 树、Tailwind v4 与内联样式、SkSL 着色器反射、原生动画、Taffy 布局、DevTools v2 多窗口诊断、可选 Skia Graphite/Ganesh 与 `SkParagraph` 光栅器，以及统一四对象运行时（`RuntimeCore` / `WindowCore` / `SurfaceCore` / `ScriptCore`） |
| `crates/embedder`（`impasto-embedder`） | 最底层平台抽象：跨语言 ABI、插件宿主原语、`WindowDisplayClock`/Vsync、可选 `rustls` TLS（`network-tls`），以及 macOS / iOS / Android / 实验性 OHOS 原生壳 |
| `crates/cli`（`impasto-cli`） | 宿主 CLI（`impasto` / `cargo-impasto`）、`assemble` 构建后端、无头/GPU 测试运行器（`impasto:test`）与 6 核心 crate SDK 打包 |
| `crates/dev-host`（`impasto-dev-host`，内部） | 仅工作区使用的预览宿主（`macos`）与开发运行器（`impasto-dev`，`publish = false`） |
| `packages/` | 独立官方包（`@impasto/devtools`、`@impasto/glisse`、`@impasto/sakuga` 及平台能力插件；通过 `{ path }` 或 `{ git, tag }` 声明，不随 SDK 打包） |
| `examples/` | `showcase`、`bench`、`gallery`、`glisse`、`sakuga`、`devtools-desktop`、`native-order`、`native-camera`、`media-webview-acceptance` |

## 文档导航

（技术文档统一使用英文维护，避免双语漂移。）

| 主题 | 文档 |
|---|---|
| 快速上手与 CLI | [docs/guides/getting-started.md](docs/guides/getting-started.md) |
| 样式与主题 | [docs/guides/styling-and-theming.md](docs/guides/styling-and-theming.md) |
| 滚动与手势合成 | [docs/guides/scrolling-and-gestures.md](docs/guides/scrolling-and-gestures.md) |
| 插件与原生 Rust 模块 | [docs/guides/plugins-and-rust.md](docs/guides/plugins-and-rust.md) |
| DevTools 与性能剖析 | [docs/guides/devtools-and-profiling.md](docs/guides/devtools-and-profiling.md) |
| 平台目标（macOS / iOS / Android / 实验性 OHOS） | [docs/guides/platforms.md](docs/guides/platforms.md) |
| iOS 构建与 UIKit 嵌入 | [crates/embedder/ios/README.md](crates/embedder/ios/README.md) |
| 架构总览与 5 模块导出面 | [docs/architecture/overview.md](docs/architecture/overview.md) |
| 光栅渲染管线与宿主调度 | [docs/architecture/rendering-pipeline.md](docs/architecture/rendering-pipeline.md) |
| 动画架构（`impasto/motion`） | [docs/architecture/animation-architecture.md](docs/architecture/animation-architecture.md) |
| 原生编译与测试工具链 | [docs/architecture/toolchain.md](docs/architecture/toolchain.md) |
| 统一网络与 TLS 栈（`rustls`） | [docs/architecture/network-tls-stack.md](docs/architecture/network-tls-stack.md) |
| 模块边界与反回归护栏 | [docs/architecture/entropy-reduction.md](docs/architecture/entropy-reduction.md) |

## 参与贡献与许可证

- 请阅读 [CONTRIBUTING.md](CONTRIBUTING.md) 了解本地门禁（`just check`）、依赖隔离检查（`just boundaries`）、TLA+ Vsync 验证（`just vsync-check`）和 Rust Lint 规范。
- 行为准则：[CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md) · 安全漏洞反馈：[SECURITY.md](SECURITY.md)。
- 产品代码基于 [Apache-2.0](LICENSE) 开源（第三方声明见 [NOTICE](NOTICE)）。
