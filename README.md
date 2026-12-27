# [![Impasto · Write in TSX, render with Rust](docs/assets/impasto-home.png)](examples/gallery/src/pages/stocks.tsx)

<div align="center">

[![CI](https://github.com/peterich-rs/Impasto/actions/workflows/check.yml/badge.svg)](https://github.com/peterich-rs/Impasto/actions/workflows/check.yml)
[![License: Apache-2.0](https://img.shields.io/badge/License-Apache--2.0-blue.svg)](LICENSE)
![Platforms](https://img.shields.io/badge/Platforms-macOS%2013%2B%20%C2%B7%20iOS%2015%2B%20%C2%B7%20Android%20API%2026%2B-informational)

English | [简体中文](README.zh-CN.md)

</div>

Build interfaces for macOS, iOS, and Android in TSX. Impasto runs your code in QuickJS. The Rust engine uses Taffy for layout and Skia for text shaping and GPU rendering.

## Impasto Studio

[![A vermilion loop, a fluted blue sphere and an iridescent orchid ribbon rendered in Impasto](docs/assets/studio.webp)](docs/assets/studio.mp4)

[Watch the 16-second Metal recording](docs/assets/studio.mp4) · [TSX controls](examples/showcase/src/studio/app.tsx) · [SkSL shader](examples/showcase/src/studio/material.sksl)

Run `just studio` from the repository root on macOS. Pick a swatch, drag the sculpture to see the reflections change, then press **Play** to resume the transitions.

> **Status:** Impasto is pre-1.0 and under active development. APIs and crate internals are evolving alongside the examples and test suites.

## A first TSX component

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

## Key Capabilities

- **Native layout and styling.** Taffy resolves flexbox and grid layout. The Rust style engine applies Tailwind v4 utilities, theme tokens, and interaction states. [Styling and theming](docs/guides/styling-and-theming.md)
- **Dedicated raster & scroll compositor**: Skia Ganesh rendering (`Metal` / `Vulkan` / `GLES`), `SkParagraph` typography, SkSL `RuntimeEffect` shaders, and display-rate scroll sampling ([Scrolling & Gestures](docs/guides/scrolling-and-gestures.md), [Rendering Pipeline](docs/architecture/rendering-pipeline.md)). [JS stall experiment](examples/bench/README.md#motion-lab)
- **Native Rust modules & plugins**: `#[impasto::module]` / `#[impasto::export]` SDK with `PluginContext` host primitives, Android Gradle & permission pruning, and Apple SwiftPM integration ([Plugins & Rust](docs/guides/plugins-and-rust.md)).
- **Native Rust toolchain (no Node.js required)**: Oxc TSX lowering, Rolldown linking, IQJS bytecode with route chunk splitting, pinned TypeScript 7 checking, in-memory live reload, and headless `impasto test` ([Toolchain](docs/architecture/toolchain.md)).
- **Out-of-process DevTools & Perfetto profiling**: Standalone macOS desktop workbench and browser client with bounded telemetry rings and GPU timestamp capture ([DevTools & Profiling](docs/guides/devtools-and-profiling.md)).
- **Built-in capability packages**: First-party plugins for HTTP, WebSocket, SQLite, camera, permissions, file system, storage, biometrics, geolocation, notifications, locale services under [`packages/`](packages).

## Quick Start

### Prerequisites

- **Rust**: stable toolchain ([`rust-toolchain.toml`](rust-toolchain.toml))
- **[just](https://github.com/casey/just)** and **Python 3**
- **Linux**: `libfontconfig-dev` and `mesa-vulkan-drivers` (for headless GPU tests)
- **macOS / iOS**: Xcode and Apple Rust targets (`aarch64-apple-ios`, `aarch64-apple-ios-sim`, `x86_64-apple-ios`)
- **Android**: JDK 17, Android SDK 35, NDK `28.2.13676358`, and targets `aarch64-linux-android`, `x86_64-linux-android`

### Run the Examples

<p align="center">
  <img src="docs/assets/gallery.png" alt="Impasto Gallery market watchlist and interactive chart example" /><br />
  <sub><b>Gallery</b> — Virtualized lists, Canvas charts, and routing (<code>just host</code>)</sub>
</p>

```sh
just studio                                  # Interactive material studies (macOS)
just host                                    # macOS desktop window (Gallery example)
just android                                 # Build Android debug APK
just ios-sim-test --debug --udid <UDID>      # Build, boot, and verify first frame on iOS Simulator
just test-ts                                 # Run framework TSX tests in headless QuickJS
```

### Create a New App

```sh
cargo install --path crates/cli --locked
impasto create my-app
cd my-app

impasto doctor                               # Check local SDKs and toolchains
impasto run                                  # Launch macOS debug session with live reload
impasto run -d android                       # Launch on Android device/emulator
impasto analyze --all-targets --deny-warnings
impasto test                                 # Run *.test.ts(x) in headless QuickJS
impasto build macos                          # Or: apk, appbundle, aar, ios, ios-xcframework
```

See the [Getting Started Guide](docs/guides/getting-started.md) and [Examples Index](examples/README.md) for the complete CLI reference.

## Architecture

```text
Language Layer:  impasto-javascript (TSX bundler · QuickJS runtime · reactive graph · session)
                       │
Framework API:   impasto + impasto-macros (unified framework facade · plugin SDK · app hosts)
                       │
Core Engine:     impasto-engine (tree · style · shader · motion · Skia raster · frame host)
                       │
Platform Shell:  impasto-embedder (OS shells: macOS / iOS / Android · Vsync · ABI · plugin primitives)
```

| Directory | Contents |
|---|---|
| `crates/javascript` (`impasto-javascript`) | QuickJS runtime, IQJS compiler, Web standard subset, reactive graph, UI session adapter, and optional Oxc/Rolldown TSX bundler (`bundler` / `bundler-wasm`) |
| `crates/impasto`, `crates/impasto-macros` | Unified public framework API, native Rust plugin SDK, `#[impasto::module]` / `#[impasto::export]` macros, and `impasto::app` host entrypoints |
| `crates/engine` (`impasto-engine`) | UI tree, Tailwind v4 & inline styles, SkSL shader reflection, motion, Taffy layout, diagnostics/DevTools protocol, optional Skia Ganesh/`SkParagraph` rasterizer, and frame-scheduling host |
| `crates/embedder` (`impasto-embedder`) | Bottom-most platform abstraction layer: cross-language ABI, plugin primitives, Vsync/task runners, dev protocol, and macOS / iOS / Android native shells |
| `crates/cli` (`impasto-cli`) | Host CLI driver (`impasto` / `cargo-impasto`), headless test runner (`impasto:test`), and ICU4X locale datagen |
| `crates/dev-host` (`impasto-dev-host`, internal) | Workspace preview host (`macos`) and bundled-plugin development runner (`impasto-dev`) |
| `packages/` | `@impasto/devtools` and platform capability plugins |
| `examples/` | `showcase`, `bench`, `gallery`, `devtools-desktop`, `native-order`, `native-camera`, `media-webview-acceptance` |

## Documentation

| Topic | Document |
|---|---|
| Getting Started & CLI | [docs/guides/getting-started.md](docs/guides/getting-started.md) |
| Styling and theming | [docs/guides/styling-and-theming.md](docs/guides/styling-and-theming.md) |
| Scrolling & Gestures | [docs/guides/scrolling-and-gestures.md](docs/guides/scrolling-and-gestures.md) |
| Plugins & Native Rust Modules | [docs/guides/plugins-and-rust.md](docs/guides/plugins-and-rust.md) |
| DevTools & Profiling | [docs/guides/devtools-and-profiling.md](docs/guides/devtools-and-profiling.md) |
| Platform Targets (macOS / iOS / Android) | [docs/guides/platforms.md](docs/guides/platforms.md) |
| iOS Build & UIKit Embedding | [crates/embedder/ios/README.md](crates/embedder/ios/README.md) |
| Architecture, Boundaries & Threading | [docs/architecture/overview.md](docs/architecture/overview.md) |
| Rendering Pipeline & Host Scheduling | [docs/architecture/rendering-pipeline.md](docs/architecture/rendering-pipeline.md) |
| Native Compiler & Test Toolchain | [docs/architecture/toolchain.md](docs/architecture/toolchain.md) |

## Contributing & License

- Read [CONTRIBUTING.md](CONTRIBUTING.md) for local checks (`just check`), dependency boundaries (`just boundaries`), and Rust lint rules.
- Community guidelines: [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md) · Security disclosures: [SECURITY.md](SECURITY.md).
- Licensed under [Apache-2.0](LICENSE) (see [NOTICE](NOTICE) for third-party attributions).
