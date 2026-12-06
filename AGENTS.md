# AGENTS.md

## Architecture & Directory Ownership

Impasto is a cross-platform UI framework. The table below maps responsibilities to directories; source code and tests are the final authority for exact interfaces and behavior.

| Layer | Path | Ownership |
|---|---|---|
| `driver` | `crates/cli`, `tools/` | Project scaffolding, compilation and packaging, platform shell initialization, generated configuration sync, deployment, and file watching/patching for live reload. |
| `embedder` | `crates/embedder/{common,macos,ios,android}` | Platform windows and runtime host setup, app launch and lifecycle, native drawing surfaces, vsync, input, IME, accessibility, and platform plugins. |
| `engine` | `crates/engine` | UI tree mutations, styles, dirty tracking, frame phases, hit testing, gestures, measurement, Taffy layout, and display-list recording into `LayerTree`. |
| `raster` | `crates/raster` | Parley text shaping and wgpu rendering, consuming `LayerTree` and presenting to surfaces. The UI queue owns the shaping context, the Raster queue rasterizes shaped glyphs, and both share the window's font library. |
| `javascript` | `crates/javascript` | Standalone JavaScript runtime, IQJS bytecode compiler, Web standard API subset, and pure-`std` host exchange contracts. |
| Styles and reactivity | `crates/style`, `crates/reactive` | Tailwind v4 parsing, computed styles and tokens, and the dependency graph for signals, effects, and owner scopes. |
| App layer | `packages/*` | Platform capability wrappers and in-app DevTools. |
| Examples | `examples/*` | Standalone framework examples and platform acceptance applications. |

### Core Boundaries & Data Flow

- **Runtime vs. host separation**: `crates/javascript` provides a standalone runtime by default; with default features disabled, only pure-`std` `javascript::host` remains. The runtime includes only language and core Web primitives (`console`, timers, `performance`, `events`, `encoding`, `url`, `streams`) with no networking implementation. `engine::js` integrates the runtime behind the optional `js` feature, applying tree mutations and forwarding UI events to scripts. `embedder` owns windows, rendering resources, and telemetry.
- **Native extensions & host primitives**: official packages, third-party plugins, and app-local Rust bind to JavaScript via `#[impasto::module]` and export macros. Packages use `PluginContext` primitives for scheduling, sandboxed directories, window events, platform handles, native composition, and typed extensions. Capabilities such as networking, permissions, and clipboard live in `packages/*`.
- **Threading & frame pipeline**: platform threads enqueue owned data (input, lifecycle, viewport, vsync) onto `TaskRunner` queues. The UI queue advances scripts, the reactive graph, layout, and recording synchronously via `engine::session::Session`, producing immutable `engine::scene::LayerTree` snapshots. The Raster queue consumes `LayerTree` and implements `engine::text::Shaper`. Thread affinity is abstracted behind switchable `TaskRunner`s. Raster runs on its own thread; UI/JS cold-starts in the background and migrates to the platform main thread after committing the first frame. All cross-thread messages use owned data.
- **TSX compilation & reactivity**: [Bundler](crates/bundler) lowers JSX via Oxc and links application code via Rolldown. It leaves the native modules `impasto`, `impasto:rt`, and plugin bindings external. Compiler and test-driver crates run on the development host only.

### Applications & Plugins

- Applications contain `src/`, optional `rust/`, and editable `android/`, `ios/`, and `macos/` shells. Platform shells are version-controlled; `.impasto/` is synced by the CLI and `build/` holds build outputs.
- Official plugins and pure-TS packages live under `packages/`. Plugins are enabled via `[dependencies]` in `app.toml`, declare targets and platform projects in `plugin.toml`, and use `src/` and `rust/`. Android uses Gradle Library modules with Manifest Merger; Apple uses a SwiftPM umbrella package. Official Cargo crates use `impasto-<name>` naming and `registry = "impasto"` for cross-package Rust dependencies. The CLI syncs the local index and source paths, validates the dependency closure, and registers plugins in topological order. See [Plugins & Native Rust Modules](docs/guides/plugins-and-rust.md).

## Hard Constraints

### Dependency Isolation (`just boundaries`)

When editing `Cargo.toml` or cross-crate imports, preserve all isolation rules enforced by `just boundaries`:

- `javascript --no-default-features` must remain pure `std` with zero external crate dependencies.
- `javascript --features runtime` must not depend on `engine`, `raster`, `embedder*`, or graphics/text libraries, and its source code must contain no UI module paths.
- Default `engine` builds must not depend on `rquickjs` / `quickjs-jit`, `raster`, `wgpu`, or any platform/rendering crates.
- `raster` must not depend on `rquickjs` / `quickjs-jit`.
- `packages/*/rust` crates may depend on the `impasto` SDK, other plugin crates, and their own dependencies, remaining isolated from `engine`, `raster`, `embedder*`, and QuickJS internals.

### Rendering Pipeline & Threading Invariants

`crates/raster` and host frame scheduling follow a minimal backbone modeled after Zed's gpui, borrowing only compact data indexing and on-demand transient textures from Skia Graphite. Do not stack competing heavy mechanisms:

- **One primary path per primitive**: never maintain parallel mutually exclusive rendering paths or env-var switches for the same primitive (combinatorial bugs are unmanageable). Keep only Swash bitmap glyph atlases for text (no runtime CPU MSDF, vector outline fallbacks, or dual-source LCD subpixel branches); keep only sequential instanced batching for rectangles/shadows/gradients (no spatial reorderers, Early-Z depth splitting, or persistent `RenderBundle`s); keep Canvas on a single primary raster path; do not stack inter-frame offscreen caches.
- **Optimize for end-to-end device frame rate and input latency**: when mobile GPU render time is already well below the frame budget (e.g. 1.4–1.8 ms vs. 8.33 ms at 120 Hz), do not add CPU complexity, extra cache layers, or wrapper abstractions to shave sub-millisecond GPU time. Priority order: host scheduling responsiveness > CPU encoding & allocation overhead > GPU time.
- **Keep the 4-stage rendering pipeline straightforward**:
  1. **Prepare**: image decode/upload + viewport-culled parallel Swash bitmap glyph atlas preparation, bounded by a per-frame CPU budget with async background fallback that keeps the previous frame on screen.
  2. **Collect**: single-pass viewport culling emitting a lock-free, low-allocation flat draw list (heavy objects in small tables referenced by compact integer indices).
  3. **Encode**: zero-wrapper direct path into 1 main `RenderPass` with sequential batching for ordinary frames; borrow from the transient texture pool and encode offscreen passes on demand only when blur, backdrop blur, or offscreen opacity/blend groups are present.
  4. **Host Scheduling**: keep vsync cadence, input alignment, frame backpressure, and surface lifecycle steady; never cancel vsync across threads without token validation.
- **`TaskRunner`-driven dynamic threading**: never hardcode thread topology as static enum switches. Raster stays on its dedicated `TaskRunner` thread; UI/JS cold-starts on a background `TaskRunner` to load the framework and evaluate the initial script in parallel, then merges onto the platform main thread via a switchable `TaskRunner` (matching Flutter's UI/Platform thread merge), hiding migration details behind `TaskRunner`.

### Rust Lints & Safety Rules

Workspace lints live in [`Cargo.toml`](Cargo.toml) and [`clippy.toml`](clippy.toml):

- Production code forbids `unsafe` (`unsafe_code = "deny"`), `unwrap()` and `expect()` (`unwrap_used` / `expect_used = "deny"`, allowed in tests only), and redundant path qualifications (`unused_qualifications = "deny"`).
- Any local allowance requires a `reason`; any `unsafe` block must carry a `SAFETY:` comment documenting invariants.
- Keep `RUSTFLAGS="-D warnings"` and `cargo fmt --all -- --check` clean before committing.

### Generated Files & Sources of Truth

Do not edit generated outputs by hand; modify the source of truth and re-run the generator/check:

| Generated Output | Source of Truth | Generate & Verify |
|---|---|---|
| `.impasto/types/impasto/` | `crates/engine/src/js/declarations.rs`, `crates/impasto-api`, and `crates/style` | `impasto sync`, `just declarations-check`, `just typecheck` |
| `.impasto/types/`, `.impasto/plugins-manifest.<platform>.json` | `rust/` and plugin `#[impasto::module]` metadata | `impasto sync --platform <platform>`, `impasto analyze --platform <platform>`, `cargo test -p cli` |
| JS standard library declarations & runtime contract | `crates/javascript/src/standard/` | `just standard-check` |

`examples/gallery-solid/dist/quotes.js` is gitignored, though some Rust tests read it. `just solid-app`, `just gallery-tests`, and `just host` build `just gallery-dist` automatically; run `just gallery-dist` before invoking those `cargo test` targets directly.

## Verification Entry Points

Full recipes live in [`justfile`](justfile) and CI gates in [`.github/workflows/check.yml`](.github/workflows/check.yml). Run checks matching your change scope:

- **Default gate**: `just check` (`fmt-check`, `declarations-check`, `boundaries`, `clippy`, `test`, `solid`, `standard-check`, `typecheck`)
- **Separate CI checks**: Run `just solid-app`, `just gallery-tests`, `just showcase-test`, `just bench-test`, and `just devtools-desktop` for the example apps. Run the macOS host checks on macOS.
- **Raster backend**: on a Metal or Vulkan/GLES host, run `cargo test --locked -p raster` or `just raster-golden`
- **macOS host.** Run `cargo clippy --locked -p embedder-macos --all-targets -- -D warnings` and `cargo test --locked -p embedder-macos`. Verify rendering changes with `just host` or capture a frame with `IMPASTO_DUMP=/tmp/frame.png`.
- **iOS host**: `just ios-build-check` builds the simulator app; verify first frame locally with `just ios-sim-test --debug --udid <UDID>` (see [iOS README](crates/embedder/ios/README.md))
- **Android host**: `just android-build-check` builds, lints, and validates the APK; run instrumentation tests on a device/emulator with `just android-device-test`
- **JS and framework packages.** Run `just solid`.

CI executes logic tests, QuickJS tests, and headless raster rendering tests; mobile jobs build and validate artifacts only. Device/simulator test runs are for local platform verification and tuning.

## Working Conventions

- Document scope and prerequisites so readers can understand each doc standalone. Keep docs aligned with implementation changes and replace outdated content directly—do not retain redundant docs for historical designs or one-off investigations.
- Use `/rust-best-practice` when writing Rust, verify widget and Gallery views visually on the target host, and use `/git-commit` when tidying commits.
- Prefer well-licensed published dependencies. Keep product code outside `third_party/`, and keep local dependencies and build artifacts local.
- Check all callers and generated/test dependencies before deleting code, and run affected checks after edits.
