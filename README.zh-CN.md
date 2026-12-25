# [![Impasto 首页 · 用 TSX 写界面，让 Rust 来画](docs/assets/impasto-home.png)](examples/gallery/src/pages/stocks.tsx)

<div align="center">

[![CI](https://github.com/peterich-rs/Impasto/actions/workflows/check.yml/badge.svg)](https://github.com/peterich-rs/Impasto/actions/workflows/check.yml)
[![License: Apache-2.0](https://img.shields.io/badge/License-Apache--2.0-blue.svg)](LICENSE)
![Platforms](https://img.shields.io/badge/Platforms-macOS%2013%2B%20%C2%B7%20iOS%2015%2B%20%C2%B7%20Android%20API%2026%2B-informational)

[English](README.md) | 简体中文

</div>

用 TSX 为 macOS、iOS 和 Android 写界面。Impasto 在 QuickJS 中运行业务代码，Rust 引擎用 Taffy 计算布局，Skia 负责文字排版和 GPU 绘制。

## Impasto Studio

[![朱红扭环、群青螺旋球和兰紫绸带的实时着色效果](docs/assets/studio.webp)](docs/assets/studio.mp4)

[看 16 秒 Metal 录屏](docs/assets/studio.mp4) · [TSX 交互](examples/showcase/src/studio/app.tsx) · [SkSL 着色器](examples/showcase/src/studio/material.sksl)

在 macOS 上从仓库根目录运行 `just studio`。点色块切换材质，拖动雕塑查看不同角度的反光，点 **Play** 继续自动变形。

> **当前状态：** Impasto 处于 1.0 之前的活跃开发阶段，接口与内部 crate 仍在随示例与测试套件持续演进。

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

- **原生布局与样式**：Taffy Flex/Grid 布局、Tailwind v4 工具类、主题令牌及交互状态。参见[样式与主题](docs/guides/styling-and-theming.md)。
- **独立光栅与滚动合成线程**：Skia Ganesh 渲染（`Metal` / `Vulkan` / `GLES`）、`SkParagraph` 文字排版、SkSL `RuntimeEffect` 着色器与按显示刷新率采样的合成滚动（[Scrolling & Gestures](docs/guides/scrolling-and-gestures.md)、[Rendering Pipeline](docs/architecture/rendering-pipeline.md)）。 [JS 阻塞对照实验](examples/bench/README.md#motion-lab)
- **Rust 原生模块与插件**：`#[impasto::module]` / `#[impasto::export]` SDK 与 `PluginContext` 宿主原语，支持 Android Gradle 权限收敛与 Apple SwiftPM 集成（[Plugins & Rust](docs/guides/plugins-and-rust.md)）。
- **原生 Rust 编译工具链（无需 Node.js）**：Oxc JSX 降级、Rolldown 链接、支持路由分包的 IQJS 字节码、固定版本 TypeScript 7 检查、内存增量热重载与无头 `impasto test`（[Toolchain](docs/architecture/toolchain.md)）。
- **进程外 DevTools 与 Perfetto 剖析**：独立 macOS 桌面工作台与浏览器客户端，配合有界遥测环与 GPU 时间戳采样（[DevTools & Profiling](docs/guides/devtools-and-profiling.md)）。
- **内置平台能力包**：[`packages/`](packages) 提供 HTTP、WebSocket、SQLite、相机、权限、文件系统、存储、生物识别、定位、通知、本地化等官方包。

## 快速开始

### 环境要求

- **Rust**：stable 工具链（见 [`rust-toolchain.toml`](rust-toolchain.toml)）
- **[just](https://github.com/casey/just)** 与 **Python 3**
- **Linux**：`libfontconfig-dev` 与 `mesa-vulkan-drivers`（用于无头 GPU 测试）
- **macOS / iOS**：Xcode 及对应 Apple Rust target（`aarch64-apple-ios`、`aarch64-apple-ios-sim`、`x86_64-apple-ios`）
- **Android**：JDK 17、Android SDK 35、NDK `28.2.13676358` 及 `aarch64-linux-android`、`x86_64-linux-android` target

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

```text
Impasto TSX ─▶ Oxc + Rolldown (crates/bundler) ─▶ QuickJS (crates/javascript)
                                                          │ javascript::host
Embedder (macOS / iOS / Android) ◀─ Skia (crates/raster) ◀─ Engine (crates/engine)
```

| 目录 | 职责 |
|---|---|
| `crates/engine` | UI 树、状态样式、命中测试、手势、Taffy 布局与 `LayerTree` 录制 |
| `crates/style`, `crates/reactive` | Tailwind v4 与内联样式解析、主题令牌与响应式依赖图 |
| `crates/raster`, `crates/shader` | Skia Ganesh 与 `SkParagraph` 文本/2D 渲染、SkSL 校验与 uniform 反射 |
| `crates/javascript` | 独立 QuickJS 运行时、IQJS 字节码编译器、Web 标准子集与纯 `std` `javascript::host` |
| `crates/embedder/{common,macos,ios,android,bundled}` | 任务队列、帧调度、平台窗口、vsync、IME、无障碍与插件宿主 |
| `crates/impasto`, `crates/impasto-macros` | 插件 SDK 与 `#[impasto::module]` / `#[impasto::export]` 过程宏 |
| `crates/cli`, `crates/bundler`, `crates/testing` | CLI 驱动、Oxc/Rolldown 编译链与无头测试运行器 |
| `crates/dev-protocol`, `crates/devtools-*` | 热更新协议、DevTools RPC 协议与符号还原侧车 |
| `packages/` | `@impasto/devtools` 及平台能力包 |
| `examples/` | `showcase`, `bench`, `gallery`, `devtools-desktop`, `native-order`, `native-camera`, `media-webview-acceptance` |

## 文档导航

（技术文档统一使用英文维护，避免双语漂移。）

| 主题 | 文档 |
|---|---|
| 快速上手与 CLI | [docs/guides/getting-started.md](docs/guides/getting-started.md) |
| 样式与主题 | [docs/guides/styling-and-theming.md](docs/guides/styling-and-theming.md) |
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
