# [![Impasto · Write in TSX, render with Rust](docs/assets/impasto-home.png)](examples/gallery/src/pages/stocks.tsx)

<div align="center">

[![CI](https://github.com/peterich-rs/Impasto/actions/workflows/check.yml/badge.svg)](https://github.com/peterich-rs/Impasto/actions/workflows/check.yml)
[![License: Apache-2.0](https://img.shields.io/badge/License-Apache--2.0-blue.svg)](LICENSE)
![Platforms](https://img.shields.io/badge/Platforms-macOS%2013%2B%20%C2%B7%20iOS%2015%2B%20%C2%B7%20Android%20API%2026%2B%20%C2%B7%20OHOS%20(experimental)-informational)

English | [简体中文](README.zh-CN.md)

</div>

Build native interfaces for macOS, iOS, and Android (plus experimental HarmonyOS / OpenHarmony 6.1.1) in TSX. Impasto runs your code in QuickJS over a Rust engine using a fine-grained reactive graph, Taffy layout, and Skia Graphite/Ganesh GPU rendering.

## Impasto Studio

[![A vermilion loop, a fluted blue sphere and an iridescent orchid ribbon rendered in Impasto](docs/assets/studio.webp)](docs/assets/studio.mp4)

[Watch the 16-second Metal recording](docs/assets/studio.mp4) · [TSX controls](examples/showcase/src/studio/app.tsx) · [SkSL shader](examples/showcase/src/studio/material.sksl)

Run `just studio` from the repository root on macOS. Pick a swatch, drag the sculpture to see the reflections change, then press **Play** to resume the transitions.

> **Status (pre-1.0):** Impasto is under active development. The v0.1.0 supported scope covers **Android (API 26+)**, **iOS (`ImpastoViewController`, iOS 15+)**, and **macOS (single-window default template, macOS 13+)** on the unified 4-object runtime. **HarmonyOS / OpenHarmony 6.1.1 (`ohos`)**, cross-window script migration, standalone embedded views, and unverified GPU/plugin paths are marked **experimental**.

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

- **5 focused native JS modules**: `"impasto"` (core UI, reactivity, layout, input, 38 `SemanticsRole` values, `focusScope`/`tabOrder`), `"impasto/motion"` (native `MotionGraph`/`MotionTimeline`), `"impasto/canvas"` (`Path2D`, offscreen canvas, SkSL shaders), `"impasto/debug"`, and internal `"impasto:rt"` ([Architecture Overview](docs/architecture/overview.md)).
- **Native layout and styling**: Taffy resolves flexbox and grid layout. The Rust style engine applies Tailwind v4 utilities, incremental theme tokens, RTL detection, and interaction states ([Styling and theming](docs/guides/styling-and-theming.md)).
- **Dedicated raster & scroll compositor**: Skia Graphite & Ganesh rendering (`Metal` / `Vulkan` / `GLES`), `SkParagraph` typography, SkSL `RuntimeEffect` shaders, synchronous input-to-vsync arming, and TLA+-verified off-thread `CompositorMode` scrolling/animation ([Scrolling & Gestures](docs/guides/scrolling-and-gestures.md), [Rendering Pipeline](docs/architecture/rendering-pipeline.md), [Animation Architecture](docs/architecture/animation-architecture.md)). [JS stall experiment](examples/bench/README.md#motion-lab)
- **Unified 4-object runtime & Rust plugin SDK**: `RuntimeCore` / `WindowCore` / `SurfaceCore` / `ScriptCore` with `#[impasto::module]` / `#[impasto::export]` macros, `PluginContext` primitives, Android Gradle & permission pruning, Apple SwiftPM integration, and unified `rustls + aws-lc-rs + webpki-roots` TLS ([Plugins & Rust](docs/guides/plugins-and-rust.md), [Network & TLS Stack](docs/architecture/network-tls-stack.md)).
- **Native Rust toolchain (no Node.js required)**: Oxc TSX lowering, Rolldown linking, IQJS bytecode with route chunk splitting, pinned TypeScript 7 checking, in-memory live reload, and headless/GPU `impasto test` ([Toolchain](docs/architecture/toolchain.md)).
- **Standalone DevTools & Perfetto profiling**: Independent macOS `Impasto DevTools.app` workbench (`examples/devtools-desktop`) with multi-window DevTools v2 routing, bounded telemetry rings, and GPU timestamp capture ([DevTools & Profiling](docs/guides/devtools-and-profiling.md)).
- **Independent capability packages**: First-party packages under [`packages/`](packages) (HTTP, WebSocket, SQLite, camera, permissions, file system, storage, biometrics, geolocation, notifications, locale, `@impasto/glisse`, `@impasto/sakuga`) are standalone packages—not bundled into the Framework SDK—and declared explicitly via `{ path = "..." }` or `{ git = "...", tag = "..." }`.

## Quick Start

### Prerequisites

- **Rust**: stable toolchain **1.97+** (`rust-version = "1.97"`, [`rust-toolchain.toml`](rust-toolchain.toml))
- **[just](https://github.com/casey/just)** and **Python 3**
- **Linux**: `libfontconfig-dev` and `mesa-vulkan-drivers` (for headless GPU tests)
- **macOS / iOS**: Xcode and Apple Rust targets (`aarch64-apple-ios`, `aarch64-apple-ios-sim`, `x86_64-apple-ios`)
- **Android**: JDK 17, Android SDK 35, NDK `28.2.13676358`, and targets `aarch64-linux-android`, `x86_64-linux-android`
- **HarmonyOS / OpenHarmony (experimental)**: OpenHarmony 6.1.1-LTS SDK / DevEco Studio and `aarch64-unknown-linux-ohos` ([Platform Targets](docs/guides/platforms.md))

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

The standalone Framework SDK packages **only the 6 core crates** (`impasto-embedder`, `impasto-engine`, `impasto-macros`, `impasto`, `impasto-javascript`, `impasto-cli`).

```text
Language Layer:  impasto-javascript (TSX bundler · QuickJS runtime · reactive graph · 5 native JS modules)
                       │
Framework API:   impasto + impasto-macros (unified framework facade · plugin SDK · app hosts)
                       │
Core Engine:     impasto-engine (tree · style · shader · motion · Skia Graphite/Ganesh · 4-object host)
                       │
Platform Shell:  impasto-embedder (OS shells: macOS / iOS / Android / experimental OHOS · Vsync · ABI · TLS)
```

| Directory | Contents |
|---|---|
| `crates/javascript` (`impasto-javascript`) | QuickJS runtime, IQJS compiler, Web standard subset, Rust-backed reactive graph, 5-module UI session adapter (`api.rs`), and optional Oxc/Rolldown TSX bundler (`bundler` / `bundler-wasm`) |
| `crates/impasto`, `crates/impasto-macros` | Unified public framework API, native Rust plugin SDK, `#[impasto::module]` / `#[impasto::export]` macros, and `impasto::app` host entrypoints |
| `crates/engine` (`impasto-engine`) | UI tree, Tailwind v4 & inline styles, SkSL shader reflection, native motion, Taffy layout, DevTools v2 multi-window diagnostics, optional Skia Graphite/Ganesh & `SkParagraph` rasterizer, and unified 4-object runtime (`RuntimeCore` / `WindowCore` / `SurfaceCore` / `ScriptCore`) |
| `crates/embedder` (`impasto-embedder`) | Bottom-most platform abstraction layer: cross-language ABI, plugin primitives, `WindowDisplayClock`/Vsync, optional `rustls` TLS (`network-tls`), and macOS / iOS / Android / experimental OHOS native shells |
| `crates/cli` (`impasto-cli`) | Host CLI driver (`impasto` / `cargo-impasto`), `assemble` backend, headless/GPU test runner (`impasto:test`), and standalone 6-crate SDK packaging |
| `crates/dev-host` (`impasto-dev-host`, internal) | Workspace-only (`publish = false`) preview host (`macos`) and development runner (`impasto-dev`) |
| `packages/` | Independent first-party packages (`@impasto/devtools`, `@impasto/glisse`, `@impasto/sakuga`, and platform capability plugins; declared via `{ path }` or `{ git, tag }`, not bundled in the SDK) |
| `examples/` | `showcase`, `bench`, `gallery`, `glisse`, `sakuga`, `devtools-desktop`, `native-order`, `native-camera`, `media-webview-acceptance` |

## Documentation

| Topic | Document |
|---|---|
| Getting Started & CLI | [docs/guides/getting-started.md](docs/guides/getting-started.md) |
| Styling and theming | [docs/guides/styling-and-theming.md](docs/guides/styling-and-theming.md) |
| Scrolling & Gestures | [docs/guides/scrolling-and-gestures.md](docs/guides/scrolling-and-gestures.md) |
| Plugins & Native Rust Modules | [docs/guides/plugins-and-rust.md](docs/guides/plugins-and-rust.md) |
| DevTools & Profiling | [docs/guides/devtools-and-profiling.md](docs/guides/devtools-and-profiling.md) |
| Platform Targets (macOS / iOS / Android / experimental OHOS) | [docs/guides/platforms.md](docs/guides/platforms.md) |
| iOS Build & UIKit Embedding | [crates/embedder/ios/README.md](crates/embedder/ios/README.md) |
| Architecture Overview & 5-Module Surface | [docs/architecture/overview.md](docs/architecture/overview.md) |
| Rendering Pipeline & Host Scheduling | [docs/architecture/rendering-pipeline.md](docs/architecture/rendering-pipeline.md) |
| Animation Architecture (`impasto/motion`) | [docs/architecture/animation-architecture.md](docs/architecture/animation-architecture.md) |
| Native Compiler & Test Toolchain | [docs/architecture/toolchain.md](docs/architecture/toolchain.md) |
| Unified Network & TLS Stack (`rustls`) | [docs/architecture/network-tls-stack.md](docs/architecture/network-tls-stack.md) |
| Module Boundaries & Guardrails | [docs/architecture/entropy-reduction.md](docs/architecture/entropy-reduction.md) |

## Contributing & License

- Read [CONTRIBUTING.md](CONTRIBUTING.md) for local checks (`just check`), dependency boundaries (`just boundaries`), TLA+ vsync verification (`just vsync-check`), and Rust lint rules.
- Community guidelines: [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md) · Security disclosures: [SECURITY.md](SECURITY.md).
- Licensed under [Apache-2.0](LICENSE) (see [NOTICE](NOTICE) for third-party attributions).
