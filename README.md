<div align="center">

<img src="crates/embedder/macos/assets/logo.png" alt="Impasto logo" width="72" />

# Impasto

**Cross-platform UI framework powered by Rust, Solid 2.0, QuickJS, and wgpu**

[![CI](https://github.com/peterich-rs/Impasto/actions/workflows/check.yml/badge.svg)](https://github.com/peterich-rs/Impasto/actions/workflows/check.yml)
[![License: Apache-2.0](https://img.shields.io/badge/License-Apache--2.0-blue.svg)](LICENSE)
![Platforms](https://img.shields.io/badge/Platforms-macOS%2013%2B%20%C2%B7%20iOS%2015%2B%20%C2%B7%20Android%20API%2024%2B-informational)

English | [简体中文](README.zh-CN.md)

</div>

Impasto runs Solid 2.0 TSX applications inside an embedded QuickJS runtime backed by a Rust UI engine (`engine`), Taffy layout, Parley/Swash text shaping, and a wgpu renderer (`raster`). It targets native surfaces on **macOS 13+** (Metal), **iOS 15+** (UIKit / Metal), and **Android API 24+** (GLES / Vulkan).

> **Status:** Impasto is pre-1.0 and under active development. APIs and crate internals are evolving alongside the examples and test suites.

<table>
  <tr>
    <td align="center" width="50%">
      <img src="docs/assets/gallery-solid.png" alt="Impasto Gallery market watchlist and interactive chart example" /><br />
      <sub><b>Gallery</b> — Virtualized lists, Canvas charts, and routing (<code>just host</code>)</sub>
    </td>
    <td align="center" width="50%">
      <img src="docs/assets/workflow-studio.png" alt="Impasto Workflow Studio node-graph canvas example" /><br />
      <sub><b>Workflow Studio</b> — Interactive node graph and GPU canvas (<code>just studio-host</code>)</sub>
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

## Key Capabilities

- **Native layout, styling, and primitives**: Taffy flexbox/grid layout, engine-evaluated interactive states (`_hover`, `_selected`, `_groupSelected`), compile-time theme tokens, and unstyled `@impasto/solid-ui/primitives` ([Styling & Theming](docs/guides/styling-and-theming.md)).
- **Dedicated raster & scroll compositor**: 4-stage wgpu rendering pipeline (`Prepare`, `Collect`, `Encode`, `Present`) with Swash bitmap glyph atlases and display-rate scroll sampling ([Scrolling & Gestures](docs/guides/scrolling-and-gestures.md), [Rendering Pipeline](docs/architecture/rendering-pipeline.md)).
- **Native Rust modules & plugins**: `#[impasto::module]` / `#[impasto::export]` SDK with `PluginContext` host primitives, Android Gradle & permission pruning, and Apple SwiftPM integration ([Plugins & Rust](docs/guides/plugins-and-rust.md)).
- **Native Rust toolchain (no Node.js required)**: Oxc TSX lowering, Rolldown linking, IQJS bytecode with route chunk splitting, pinned TypeScript 7 checking, in-memory live reload, and headless `impasto test` ([Toolchain](docs/architecture/toolchain.md)).
- **Out-of-process DevTools & Perfetto profiling**: Standalone macOS desktop workbench and browser client with bounded telemetry rings and GPU timestamp capture ([DevTools & Profiling](docs/guides/devtools-and-profiling.md)).
- **Built-in capability packages**: First-party plugins for HTTP, WebSocket, SQLite, camera, permissions, file system, storage, biometrics, geolocation, notifications, i18n, and routing under [`packages/`](packages).

## Quick Start

### Prerequisites

- **Rust**: stable toolchain ([`rust-toolchain.toml`](rust-toolchain.toml))
- **[just](https://github.com/casey/just)** and **Python 3**
- **Linux**: `libfontconfig-dev` and `mesa-vulkan-drivers` (for headless GPU tests)
- **macOS / iOS**: Xcode and Apple Rust targets (`aarch64-apple-ios`, `aarch64-apple-ios-sim`, `x86_64-apple-ios`)
- **Android**: JDK 17, Android SDK 35, NDK `28.2.13676358`, and targets `aarch64-linux-android`, `x86_64-linux-android`

### Run the Examples

```sh
just host                                    # macOS desktop window (Gallery example)
just studio-host                             # macOS desktop window (Workflow Studio example)
just android                                 # Build Android debug APK
just ios-sim-test --debug --udid <UDID>      # Build, boot, and verify first frame on iOS Simulator
just solid                                   # Run framework TSX tests in headless QuickJS
```

### Create a New App

```sh
cargo run -p cli -- create my-app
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
Solid 2.0 TSX ─▶ Oxc + Rolldown (crates/bundler) ─▶ QuickJS (crates/javascript)
                                                          │ javascript::host
Embedder (macOS / iOS / Android) ◀─ wgpu + Parley (crates/raster) ◀─ Engine (crates/engine)
```

| Directory | Contents |
|---|---|
| `crates/engine` | UI tree, state-aware styles, hit testing, gestures, Taffy layout, `LayerTree` recording |
| `crates/raster`, `crates/shader` | Parley/Swash glyph preparation, Lyon Canvas meshes, WGSL validation, wgpu renderer |
| `crates/javascript` | Standalone QuickJS runtime, IQJS compiler, Web standard subset, pure-`std` `javascript::host` |
| `crates/embedder/{common,macos,ios,android,bundled}` | Task runners, frame scheduling, platform windows, vsync, IME, accessibility, plugin hosting |
| `crates/impasto`, `crates/impasto-macros` | Plugin SDK and `#[impasto::module]` / `#[impasto::export]` procedural macros |
| `crates/cli`, `crates/bundler`, `crates/testing` | Host CLI driver, Oxc/Rolldown compiler, and headless test runner |
| `crates/dev-protocol`, `crates/devtools-*` | Live-reload session protocol, DevTools RPC protocol, and symbolication sidecars |
| `packages/` | `@impasto/solid-renderer`, `@impasto/reactive`, `@impasto/solid-ui`, `@impasto/solid-router`, `@impasto/devtools`, and platform capability plugins |
| `examples/` | `gallery-solid`, `workflow-studio`, `devtools-desktop`, `native-order`, `native-camera`, `android-acceptance` |

## Documentation

| Topic | Document |
|---|---|
| Getting Started & CLI | [docs/guides/getting-started.md](docs/guides/getting-started.md) |
| Styling, Primitives, Tokens & i18n | [docs/guides/styling-and-theming.md](docs/guides/styling-and-theming.md) |
| Native Style Utilities (generated) | [docs/style-utilities.gen.md](docs/style-utilities.gen.md) |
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
