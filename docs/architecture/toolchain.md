# Native Compiler and Test Toolchain

Impasto builds, analyzes, hot-reloads, and tests TSX applications with a native Rust toolchain (`crates/bundler`, `crates/cli`, `crates/testing`) without requiring Node.js at runtime or build time.

## Compilation Pipeline

- **Lowering & linking**: [Oxc](https://oxc.rs) lowers explicitly imported PascalCase JSX components into Impasto rendering instructions, and [Rolldown](https://rolldown.rs) links application code and SDK framework sources in memory. Pure JS dependencies resolve normally; the linker flags Node.js built-ins unsupported by QuickJS and browser globals remaining after linking with source locations.
- **Native templates & pools**: direct imports of `View`, `Row`, `Column`, `Stack`, `Grid`, `RepaintBoundary`, and `Text` batch-mount with native templates. Static style literals, `class` / `classList` rules, and postcard templates are deduplicated across the bundle and registered lazily on first mount. Dynamic values inside literal styles bind individually while fixed declarations stay pooled.
- **Compiler diagnostics**: warns when components read reactive accessors synchronously in unsafe ways or register owner-scoped effects/cleanups after `await` in async functions.
- **Bytecode & chunk splitting**: release builds compile to QuickJS `app.bin` bytecode and an `app.sym` symbol sidecar. Static-literal dynamic `import()` calls (such as lazy routes) split into on-demand bytecode chunks inside `app.bin`. Passing `--analyze-size` writes `bundle-size.json` with chunk sizes, per-module bytecode attribution, and shared style-pool attribution.
- **Type checking**: `impasto analyze` runs a pinned native TypeScript 7 compiler (auto-downloaded and SHA-512 verified on first use, or overridden via `--tsc` / `IMPASTO_TSC`).
- **Wasm single-file compiler**: `bundler` also builds to `wasm32-unknown-unknown` (`--no-default-features --features wasm`) exposing `compile_tsx` for browser/DevTools playgrounds.

## Live Reload and Native Contract Pruning

- **Session update protocol**: macOS, iOS, and Android share the same development protocol. During `impasto run`, Rolldown keeps the module graph warm and scans changed files incrementally. Compatible component edits stream only updated module factories and source maps in memory, keeping module-level state, signals, context, routes, and native nodes intact. Edits affecting top-level startup side effects trigger a candidate session check before swapping.
- **Dead plugin & permission pruning**: release builds strip registration and platform project links for unused native plugins (while preserving dependency closures and non-JS platform plugins). For modules imported via named exports, unused Rust method bindings are dropped at compile time, and `[android.permissions]` entries are pruned to live exports.
- **OTA ABI verification**: platform bundles embed `plugins-manifest.json` recording the script ABI and native export fingerprints. `impasto build bundle --installed-manifest <manifest>` verifies compatibility before producing an OTA bundle.

## Static Assets

| Asset Type | Build Behavior |
|---|---|
| PNG, JPEG, WebP | Reads intrinsic dimensions and validates adjacent scale variants (`@2x`, `@3x`, etc.) |
| TTF, OTF | Validates fonts under `assets/`, extracts family and weight metadata; runtime loads bytes from the app bundle into the shared font library |
| SVG | Expands vector paths and transforms into `{ width, height, draw(ctx) }` supporting solid fills, strokes, dashes, and fill rules |
| WGSL | Validates shader entry points and bindings for Metal, SPIR-V, and GLSL ES; generates typed `uniformIndex`, `packUniforms`, and `ImpastoShaderUniforms` declarations via `impasto sync` |

## Headless Test Runner

`impasto test`, `just solid`, and `just solid-app` execute tests inside a real QuickJS session driving Taffy layout, semantic queries, synthetic pointer/IME/back events (`screen`, `fire`, `clock`), and optional offscreen GPU snapshot comparisons (`--gpu` / `--update-snapshots`). `trace()` records tree construction, FFI calls, style resolution, layout passes, and repaint boundary counts for regression assertions.
