# Impasto Framework Phased Refactoring Plan

This plan is grounded in a workspace-wide source audit (21 crates under `crates/` and 24 plugin crates under `packages/`) and static call-chain verification. See [AGENTS.md](../../AGENTS.md) for the governing coding standards.

---

## 1. Core Engineering Principles (Especially for Rust / QuickJS FFI)

1. **Correctness first, measured performance for selection**: Prove functional, memory, and ownership correctness first; then select among equivalent implementations using measured release A/B data on the same machine, toolchain, and interleaved runs. When performance is equivalent (within noise), prefer the simpler implementation with clearer ownership.
2. **Do not migrate solely to remove `unsafe`, remove global tables, or add wrappers**: Necessary `unsafe`, bare function pointers, and raw QuickJS APIs are acceptable. Keep the current implementation as baseline unless measured gains justify migration.
3. **Coordinate cross-window shared resources by canonical physical path**: Locks and leases guarding the same physical file or directory (SQLite databases with WAL/SHM/journal sidecars, image disk cache directories, HTTP `.part`/`.part.validator` resume targets) must be shared across contexts by canonical path and must never be split per window or session.
4. **FFI change verification baseline**:
   - **Correctness**: Cover exception propagation, getter re-entrancy, GC/finalizers, foreign-context isolation, VM teardown and recreation, thread handoff, shutdown cleanup, and early-return release paths.
   - **Performance and counters**: Measure allocations, value/atom dup counts, and free counts in separate runs (so instrumentation does not skew timing); reuse [bench_calls](../../crates/runtime-js/tests/bench.rs#L418), [bench_list_scroll](../../crates/runtime-js/tests/bench.rs#L611), and [bench_gc_animation](../../crates/runtime-js/tests/bench.rs#L706) plus targeted benchmarks for binding creation, repeated updates, and disposal; verify median and tail frame times on real UI scenes.

---

## 2. Roadmap Overview

```mermaid
flowchart LR
    B1["Batch 1 (PR 1-3): Focused Fixes & Dead-Stub Cleanup"] --> P1["Phase 1: Rule 2 Embedder Config/Runtime/Entry + CI Guard"]
    B1 --> P2["Phase 2: Plugin SDK & 24-Package Boundary Cleanup"]
    P1 --> P3["Phase 3: runtime-js Model Cleanup + FFI Benchmark Track"]
    P2 --> P3
    P3 --> P4["Phase 4: Rule 1 Core Control Flow, Cohesion & Standalone API Sign-Off"]
    P4 --> P5["Phase 5: Toolchain & Cross-Language FFI Debt"]
```

---

## 3. Batch 1 — First Batch of PRs (Low-Risk, Independently Verifiable)

The initial stabilization work is split into three tightly scoped changes. Environment config migration folds into Phase 1A, cache coordination moves to its own PR keyed by shared scope, and scroll-physics / API changes are verified separately.

### PR 1: Fix `Host.paused` / `Inner.paused` State Drift
- **Change**: Remove `Host.paused` from [vm/mod.rs](../../crates/runtime-js/src/player/vm/mod.rs#L79) and read `host.inner().paused.get()` as the single source of truth across `turns.rs`, `canvas.rs`, `canvas/controller.rs`, and `player/mod.rs` (eliminating lag between `lifecycle()`/`update_source()` and the next `frame()`).
- **Verification**: Add regression tests covering pause and resume between frames, reload while paused, timer/rAF callbacks, and Canvas callbacks.
- **Gate**: `just check`.

### PR 2: Fix Inline-Hidden Gesture Dispatch (Keep Both Queues)
- **Change**: Keep `StyleEngine.gestures` and `InteractionState.pending` as separate queues so the post-`MAX_SETTLE_PASSES` discard path (`let _ = tree.take_style_gestures();`) cannot swallow ordinary pointer, unlink, or cursor gestures. Route inline-hidden cancellation in [layout.rs:629-632](../../crates/engine/src/tree/layout.rs#L629-L632) to `self.style.push_gestures(gestures)`, matching [layout.rs:326-329](../../crates/engine/src/tree/layout.rs#L326-L329).
- **Verification**: Test that hiding a pressed inline child dispatches exactly one cancel immediately without requiring another input event, and that ordinary pending events still deliver when layout hits `MAX_SETTLE_PASSES`.
- **Gate**: `just check`.

### PR 3: Remove Dead `crates/raster` Legacy Stubs
- **Change**:
  - Remove constant/no-op stubs in [raster/src/lib.rs](../../crates/raster/src/lib.rs#L493-L593): `gpu_timings_pending`, `drain_gpu_timings`, `retire_gpu_timings`, `collect_resources`, `set_resource_wake`, `set_resource_prepare_deadline`, `set_resource_viewport`, and their unread fields (keep `TelemetryHub`'s `GpuSample` wire fields for DevTools v2 compatibility).
  - Clean up all callers: [raster_host.rs](../../crates/embedder/common/src/host/raster_host.rs), [boot.rs](../../crates/embedder/common/src/host/boot.rs), [surface_cmds.rs](../../crates/embedder/common/src/host/surface_cmds.rs), [raster_host/frame.rs:58-61,112](../../crates/embedder/common/src/host/raster_host/frame.rs#L58-L61) (including unused `prepare_deadline` computation), and [crates/raster/src/tests/golden/mod.rs:40-44](../../crates/raster/src/tests/golden/mod.rs#L40-L44).
- **Gate**: `just check` + `just raster-golden` (plus `just vsync-check` if surface retirement or scheduling is touched).

---

## 4. Phase 1 — Rule 2 Embedder Boundary Cleanup & CI Guards (P0, 4 PRs)

### PR 1A: Eliminate All Production Library `IMPASTO_*` Env Reads + Add CI Guard
- **`embedder/common` (all 20 production reads)**: Cover `host/boot.rs`, `timing.rs`, `plugins.rs`, and `diagnostics/{hub,telemetry,remote,discovery,snapshot}.rs` via explicit configuration structs attached to `Boot` (only 4 construction sites workspace-wide: `macos/app.rs:639`, `android/app.rs:1069`, `ios/bridge.rs:292`, `macos/app/tests.rs:159`). Remove `diagnostics/hub.rs::start_trace` and have callers pass explicit `CaptureOptions` to `begin_capture`.
- **`runtime-js`**: Remove `IMPASTO_TRACE` from [player/mod.rs:144](../../crates/runtime-js/src/player/mod.rs#L144); hosts inject tracing explicitly via `Session::set_trace`.
- **`impasto` network header redaction (keep release-build safety guard)**:
  - Inject the default redaction policy into `RequestTrace`, covering both producers ([packages/http/rust/src/trace.rs:16](../../packages/http/rust/src/trace.rs#L16) and [embedder/common/src/images/remote.rs:77](../../crates/embedder/common/src/images/remote.rs#L77)).
  - **Release safety invariant**: Retain `cfg!(debug_assertions)` inside [crates/impasto/src/network/mod.rs:249-261](../../crates/impasto/src/network/mod.rs#L249-L261) so release builds never emit raw credentials even if configured.
  - **Verification**: Test both producers for request and response headers covering mixed header casing, default redaction, explicit debug opt-in, and forced release redaction.
- **CI guard**: Extend [check-javascript-boundaries.py](../../tools/check-javascript-boundaries.py) to forbid `std::env::var`/`var_os` in non-test source of `reactive`, `style`, `engine`, `javascript`, `runtime-js`, `impasto`, and `embedder/common` (except an explicit boundary helper if needed), with unit coverage in [test-repo-invariants.py](../../tools/test-repo-invariants.py).

### PR 1B: Inject Pre-Boot Runtime Owner (X8) & Fix `install_panic_hook`
- **X8 (pre-boot ownership and shutdown order)**:
  - The Android async startup path in [host/boot.rs:150-157](../../crates/embedder/common/src/host/boot.rs#L150-L157) requires `rt::handle()` *before* `prepare()` builds `Boot`.
  - Create or inject a `HostRuntime` owner ahead of the async startup entrypoint (owning `tokio::runtime::Runtime`, `decode_slots: Arc<Semaphore>`, and `background: Arc<ThreadTaskRunner>`), defining which windows share the pool and decode semaphore and which thread performs runtime shutdown when the last window exits.
  - Replace all 9 `rt()` call sites in `embedder/common`.
  - **Verification**: Cover startup cancellation, startup failure, and continuing task execution on surviving windows after closing one window.
- **Panic hook**: Replace `OnceLock<Option<Arc<DiagnosticsHub>>>` in [host/boot.rs:15-35](../../crates/embedder/common/src/host/boot.rs#L15-L35) with `RwLock<Vec<Weak<DiagnosticsHub>>>` so the first hub is not leaked and multiple hosts receive panic events.

### PR 1C: Deduplicate Platform Script Entry (X6, Keeping Bytecode Trust Boundary) & `Boot.plugins` (X7)
- **X6 (in `crates/runtime-js`, preserving `TrustedBytecode<'a>`)**:
  - `crates/runtime-js` declares `#![forbid(unsafe_code)]` (enforced by [check-javascript-boundaries.py:490-492](../../tools/check-javascript-boundaries.py#L490-L492)), and platform entrypoints attest bytecode provenance (e.g., iOS verifies the file resides inside the installed app bundle).
  - Define a borrowed enum `pub enum ScriptProgram<'a> { Source(&'a [u8]), Bytecode(TrustedBytecode<'a>) }` so no bytes are copied and platforms continue validating provenance and calling `TrustedBytecode::from_bytes` inside their factory closures.
  - **Semantics & tests**: Note that [modules.rs:62-70](../../crates/engine/src/session/modules.rs#L62-L70) `restrict(&[])` still keeps extension modules; test missing, empty, and non-empty module lists and reconcile platform error logging and trace flags explicitly.
- **X7**: Move `PLUGINS: OnceLock<Installed>` onto `Boot.plugins`, updating [cli/src/plugins/generated.rs:465](../../crates/cli/src/plugins/generated.rs#L465) and all three platform entrypoints (eliminating the duplicate `INSTALLED: OnceLock` wrapper on iOS).

### PR 1D (Dedicated Cache PR): Coordinate `DiskImageCache` by Canonical Directory & Move `COLOR_CACHE`
- **`DiskImageCache`** ([disk_cache.rs:21-23](../../crates/embedder/common/src/images/disk_cache.rs#L21-L23)): Do **not** isolate `IO`/`FETCH` per cache instance (multiple `ImageLoader` instances targeting the same cache directory would lose serialization, and `clear_gen` already lacks cross-instance sharing). Share the I/O lock, fetch deduplication, and `clear_gen` keyed by **canonicalized cache directory** (with poison recovery).
  - **Verification**: Test concurrent cache clearing and late write-back across two instances sharing one directory, plus independent concurrency across distinct directories.
- **`COLOR_CACHE`** ([paint.rs:302](../../crates/engine/src/canvas/paint.rs#L302)): Move `thread_local! COLOR_CACHE` to a field on `Recorder`; have `Gradient::add_color_stop` parse directly via `style::css::parse_color`.

- **Gate**: `just check` + `just devtools-desktop` + (when toolchains are available) `just ios-build-check` / `just android-build-check`.

---

## 5. Phase 2 — Plugin SDK & 24-Package Boundary Cleanup (P1, 3 PRs)

### PR 2A: Decouple Test Executor from `is_hosted()` & Migrate Blocking Tasks with Cooperative Cancellation (X3)
1. **Prerequisite — Separate execution backend from host identity**:
   - Currently [context.rs:326-329](../../crates/impasto/src/context.rs#L326-L329) implements `is_hosted()` as `self.runtime.has_backend()`. Injecting a `RuntimeBackend` into headless tests makes `is_hosted()` return `true`, breaking `mockHttp()` ([testing.ts:15-18](../../packages/http/src/testing.ts#L15-L18)) and similar test helpers. Moreover, [testing/src/lib.rs:151-166](../../crates/testing/src/lib.rs#L151-L166) creates `TestExecutor` only *after* receiving pre-built `modules`.
   - **Solution**: Distinguish task execution capability (`RuntimeBackend`) from application host identity (`hosted: bool`) on `PluginContext`, and expose a runtime-owning test session or module-builder closure `FnOnce(&TestRuntime) -> Vec<Module>` in `impasto-testing` so both `cli/src/test.rs` and `cli/templates/test_host.rs` acquire the backend before constructing modules.
   - **Verification**: On both entrypoints, verify blocking tasks execute, `is_hosted()` remains `false`, HTTP/SQLite mocks work, and teardown triggers cancellation.
2. **Cooperative cancellation (beyond swapping `spawn_blocking`)**:
   - Plain `Runtime::spawn_blocking` ([runtime.rs:163-199](../../crates/impasto/src/runtime.rs#L163-L199)) only checks cancellation once before entering the closure and cannot stop already-started side effects (such as file commit/rename in [transfer.rs:488-497](../../packages/http/rust/src/transfer.rs#L488-L497)).
   - Migrate side-effectful blocking work to `spawn_blocking_with_cancel` (linking request cancellation with session shutdown), explicitly defining ordering between request cancel, session close, and atomic commit. Use synchronization barriers to test close while **queued**, **in progress**, and **pre-commit** (verifying return values, disk state, and resource cleanup).
   - Cover `packages/http` (5 sites), `packages/image-picker` (2 sites), and `packages/sqlite` (2 sites); make `wire::HttpClient::stream` async (or supply an injected async driver) to remove `packages/http`'s `static RT` and `openwire_transport.rs:335`'s `block_on`.

### PR 2B: Typed Channel Errors (X5), `websocket` Coupling (X4), `intl` Static Removal, and Shared Path Leases
- **X5**: Introduce `ChannelError` in [os_channel.rs](../../crates/impasto/src/os_channel.rs#L11-L67), updating both production callers of `NativeChannel::request` (`os_plugin.rs:105`, `permissions/lib.rs:241`) and all 3 platform `complete` handlers to remove string error matching.
- **X4**: Add a dependency from `packages/websocket` to `impasto-connectivity` and consume its typed Rust API (adding unhosted handling in `connectivity` as needed and verifying `plugin.toml`).
- **`packages/intl`**: Store `&'static [u8]` on the plugin instance inside `register_with_data` and remove `CONFIGURED: OnceLock` from [data.rs:9](../../packages/intl/rust/src/data.rs#L9).
- **Shared path leases & ID counters (P0/P1 invariants)**:
  - **SQLite `OPEN_DATABASES`** ([sqlite/rust/src/lib.rs:343,631](../../packages/sqlite/rust/src/lib.rs#L343)): **Never split per session/window** — otherwise window B's `delete_database()` can delete main DB, WAL, SHM, and journal files still open in window A. Keep a canonical-path-keyed shared lease coordinator across all contexts accessing the same path. Extend `packages/sqlite/tests/sqlite.test.ts:23-35` with two independent contexts verifying `busy` while open, deletable after close, and non-blocking behavior for same-named files in different directories.
  - **HTTP `DOWNLOADS`** ([transfer.rs:245-257](../../packages/http/rust/src/transfer.rs#L245-L257)) & **`JARS`**: Keep canonical-path-keyed cross-window coordination so two windows cannot corrupt shared `.part`/`.part.validator` files; add two-window contention tests.
  - **Exclude `camera` `NEXT` counter**: [packages/camera/rust/src/lib.rs:401](../../packages/camera/rust/src/lib.rs#L401) generates the sole key into global `SESSIONS`; **defer to Phase 5B** alongside Swift/JNI/Rust callback routing so multi-window instances cannot collide on ID `1`. Audit the remaining 6 counters individually against their consumer lookup scope (e.g. `network::NEXT_TOKEN` intentionally spans native producers) before moving any to instance fields.

### PR 2C: SDK Derive Macro & Shared Helpers
- Add `#[derive(ImpastoError)]` in `crates/impasto-macros` to replace 22 boilerplate implementations.
- Export `impasto::runtime::until_cancelled` to replace 3 duplicated `poll_fn` loops; extract a shared lifecycle-to-suspend bridge helper for `camera:425` and `media-session:108`.
- After auditing JS/TS error-code contracts for `"cancelled"` across the 11 packages (5 preserve `"cancelled"`, 5 map to `"platform"`, `share` maps to `"host-unavailable"`), unify `From<NativePluginError>` cleanly.

- **Gate**: `just check` + `just showcase-test` + `just media-build-check macos`.

---

## 6. Phase 3 — `runtime-js` Model Cleanup + Benchmark-Gated FFI Track (P1)

### PR 3A (Committed, High-Confidence): Typed `EventKind` & Split `References`
- **Typed event kinds**: Define a shared `#[repr(u8)] enum EventKind` + `EventPhase { Bubble, Capture }` across `crates/engine` and `crates/runtime-js`, replacing hardcoded bit masks ([node.rs:1481](../../crates/engine/src/tree/node.rs#L1481) `POINTER_KINDS`, `press.rs:55` bit 29, `wheel.rs:100` bit 30) and raw `i32` arithmetic in `turns.rs`/`bindings.rs` (`kind + 32`, `kind % 32`, `75/76`, `15 -> 22`).
- **Split `References`** ([vm/mod.rs:53-64](../../crates/runtime-js/src/player/vm/mod.rs#L53-L64)): Break the 10-field struct into cohesive sub-structs (`EventRouter`, `ImagePipeline`, `NavigationHooks`, `ShaderRegistry`) across its 32 access sites.

### Track 3B (Benchmark-Gated FFI Experiments — Keep Baselines by Default)
Following Section 1, **defer** full migration of these three items unless a dedicated PR proves correctness and measured release A/B improvement:
1. **X1 host lookup (`install_host` / `SafeApplyBinding`)**: Retain the host slot and bare `fn` pointer as baseline. Any experiment must time the full hot property-binding path ([reactive.rs:2257-2284](../../crates/javascript/src/runtime/quickjs/reactive.rs#L2257-L2284) -> [props.rs:99-110](../../crates/runtime-js/src/player/vm/dom/props.rs#L99-L110)) comparing current lookup, direct host context passing, and shared capturing callbacks. **Never gate upgrade on `closing`**: [vm/mod.rs:757-778](../../crates/runtime-js/src/player/vm/mod.rs#L757-L778) sets `closing` *before* `reactive::dispose_owner` (where JS cleanups call `dispose()` -> `releaseValue`); invalidation must remain aligned with the existing `clear_host` point and be covered by a JS cleanup regression test.
2. **X2 context lookup (`RUNTIME_STATES` / `owned_context`)**: Retain foreign-context validation and the GC registry ([opaque.rs:267-278](../../crates/javascript/src/runtime/quickjs/opaque.rs#L267-L278) hits the thread-local cache without taking a global lock). Only evaluate direct opaque access on internal paths that prove primary-context ownership and lifetime, benchmarking single-VM hits, multi-VM switches, and post-teardown invalidation separately.
3. **`store.rs::reconcile_array_keyed` RAII wrappers**: Retain manual `JS_FreeValue`/`JS_FreeAtom` as baseline; only experiment with local RAII after verifying zero extra `JS_DupValue`/`JS_DupAtom`, heap allocations, or per-item footprint across exception exits, ownership transfers, release order, and duplicate-key reconciliation.

---

## 7. Phase 4 — Rule 1 Core Control Flow, Cohesion & Standalone API Sign-Off (P2, Parallelizable by Crate)

### 4A (Standalone API Sign-Off PR): Scroll Physics & `scroll_to`
- [engine/src/motion/mod.rs:863-877](../../crates/engine/src/motion/mod.rs#L863-L877) `ScrollPhysics::for_trackpad`: Replace equality-with-default checks with explicit `Option` fields or an override bitmask.
- [engine/src/tree/scroll.rs:1041-1091](../../crates/engine/src/tree/scroll.rs#L1041-L1091) `scroll_to`: Replace `(Option<f32>, Option<f32>)` and the `stiffness <= 0.0` instant-scroll sentinel with `ScrollMotion::{Instant, DefaultSpring, Spring { stiffness, damping }}` (updating `list/driver.rs`, `ops.rs`, `runtime-js`, `scroll_test.rs`, and the misplaced doc comment at `:1032`).

### 4B: `crates/style` & `crates/engine` Control Flow and `AuthoredProperties`
- Complete `crates/style` authored tracking first (8 corner radius + 12 border side longhands, `StyleDecl::Transform` in `patch.rs:32-41`, `clear_background_images()` in `tailwind/mod.rs:903`, and `perspective`), then remove `|| view.x != defaults.x` fallback heuristics in [projection.rs:473-655](../../crates/engine/src/tree/style/projection.rs#L473-L655).
- Decompose deep/long functions: `compositor_motion.rs:360-442` (`scroll_target_blocked`), `text_measure.rs:27-147` (4 focused helpers), `list/driver.rs` (`DiffPlan` in `apply_diff`, stage helpers in `tick`), and `gesture.rs` (early-return winner in `pointer_move`, shared helper for `drag_by:748` / `lock_drag:809`).

### 4C: `crates/reactive`, `crates/javascript`, & `crates/runtime-js` Control Flow
- Split `crates/reactive/src/lib.rs` (2,663 lines) into `graph/{arena,owner,schedule,async_ops}.rs` and factor shared preamble in `run_computation`.
- In `crates/javascript/src/runtime/quickjs/reactive.rs:238-375` (`Host::call`), deduplicate exception routing via `route_current_exception` and audit `:338-342` for a possible missing `keep_abort` check.
- Decompose `runtime-js` `JsSession::input` (moving the 28-line `matches!` to `engine::Edit::is_read_only_safe()`) and `dom/list.rs::update`.

### 4D: `crates/raster` Concrete Shared Helpers & Vulkan Decomposition
- Extract concrete shared helpers on `Rasterizer` (damage resolution and fallback, pre-present preparation, post-present stats/retire) across `present_metal`, `render_offscreen`, `present_android_vulkan`, and `present_android_egl` without forcing a leaky `GpuBackend` trait.
- Refactor `android_vulkan.rs:910-1290`: extract `vk_result_to_status()` and replace the 10-tuple with a named `AcquiredFrame` struct (verify with `just android-build-check`).

### 4E: `crates/embedder/common` Encapsulation (Gated by `just vsync-check`)
- Encapsulate `RasterHost`'s 22 `pub(super)` fields behind explicit state transition methods (centralizing `Gpu::Flush -> Live/Dead`).
- Replace implicit `use super::` imports in `host.rs` submodules and move the two inline arms in `dispatch_command:1058-1087` into their command modules.
- Any change touching `host.rs`, `compositor_animation.rs`, `scheduler.rs`, or `surface_cmds.rs` must preserve the TLA+ vsync ownership model, pass `just vsync-check`, and keep file references in `.agents/skills/verify-vsync-ownership/SKILL.md` valid.
- Split `diagnostics/remote.rs:381-643` (22 RPCs by domain) and `trace_export.rs:536-824`; tighten `note_layers`/`set_profile` synchronization in `diagnostics/hub.rs`.

---

## 8. Phase 5 — Toolchain & Cross-Language FFI Debt (P2-P3)

- **5A (Bundler & CLI)**: Remove `BundleOptions: Default` in favor of an explicit constructor, deduplicate `assets_dir` resolution, replace `bundle.rs:843` JSX substring sniffing with extension/AST detection, and split `hot.rs::components`. Remove `cli`'s `set_current_dir` (13 `current_dir()` reads) and non-panic-safe `thread_local! BUILD_DIAGNOSTICS`, introduce typed `BuildTarget` and unified `IosConfig` device families, split `cli/src/test.rs::run_sources`, and evaluate extracting `crates/plugin-build` (2,726 lines).
- **5B (Cross-language FFI)**:
  - `embedder/macos/src/native.rs`: Thread an explicit `host` pointer through the C ABI (coordinating `impasto_macos.h`, `ImpastoHost.swift`, and [ImpastoExternalTexture.swift:222-225](../../crates/embedder/ios/host/ImpastoExternalTexture.swift#L222-L225)).
  - `packages/camera`: Thread host identity through Apple C and Android JNI callbacks, then migrate `SESSIONS` and `NEXT` together with two-window interleaved reporting and single-window close tests.
  - `embedder/android` `WINDOW_SESSIONS`: Keep the `HOSTS` handle map and tighten cleanup assertions on `detach` / Activity teardown.

---

## 9. Deferred / Baseline-Retained Items

| Item | Decision | Rationale |
|---|---|---|
| **X1 host slot / `SafeApplyBinding`** | Retain as baseline; benchmark-gated in Track 3B | No A/B proof of win; `closing` precedes `clear_host` |
| **X2 `opaque::RUNTIME_STATES`** | Retain registry and foreign-context guard | Required by QuickJS GC finalizers; TLS cache hit is lock-free |
| **4B `reconcile_array_keyed` RAII** | Retain manual free as baseline; experimental only | Must prove zero extra dup/alloc/footprint overhead |
| **`embedder/android` `HOSTS`** | Retain `jlong` handle table | Safer than raw JNI pointers against UAF/double-free; fix `WINDOW_SESSIONS` only |
| **`style::FontFamily` interner** | Defer | `TextStyle`/`InheritedText` derive `Copy` and `TextStyle::DEFAULT` is `const` |
| **`impasto::thread::ANDROID_PRIORITY_SETTER`** | Retain as process-level OS boundary | Runs in background thread-start hooks without `PluginContext` |
| **`crates/impasto-api` rename** | Keep name; clarify in rustdoc | CI enforces zero-dependency leaf crate shared by `bundler`, `engine`, and `runtime-js` |
| **`crates/raster` heavy `GpuBackend` trait** | Use concrete shared helpers on `Rasterizer` | Avoids leaking Metal/Vulkan/EGL/Offscreen differences into a trait |
| **SQLite `OPEN_DATABASES` / HTTP `DOWNLOADS` / `DiskImageCache`** | **Never split per session**; coordinate by canonical path | Prevents cross-window DB deletion, `.part` corruption, and cache write races |
