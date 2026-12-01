<div align="center">

<img src="crates/embedder/macos/assets/logo.png" alt="Impasto logo" width="72" />

# Impasto

**基于 Rust、Solid 2.0、QuickJS 与 wgpu 的跨平台 UI 框架**

[![CI](https://github.com/peterich-rs/Impasto/actions/workflows/check.yml/badge.svg)](https://github.com/peterich-rs/Impasto/actions/workflows/check.yml)
[![License: Apache-2.0](https://img.shields.io/badge/License-Apache--2.0-blue.svg)](LICENSE)
![Platforms](https://img.shields.io/badge/Platforms-macOS%2013%2B%20%C2%B7%20iOS%2015%2B%20%C2%B7%20Android%20API%2024%2B-informational)

[English](README.md) | 简体中文

</div>

Impasto 在内置 QuickJS 运行时中执行 Solid 2.0 TSX 应用，由 Rust 引擎（`engine`）负责 UI 树、Taffy 布局与层树录制，Parley / Swash 负责文字排版与字形准备，并通过 wgpu（`raster`）渲染到 **macOS 13+**（Metal）、**iOS 15+**（UIKit / Metal）和 **Android API 24+**（GLES / Vulkan）原生表面。

> **当前状态：** Impasto 处于 1.0 之前的活跃开发阶段，接口与内部 crate 仍在随示例与测试套件持续演进。

<table>
  <tr>
    <td align="center" width="50%">
      <img src="docs/assets/gallery-solid.png" alt="Impasto Gallery 行情自选与交互图表示例" /><br />
      <sub><b>Gallery</b> — 虚拟列表、Canvas 图表与路由（<code>just host</code>）</sub>
    </td>
    <td align="center" width="50%">
      <img src="docs/assets/workflow-studio.png" alt="Impasto Workflow Studio 节点画布示例" /><br />
      <sub><b>Workflow Studio</b> — 交互式节点图与 GPU 画布（<code>just studio-host</code>）</sub>
    </td>
  </tr>
</table>

```tsx
import { createSignal } from "solid-js";
import { boot } from "@impasto/solid-renderer";
import { Button, Column, Text } from "@impasto/solid-ui";

function Main() {
  const [count, setCount] = createSignal(0);

  return (
    <Column style={{ width: "100%", height: "100%", padding: 24, gap: 12 }}>
      <Text style={{ fontSize: 20 }}>Count: {count()}</Text>
      <Button label="+1" variant="primary" onClick={() => setCount((n) => n + 1)} />
    </Column>
  );
}

boot(Main);
```

## 核心特性

- **原生布局、样式与无皮肤原语**：基于 Taffy 的 Flex/Grid 布局、由引擎求值的交互状态（`_hover`、`_selected`、`_groupSelected`）、编译期主题 Token 与 `@impasto/solid-ui/primitives`（[Styling & Theming](docs/guides/styling-and-theming.md)）。
- **独立光栅与滚动合成线程**：4 阶段 wgpu 渲染管线（`Prepare`、`Collect`、`Encode`、`Present`）、Swash 位图字形图集与按显示刷新率采样的合成滚动（[Scrolling & Gestures](docs/guides/scrolling-and-gestures.md)、[Rendering Pipeline](docs/architecture/rendering-pipeline.md)）。
- **Rust 原生模块与插件**：`#[impasto::module]` / `#[impasto::export]` SDK 与 `PluginContext` 宿主原语，支持 Android Gradle 权限收敛与 Apple SwiftPM 集成（[Plugins & Rust](docs/guides/plugins-and-rust.md)）。
- **原生 Rust 编译工具链（无需 Node.js）**：Oxc JSX 降级、Rolldown 链接、支持路由分包的 IQJS 字节码、固定版本 TypeScript 7 检查、内存增量热重载与无头 `impasto test`（[Toolchain](docs/architecture/toolchain.md)）。
- **进程外 DevTools 与 Perfetto 剖析**：独立 macOS 桌面工作台与浏览器客户端，配合有界遥测环与 GPU 时间戳采样（[DevTools & Profiling](docs/guides/devtools-and-profiling.md)）。
- **内置平台能力包**：[`packages/`](packages) 提供 HTTP、WebSocket、SQLite、相机、权限、文件系统、存储、生物识别、定位、通知、i18n 与路由等官方包。

## 快速开始

### 环境要求

- **Rust**：stable 工具链（见 [`rust-toolchain.toml`](rust-toolchain.toml)）
- **[just](https://github.com/casey/just)** 与 **Python 3**
- **Linux**：`libfontconfig-dev` 与 `mesa-vulkan-drivers`（用于无头 GPU 测试）
- **macOS / iOS**：Xcode 及对应 Apple Rust target（`aarch64-apple-ios`、`aarch64-apple-ios-sim`、`x86_64-apple-ios`）
- **Android**：JDK 17、Android SDK 35、NDK `28.2.13676358` 及 `aarch64-linux-android`、`x86_64-linux-android` target

### 运行内置示例

```sh
just host                                    # macOS 桌面窗口（Gallery 示例）
just studio-host                             # macOS 桌面窗口（Workflow Studio 示例）
just android                                 # 构建 Android 调试 APK
just ios-sim-test --debug --udid <UDID>      # 构建并在 iOS 模拟器校验首帧
just solid                                   # 在无头 QuickJS 中运行框架包 TSX 测试
```

### 创建并运行应用

```sh
cargo run -p cli -- create my-app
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

```text
Solid 2.0 TSX ─▶ Oxc + Rolldown (crates/bundler) ─▶ QuickJS (crates/javascript)
                                                          │ javascript::host
Embedder (macOS / iOS / Android) ◀─ wgpu + Parley (crates/raster) ◀─ Engine (crates/engine)
```

| 目录 | 职责 |
|---|---|
| `crates/engine` | UI 树、状态样式、命中测试、手势、Taffy 布局与 `LayerTree` 录制 |
| `crates/raster`, `crates/shader` | Parley/Swash 字形准备、Lyon Canvas 网格、WGSL 校验与 wgpu 渲染 |
| `crates/javascript` | 独立 QuickJS 运行时、IQJS 字节码编译器、Web 标准子集与纯 `std` `javascript::host` |
| `crates/embedder/{common,macos,ios,android,bundled}` | 任务队列、帧调度、平台窗口、vsync、IME、无障碍与插件宿主 |
| `crates/impasto`, `crates/impasto-macros` | 插件 SDK 与 `#[impasto::module]` / `#[impasto::export]` 过程宏 |
| `crates/cli`, `crates/bundler`, `crates/testing` | CLI 驱动、Oxc/Rolldown 编译链与无头测试运行器 |
| `crates/dev-protocol`, `crates/devtools-*` | 热更新协议、DevTools RPC 协议与符号还原侧车 |
| `packages/` | `@impasto/solid-renderer`、`@impasto/reactive`、`@impasto/solid-ui`、`@impasto/solid-router`、`@impasto/devtools` 及平台能力包 |
| `examples/` | `gallery-solid`、`workflow-studio`、`devtools-desktop`、`native-order`、`native-camera`、`android-acceptance` |

## 文档导航

（技术文档统一使用英文维护，避免双语漂移。）

| 主题 | 文档 |
|---|---|
| 快速上手与 CLI | [docs/guides/getting-started.md](docs/guides/getting-started.md) |
| 样式、原语、Theme Token 与 i18n | [docs/guides/styling-and-theming.md](docs/guides/styling-and-theming.md) |
| 原生样式属性与工具类（自动生成） | [docs/style-utilities.gen.md](docs/style-utilities.gen.md) |
| 滚动与手势合成 | [docs/guides/scrolling-and-gestures.md](docs/guides/scrolling-and-gestures.md) |
| 插件与原生 Rust 模块 | [docs/guides/plugins-and-rust.md](docs/guides/plugins-and-rust.md) |
| DevTools 与性能剖析 | [docs/guides/devtools-and-profiling.md](docs/guides/devtools-and-profiling.md) |
| 平台目标（macOS / iOS / Android） | [docs/guides/platforms.md](docs/guides/platforms.md) |
| iOS 构建与 UIKit 嵌入 | [crates/embedder/ios/README.md](crates/embedder/ios/README.md) |
| 架构总览、依赖边界与线程模型 | [docs/architecture/overview.md](docs/architecture/overview.md) |
| 光栅渲染管线与宿主调度 | [docs/architecture/rendering-pipeline.md](docs/architecture/rendering-pipeline.md) |
| 原生编译与测试工具链 | [docs/architecture/toolchain.md](docs/architecture/toolchain.md) |

## 参与贡献与许可证

- 请阅读 [CONTRIBUTING.md](CONTRIBUTING.md) 了解本地门禁（`just check`）、依赖隔离检查（`just boundaries`）和 Rust Lint 规范。
- 行为准则：[CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md) · 安全漏洞反馈：[SECURITY.md](SECURITY.md)。
- 产品代码基于 [Apache-2.0](LICENSE) 开源（第三方声明见 [NOTICE](NOTICE)）。
