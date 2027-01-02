# Architecture Overview

Impasto is a native cross-platform UI framework that runs TypeScript/TSX in QuickJS over a Rust engine for reactive state, styling, Taffy layout, Skia rendering, and native platform embedding.

## v0.1.0 Scope & Experimental Boundaries

- **Supported initial release targets**: Android (API 26+), iOS (`ImpastoViewController` on iOS 15+), and macOS (single-window default template on macOS 13+), all running on the unified 4-object runtime.
- **Experimental / pre-GA**: HarmonyOS NEXT / OpenHarmony 6.1.1 (`ohos`), cross-window live script migration, standalone embedded multi-surface views, and unverified GPU/plugin code paths.

## Four-Layer Core Workspace

The publishable Framework SDK consists strictly of **6 core crates** (`rust-version = "1.97"`). First-party capability packages under `packages/*` are independent packages and are **not** bundled into the Framework SDK.

```text
Language Layer:  impasto-javascript (TSX bundler · QuickJS runtime · reactive graph · UI session)
                       │
Framework API:   impasto + impasto-macros (public framework facade · plugin SDK · app hosts)
                       │
Core Engine:     impasto-engine (tree · style · shader · motion · Skia raster · multi-window host)
                       │
Platform Shell:  impasto-embedder (OS shells: macOS / iOS / Android / experimental OHOS · Vsync · ABI)
```

| Crate | Path | Responsibility |
|---|---|---|
| `impasto-embedder` | [`crates/embedder`](../../crates/embedder) | Cross-language ABI, `PluginContext` primitives, OS Vsync & `WindowDisplayClock`, optional unified TLS (`network-tls` / `network-openwire-tls`), and platform shells |
| `impasto-engine` | [`crates/engine`](../../crates/engine) | UI tree, Tailwind v4 & inline styles, SkSL shader reflection, native `MotionGraph`/`MotionTimeline`, Taffy layout, Skia Graphite/Ganesh & `SkParagraph` rasterizer, DevTools v2 diagnostics, and the 4-object host runtime |
| `impasto`, `impasto-macros` | [`crates/impasto`](../../crates/impasto), [`crates/impasto-macros`](../../crates/impasto-macros) | Unified public Rust framework facade, `#[impasto::module]` / `#[impasto::export]` / `#[derive(ImpastoType, ImpastoError, ImpastoEvents)]` macros, and `impasto::app` host entrypoints |
| `impasto-javascript` | [`crates/javascript`](../../crates/javascript) | QuickJS runtime, IQJS bytecode compiler, Web API subset, Rust-backed fine-grained reactive graph, UI session adapter, and Oxc/Rolldown TSX bundler |
| `impasto-cli` | [`crates/cli`](../../crates/cli) | Host CLI (`impasto` / `cargo-impasto`), `assemble` backend, TypeScript 7 analyzer, headless/GPU test runner (`impasto:test`), and SDK distribution |
| `impasto-dev-host` | [`crates/dev-host`](../../crates/dev-host) | Internal workspace-only (`publish = false`) preview host (`macos`) and development runner (`impasto-dev`) |

Dependency direction is strictly enforced by [`tools/check-javascript-boundaries.py`](../../tools/check-javascript-boundaries.py) (`just boundaries`) and documented in [Module Boundaries](entropy-reduction.md).

## Unified 4-Object Runtime

Legacy single-window host code has been removed. All platforms share the 4-object runtime in [`crates/engine/src/host/multi_window/`](../../crates/engine/src/host/multi_window):

- **`RuntimeCore`** ([`runtime_core.rs`](../../crates/engine/src/host/multi_window/runtime_core.rs)): owns `WorkerPool`, `SharedFontRegistry`, `SharedImageService`, `SharedRasterEngine`, `EvictionController`, `PluginRouter`, and `DevTools v2` multi-window routing (`DevtoolsUiDispatcher`).
- **`WindowCore`** ([`window_core.rs`](../../crates/engine/src/host/multi_window/window_core.rs)): binds one OS window and owns `WindowDisplayClock`, focus/IME arbitration, predictive back routing, and safe-area inset projection.
- **`SurfaceCore`** ([`surface_core.rs`](../../crates/engine/src/host/multi_window/surface_core.rs)): binds a native rendering surface, manages `FrameScheduler` / `CompositorMode` handoff, `SnapshotBuffer`, and generation-tagged script attachment.
- **`ScriptCore`** ([`script_core.rs`](../../crates/engine/src/host/multi_window/script_core.rs)): hosts one QuickJS VM and its synchronous UI `Tree` / Taffy layout / reactive graph, exchanging immutable `FrameOutput` (`Arc<LayerTree>`) with `SurfaceCore`.

Cross-window shared physical resources (SQLite WAL/SHM sidecars, image disk caches, HTTP `.part` resume files, MMKV stores) are coordinated process-globally by canonical physical path (`CanonicalPathRegistry`).

## Public Native JS Module Surface

All built-in JS module exports are driven from a single authoritative table in [`crates/javascript/src/api.rs`](../../crates/javascript/src/api.rs) (`MODULES: [(&str, &[&str]); 5]`):

| Module | Role | Key Exports |
|---|---|---|
| `"impasto"` | Core reactivity, UI primitives, theme, layout & input | `signal`, `computed`, `effect`, `store`, `reconcile`, `produce`, `resource`, `selector`, `context`, `split` (exact tuple generics), `<If>`, `<Each>`, `mount`, `View`, `Stack`, `Text`, `Scroll`, `Image`, `Overlay`, `Input`, `Canvas`, `ShaderEffect`, `PlatformView`, `List`, `setTheme`, `windowMetrics`, `platformSettings`, `createFrameClock`, `createAnimationLoop`, `createScrollController`, `createListStore`, `createListPool`, `onBackGesture`, `bindKeymap` |
| `"impasto/motion"` | Native `MotionGraph` & `MotionTimeline` | `animate`, `motionValue`, `add`, `sub`, `mul`, `div`, `mod`, `interpolate`, `diffClamp`, `bindMotion`, `bindScroll`, `timing`, `spring`, `decay`, `keyframes`, `delay`, `sequence`, `parallel`, `stagger`, `loop`, `play`, `createMotion` |
| `"impasto/canvas"` | Imperative Canvas 2D & runtime shaders | `Path2D`, `createOffscreenCanvas`, `invalidateCanvas`, `registerShaderProgram` |
| `"impasto/debug"` | Diagnostics & DevTools hooks | `debug` |
| `"impasto:rt"` | Internal compiler runtime helpers | JSX lowering, hot-reload, and asset helper intrinsics |

Core TypeScript contracts (generated from [`crates/javascript/src/session/declarations.rs`](../../crates/javascript/src/session/declarations.rs)):
- **Geometry & metrics**: `Rect` uses `width`/`height`; `WindowMetrics` uses `devicePixelRatio` and `safeAreaInsets`; `PlatformSettings` uses `colorScheme`.
- **Events**: pointer hover uses `onPointerEnter`/`onPointerLeave`; keyboard uses unified `onKeyDown`/`onKeyUp` (`(event: KeyEvent) => void`); `<Image>` uses `onLoad`/`onError`; `<Scroll>` and `<List>` use `controller` and `axis`.
- **Accessibility & focus**: 38 strict `SemanticsRole` values, strict literal union types (`KeyboardType`, `AutofillHint`, `OverlayPlacement`, etc.), and `focusScope` / `tabOrder` on `ViewProps` and `OverlayProps`.

## Related Architecture Documents

- [Rendering Pipeline & Host Scheduling](rendering-pipeline.md)
- [Animation Architecture](animation-architecture.md)
- [Native Compiler & Test Toolchain](toolchain.md)
- [Unified Network & TLS Stack](network-tls-stack.md)
- [Maintaining Core Module Boundaries](entropy-reduction.md)
