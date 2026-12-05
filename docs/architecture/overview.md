# Architecture Overview

Impasto separates JavaScript execution, UI tree management, GPU rasterization, and platform embedding across explicit crate boundaries.

## Data Flow

```text
Impasto TSX (app src/)
   │  Oxc TSX lowering + Rolldown linking (crates/bundler)
   ▼
ESM / IQJS Bytecode (crates/javascript, QuickJS)
   │  Pure-std host exchange (javascript::host)
   ▼
Engine Session (crates/engine)
   │  Reactive graph · Styles · Hit testing · Taffy layout · LayerTree
   ▼
Raster (crates/raster)
   │  Parley/Swash glyph prep · DrawList · wgpu RenderPasses
   ▼
Embedder (crates/embedder/{common,macos,ios,android})
      Windows · Vsync · Input · IME · Accessibility · Native plugins
```

## Workspace Components

| Component | Path | Responsibility |
|---|---|---|
| `cli`, `bundler`, `testing` | `crates/{cli,bundler,testing}` | Project scaffolding, Oxc/Rolldown compilation, live reload, packaging, TypeScript 7 analysis, and headless testing (development host only) |
| `engine` | `crates/engine` | UI tree mutations, state-aware styles, dirty flags, hit testing, gestures, Taffy layout, and `LayerTree` recording |
| `raster`, `shader` | `crates/{raster,shader}` | Parley text shaping integration, Swash glyph atlas, WGSL validation/shaders, and wgpu rendering |
| `javascript` | `crates/javascript` | Standalone QuickJS runtime, IQJS bytecode compiler, Web standard subset (`console`, timers, `performance`, `events`, `encoding`, `url`, `streams`), and pure-`std` `javascript::host` |
| `embedder` | `crates/embedder/{common,macos,ios,android,bundled}` | Platform windows, native surfaces, vsync, input, IME, accessibility, and plugin registration |
| `impasto`, `impasto-macros` | `crates/{impasto,impasto-macros}` | Public SDK and `#[impasto::module]` / `#[impasto::export]` macros for native modules and plugins |
| `dev-protocol`, `devtools-*` | `crates/{dev-protocol,devtools-protocol,devtools-symbols}` | Live-reload session protocol, DevTools telemetry RPC protocol, and symbolication sidecars |
| `style`, `reactive` | `crates/{style,reactive}` | Tailwind v4 and inline style resolution, theme tokens, and signal graph scheduling |
| `packages/*` | `packages/*` | In-app DevTools and platform capability plugins |

Application code imports `impasto` for reactive APIs and native views. Compiled JSX calls `impasto:rt` to create nodes, update properties, and reconcile children. The engine supplies both modules to QuickJS.

## Dependency Isolation Boundaries

Crate boundaries are enforced in CI by `just boundaries` ([`tools/check-javascript-boundaries.py`](../../tools/check-javascript-boundaries.py)):

- `javascript --no-default-features` remains pure `std` with zero external crate dependencies.
- `javascript --features runtime` does not depend on `engine`, `raster`, `embedder*`, or graphics/text libraries, and its sources contain no UI module paths.
- Default `engine` builds do not depend on `rquickjs` / `quickjs-jit`, `raster`, `wgpu`, or platform libraries (`engine::js` attaches behind the optional `js` feature).
- `raster` does not depend on `rquickjs` / `quickjs-jit`.
- `packages/*/rust` crates depend only on `impasto`, other plugin crates, and their own dependencies, isolated from `engine`, `raster`, `embedder*`, and QuickJS internals.
- Runtime crates never pull in host-only `bundler` or `testing` crates.

## Threading Model (`TaskRunner`)

- **Raster thread**: runs continuously on its own dedicated `TaskRunner` queue, consuming immutable `LayerTree` snapshots and implementing `engine::text::Shaper` (sharing the window font library with UI).
- **UI/JS cold start and handoff**: during startup, UI/JS evaluates the application entrypoint on a background `ui-boot` `TaskRunner` in parallel with Raster initialization. Once UI commits the first `LayerTree`, the session transfers at a task boundary onto the platform main thread (preserving logical queue identity, FIFO order, timer deadlines, and QuickJS stack bounds).
- **Cross-thread ownership**: all data sent across `TaskRunner` queues (input events, lifecycle changes, viewport updates, vsync tokens, `LayerTree` commits) is owned. Static thread-placement configuration switches are forbidden by `just boundaries`.
