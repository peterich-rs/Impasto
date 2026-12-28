# Impasto Framework Phased Refactoring Plan

This plan is grounded in a workspace-wide source audit (21 crates under `crates/` and 24 plugin crates under `packages/`) and static call-chain verification. See [AGENTS.md](../../AGENTS.md) for the governing coding standards.

---

## 1. Core Engineering Principles (Especially for Rust / QuickJS FFI & Crate Boundaries)

1. **Correctness first, measured performance for selection**: Prove functional, memory, and ownership correctness first; then select among equivalent implementations using measured release A/B data on the same machine, toolchain, and interleaved runs. When performance is equivalent (within noise), prefer the simpler implementation with clearer ownership.
2. **Do not migrate solely to remove `unsafe`, remove global tables, or add wrappers**: Necessary `unsafe`, bare function pointers, and raw QuickJS APIs are acceptable. Keep the current implementation as baseline unless measured gains justify migration.
3. **Coordinate cross-window shared resources by canonical physical path**: Locks and leases guarding the same physical file or directory (SQLite databases with WAL/SHM/journal sidecars, image disk cache directories, HTTP `.part`/`.part.validator` resume targets) must be shared across contexts by canonical path and must never be split per window or session.
4. **FFI change verification baseline**:
   - **Correctness**: Cover exception propagation, getter re-entrancy, GC/finalizers, foreign-context isolation, VM teardown and recreation, thread handoff, shutdown cleanup, and early-return release paths.
   - **Performance and counters**: Measure allocations, value/atom dup counts, and free counts in separate runs (so instrumentation does not skew timing); reuse [bench_calls](../../crates/javascript/tests/session_bench.rs#L418), [bench_list_scroll](../../crates/javascript/tests/session_bench.rs#L611), and [bench_gc_animation](../../crates/javascript/tests/session_bench.rs#L706) plus targeted benchmarks for binding creation, repeated updates, and disposal; verify median and tail frame times on real UI scenes.
5. **Crate-creation discipline (0–1 new crate policy)**: The workspace already contains 47 crates (21 under `crates/` and 26 under `packages/`), and `tools/publish-crates.py` publishes the entire `impasto-cli` transitive closure to crates.io. **Do not create a new crate for internal organization alone.** Prefer submodules, narrow visibility, Cargo features, and CI boundary guards in [check-javascript-boundaries.py](../../tools/check-javascript-boundaries.py). Only extract a new crate when **all three** hold:
   - It breaks a measured `dev` `opt-level = 2` serial rebuild critical path (or removes heavy transitive dependencies);
   - It serves ≥ 2 distinct upstream consumers that do not need the rest of the crate;
   - Submodules + Cargo features cannot achieve equivalent isolation.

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

## 3. Batch 1 — First Batch of PRs (Completed in `d1251818`)

The initial stabilization work landed in three tightly scoped fixes (PR 1–3). Environment config migration folds into Phase 1A, cache coordination moves to its own PR keyed by shared scope, and scroll-physics / API changes are verified separately.

### PR 1 (Done): Fix `Host.paused` / `Inner.paused` State Drift
- **Change**: Removed `Host.paused` from [vm/mod.rs](../../crates/javascript/src/session/player/vm/mod.rs) and read `host.inner().paused.get()` as the single source of truth across `turns.rs`, `canvas.rs`, `canvas/controller.rs`, and `player/mod.rs`.
- **Verification**: Regression tests covering pause/resume between frames, reload while paused, timer/rAF callbacks, and Canvas callbacks.

### PR 2 (Done): Fix Inline-Hidden Gesture Dispatch (Keep Both Queues)
- **Change**: Kept `StyleEngine.gestures` and `InteractionState.pending` as separate queues and routed inline-hidden cancellation in [layout.rs](../../crates/engine/src/tree/layout.rs) to `self.style.push_gestures(gestures)`.
- **Verification**: Tests verifying immediate single cancel without further input and preserving ordinary pending events when layout hits `MAX_SETTLE_PASSES`.

### PR 3 (Done): Remove Dead `crates/engine/src/raster` Legacy Stubs
- **Change**: Removed constant/no-op `gpu_timings_*` and `resource_*` stubs in [raster/src/lib.rs](../../crates/engine/src/raster/mod.rs) and cleaned up all callers in `embedder/common` and `crates/engine/src/raster/tests/golden_suite/golden/mod.rs`.

---

## 4. Phase 1 — Rule 2 Embedder Boundary Cleanup & CI Guards (P0, 4 PRs)

### PR 1A (Done): Eliminate All Production Library `IMPASTO_*` Env Reads + Add CI Guard
- **`embedder/common`**: Replaced all 20 production env reads across `host/boot.rs`, `timing.rs`, `plugins.rs`, and `diagnostics/{store,telemetry,remote,discovery,snapshot}.rs` with explicit [`HostConfig`](../../crates/embedder/src/config.rs) (parsed at the platform boundary via `HostConfig::from_lookup(|k| std::env::var_os(k))`) attached to `Boot`. Removed `diagnostics/store.rs::start_trace` and `FpsReporter::from_env`.
- **`runtime-js`**: Removed `IMPASTO_TRACE` from [player/mod.rs](../../crates/javascript/src/session/player/mod.rs); macOS, iOS, and Android hosts inject tracing explicitly via `Session::set_trace`.
- **`impasto` network header redaction (kept release-build safety guard)**: Added `DiagnosticsSink::capture_raw_headers()` (default `false`) read by `RequestTrace` (covering both `packages/http` and `embedder/common/src/images/remote.rs`), while retaining `cfg!(debug_assertions)` inside [crates/embedder/src/plugin/network/mod.rs](../../crates/embedder/src/plugin/network/mod.rs) with tests covering mixed header casing, default redaction, debug opt-in, and forced release redaction.
- **CI guard**: Extended [check-javascript-boundaries.py](../../tools/check-javascript-boundaries.py) (`check_no_library_env_reads`) to forbid `std::env::var`/`var_os` in non-test source of `reactive`, `style`, `engine`, `javascript`, `runtime-js`, `impasto`, and `embedder/common`, with unit coverage in [test-repo-invariants.py](../../tools/test-repo-invariants.py).

### PR 1B (Done): Inject Pre-Boot Runtime Owner (X8) & Fix `install_panic_hook`
- **X8 (pre-boot ownership and shutdown order)**:
  - Replaced `static RT: OnceLock` / `rt()` / `handle()` in [rt.rs](../../crates/embedder/src/rt.rs) with an explicitly owned `WorkerPool` + `WeakWorkerPool` + `RuntimeLimits`, with deterministic `Drop` shutdown (`shutdown_background` on Tokio threads, `shutdown_timeout(250ms)` otherwise) in `WindowRuntime::finish` after UI/raster threads exit.
  - Replaced all 9 `rt()` call sites across `exec.rs`, `watchdog.rs`, `plugins.rs`, `host/image_loader.rs`, `diagnostics/remote.rs`, and `host/boot.rs`, and updated macOS, iOS (`ImpastoIOSWindowGroup` shares `WeakWorkerPool`), and Android (`shared_worker_pool()`).
  - **Verification**: Covered startup cancellation, startup failure, and continuing task execution on surviving windows after closing one window (`host::boot::tests`, `host::tests::closing_during_preparation`, and `impasto-embedder-macos`).
- **Panic hook**: Replaced `OnceLock<Option<Arc<DiagnosticsStore>>>` in [host/boot.rs](../../crates/engine/src/host/runtime/boot.rs) with `RwLock<Vec<Weak<DiagnosticsStore>>>` + `Once` so hubs are never leaked and multiple hosts receive panic events.

### PR 1C (Done): Deduplicate Platform Script Entry (X6, Keeping Bytecode Trust Boundary) & `Boot.plugins` (X7)
- **X6 (in `crates/runtime-js`, preserving `TrustedBytecode<'a>`)**:
  - Added borrowed `ScriptProgram<'a>`, `ScriptEntryOptions<'a>`, and `open_script_session(...)` in [crates/javascript/src/session/mod.rs](../../crates/javascript/src/session/mod.rs) while preserving `#![forbid(unsafe_code)]` and platform bytecode provenance checks.
  - Added `open_script_session_handles_missing_empty_and_non_empty_module_lists` in [runtime_modules.rs](../../crates/javascript/tests/runtime_suite/runtime_modules.rs) verifying `None`, `Some(&[])` (retains extensions, blocks built-ins for source and bytecode), and `Some(&["demo"])`.
- **X7**: Removed `PLUGINS: OnceLock<Installed>` from `embedder/common` and the duplicate `INSTALLED: OnceLock` wrapper on iOS; introduced `PluginBundle` (`verified` / `bundled`) on `Boot.plugins` across macOS, iOS, Android, and [cli/src/plugins/generated.rs](../../crates/cli/src/plugins/generated.rs). Also added `impasto-camera` to `crates/embedder/bundled`, removed the redundant direct `impasto-camera` dependency from `crates/cli`, and enforced bundled-plugin completeness via `check_bundled_plugins_complete` in [check-javascript-boundaries.py](../../tools/check-javascript-boundaries.py).

### PR 1D (Done): Coordinate `DiskImageCache` by Canonical Directory & Move `COLOR_CACHE`
- **`DiskImageCache`** ([disk_cache.rs](../../crates/engine/src/host/images/disk_cache.rs)): Coordinated the I/O lock, 32 fetch stripes, and `clear_gen` by **canonicalized cache directory** (`Weak<DirectoryLocks>`) with poison recovery, verified with concurrent clear/late write-back across two instances sharing one directory and independent concurrency across distinct directories.
- **`COLOR_CACHE`** ([paint.rs](../../crates/engine/src/canvas/paint.rs), [record.rs](../../crates/engine/src/canvas/record.rs)): Removed `thread_local! COLOR_CACHE`, moved `ColorCache` onto `Recorder`, and parsed `Gradient::add_color_stop` directly via `parse_color`.

- **Gate**: `just check` + `just devtools-desktop` + (when toolchains are available) `just ios-build-check` / `just android-build-check`.

---

## 5. Phase 2 — Plugin SDK & 24-Package Boundary Cleanup (P1, 3 PRs)

### PR 2A (Done): Decouple Test Executor from `is_hosted()` & Migrate Blocking Tasks with Cooperative Cancellation (X3)
1. **Separated execution backend from host identity**:
   - Added explicit `hosted: bool` and `PluginContext::new_unhosted(...)` in [context.rs](../../crates/embedder/src/plugin/context.rs) so `is_hosted()` no longer conflates a live `RuntimeBackend` with an application window host.
   - Implemented `RuntimeBackend` for `AsyncMethods` and exposed `testing::run_filtered_with_modules` (with `CloseOnDrop` calling `plugin_runtime.close()`) in [crates/cli/src/testing/mod.rs](../../crates/cli/src/testing/mod.rs), wiring both [quality/test/mod.rs](../../crates/cli/src/quality/test/mod.rs) and [cli/templates/test_host.rs](../../crates/cli/templates/test_host.rs) to construct modules with `PluginContext::new_unhosted`.
2. **Cooperative cancellation**:
   - Added `Runtime::spawn_blocking_linked` (linking request `CancelToken` with `Runtime::close()`) and exported `impasto::runtime::until_cancelled` in [runtime.rs](../../crates/embedder/src/plugin/runtime.rs), verified with `Barrier` tests for queued and in-progress cancellation.
   - Migrated all blocking sites in `packages/http` (5 sites, plus async `OpenWireStream` / `transfer::stream_async` / `download_async` with pre-commit `Barrier` cancel test, removing `static RT` and non-iOS `block_on` / `pollster`), `packages/image-picker` (2 sites), and `packages/sqlite` (2 sites, releasing transaction lease via `worker.drop_lease` on cancel).

### PR 2B (Done): Typed Channel Errors (X5), `websocket` Coupling (X4), `intl` Static Removal, and Shared Path Leases
- **X5**: Introduced typed `ChannelError` in [os_channel.rs](../../crates/embedder/src/plugin/os_channel.rs), removing `WINDOW_DETACHED` string matching across `os_plugin.rs`, `packages/permissions`, and all 3 platform `complete` handlers (`embedder/macos`, `embedder/ios`, `embedder/android`).
- **X4**: Added `impasto-connectivity` dependency to `packages/websocket/{rust/Cargo.toml, plugin.toml}` and replaced the raw `@impasto/connectivity` `NativePlugin` call with `impasto_connectivity::watch_status(&self.context)`.
- **`packages/intl`**: Removed `CONFIGURED` and `DECODED` `OnceLock` statics from [data.rs](../../packages/intl/rust/src/data.rs), storing decoded data per `Intl` instance (`IntlWithData` wrapper in `register_with_data`).
- **Shared path leases & ID counters**: Kept canonical-path shared leases for SQLite `OPEN_DATABASES` and HTTP `DOWNLOADS`/`JARS` with two-context contention tests (`packages/sqlite` and `packages/http`); moved instance-local `NEXT` onto `HttpPlugin.next_client_id` while keeping cross-native-boundary counters (and deferring `camera`'s `NEXT` to Phase 5B).

### PR 2C (Done): SDK Derive Macro & Shared Helpers
- Added `#[derive(ImpastoError)]` in [crates/impasto-macros/src/error.rs](../../crates/impasto-macros/src/error.rs) and replaced all 22 hand-written `impl ImpastoError` blocks across `packages/*`.
- Replaced all 3 duplicated `poll_fn` cancellation loops (`os_plugin.rs` + `packages/geolocator` 2 sites) with `impasto::runtime::until_cancelled`.
- Extracted `NativePlugin::is_suspended` / `NativePlugin::on_suspend` in [os_plugin.rs](../../crates/embedder/src/plugin/os_plugin.rs) for `packages/camera` and `packages/media-session`.
- Unified `From<NativePluginError>` via `NativePluginError::map_code` while preserving each package's JS/TS error-code contract (`"cancelled"`, `"platform"`, `"host-unavailable"`, `"io"`).
- **CLI plugin closure**: Gated `impasto-bundled-plugins` in [crates/cli/Cargo.toml](../../crates/cli/Cargo.toml) behind a default-enabled `bundled-plugins` Cargo feature (`--no-default-features` builds a slim CLI without compiling all 24 native plugins while keeping default workflows and `tools/publish-crates.py` intact).

- **Gate**: `just check` + `just showcase-test` + `just media-build-check macos`.

---

## 6. Phase 3 — `runtime-js` Model Cleanup + Benchmark-Gated FFI Track (P1)

### PR 3A (Done): Typed `EventKind` & Split `References`
- **Typed event kinds**: Added shared `#[repr(u8)] enum EventKind`, `EventPhase { Bubble, Capture }`, and `EventMask(u64)` in [event_kind.rs](../../crates/embedder/src/types/event_kind.rs), replacing hardcoded bit masks ([node/view.rs](../../crates/engine/src/tree/node/view.rs) `POINTER_KINDS`, `press.rs` bit 29, `wheel.rs` bit 30) and raw `i32` arithmetic in `turns.rs`/`bindings.rs` (`EventRoute` replacing `kind + 32`, `kind % 32`, `75/76`, `15 -> 22`).
- **Split `References`** ([vm/mod.rs](../../crates/javascript/src/session/player/vm/mod.rs)): Broke the 10-field struct into four cohesive sub-structs (`EventRouter`, `ImagePipeline`, `NavigationHooks`, `ShaderRegistry`) across all 32 access sites.

### Track 3B (Benchmark-Gated FFI Experiments — Keep Baselines by Default)
Following Section 1, **defer** full migration of these three items unless a dedicated PR proves correctness and measured release A/B improvement:
1. **X1 host lookup (`install_host` / `SafeApplyBinding`)**: Retain the host slot and bare `fn` pointer as baseline. Any experiment must time the full hot property-binding path ([reactive/renderer.rs](../../crates/javascript/src/runtime/quickjs/reactive/renderer.rs) -> [props.rs:99-110](../../crates/javascript/src/session/player/vm/dom/props.rs#L99-L110)) comparing current lookup, direct host context passing, and shared capturing callbacks. **Never gate upgrade on `closing`**: [vm/mod.rs:757-778](../../crates/javascript/src/session/player/vm/mod.rs#L757-L778) sets `closing` *before* `reactive::dispose_owner` (where JS cleanups call `dispose()` -> `releaseValue`); invalidation must remain aligned with the existing `clear_host` point and be covered by a JS cleanup regression test.
2. **X2 context lookup (`RUNTIME_STATES` / `owned_context`)**: Retain foreign-context validation and the GC registry ([opaque.rs:267-278](../../crates/javascript/src/runtime/quickjs/opaque.rs#L267-L278) hits the thread-local cache without taking a global lock). Only evaluate direct opaque access on internal paths that prove primary-context ownership and lifetime, benchmarking single-VM hits, multi-VM switches, and post-teardown invalidation separately.
3. **`store.rs::reconcile_array_keyed` RAII wrappers**: Retain manual `JS_FreeValue`/`JS_FreeAtom` as baseline; only experiment with local RAII after verifying zero extra `JS_DupValue`/`JS_DupAtom`, heap allocations, or per-item footprint across exception exits, ownership transfers, release order, and duplicate-key reconciliation.

---

## 7. Phase 4 — Rule 1 Core Control Flow, Cohesion & Standalone API Sign-Off (Done — 4A–4F / Waves 1–4)

### 4A (Done — Standalone API Sign-Off PR): Scroll Physics & `scroll_to`
- [engine/src/motion/mod.rs:863-877](../../crates/engine/src/motion/mod.rs#L863-L877) `ScrollPhysics::for_trackpad`: Replaced equality-with-default checks with explicit `Option` override fields.
- [scroll/program.rs](../../crates/engine/src/tree/scroll/program.rs) `scroll_to`: Replaced `(Option<f32>, Option<f32>)` and the `stiffness <= 0.0` instant-scroll sentinel with explicit `ScrollMotion::{Instant, DefaultSpring, Spring { stiffness, damping }}`.

### 4B (Done): `crates/style` & `crates/engine` Control Flow, Internal Contract Boundary, and `AuthoredProperties`
- **Engine contract/IR unidirectional boundary (done; 0 new crates; timing-gated `crates/scene` prerequisite)**:
  - `crates/engine/src/{scene,motion,text,session,input,semantics}` are strictly free of `crate::tree` dependencies (`PlatformViewPlacement`, `FrameRepaintBatch`, `NodeRepaintStats`, `RemoteOverlayConfig`, `PickedViewEvent`, `DevErrorOverlay` relocated into `scene`/`session` with `tree` re-exports preserved) and non-test `crates/engine/src/raster/src` + `crates/embedder/*/src` are free of `engine::tree`, enforced in [check-javascript-boundaries.py](../../tools/check-javascript-boundaries.py).
  - Only extract a single `crates/scene` crate later if `cargo build --timings` demonstrates that modifying `engine::tree` triggers unacceptable `opt-level = 2` serial rebuilds of `raster` and `embedder`.
- **Style & Engine structural decomposition (done)**: Split `crates/engine/src/style/{css.rs, effects.rs, tailwind/mod.rs}` into focused submodules (`css/{mod,color,gradient,clip_filter,tests}.rs`, `effects/{mod,clip,gradient,filters,motion,tests}.rs`, `tailwind/{mod,class_list,parser}.rs`), split `crates/engine/src/tree/style.rs` into `tree/style/{mod,resolve,transitions,projection,tests}.rs`, tracked authored longhands and physical masks in `crates/style`, and merged authored style subproperties without `|| view.x != defaults.x` fallback heuristics.
- Sunk subsystem methods off `impl Tree` onto `StyleEngine`, `MotionScrollEngine`, `InteractionState`, `RepaintTracker`/`RemoteOverlayState`, `DebugState`, and `SceneState`, converging `crates/engine/src/tree/` from 37 `impl Tree` blocks to 12 thin facades (max 1 per file).

### 4C (Done): `crates/reactive`, `crates/javascript`, & `crates/runtime-js` Control Flow & File Decomposition
- Split `crates/javascript/src/reactive/mod.rs` (2,663 lines) into `graph/{mod,arena,owner,schedule,async_ops}.rs` and unified the shared preamble in `reactive::run_computation`.
- Performed submodule splits for `crates/javascript/src/runtime/quickjs/reactive/` (`mod.rs`, `objects.rs`, `natives.rs`, `renderer.rs`) and `store/` (`mod.rs`, `proxy.rs`, `mutate.rs`, `reconcile.rs`, `produce.rs`, `gc.rs`), and deduplicated QuickJS `Host::call` exception routing via `route_current_exception` (including the `keep_abort` fix).
- Decomposed `runtime-js`: split [player/mod.rs](../../crates/javascript/src/session/player/mod.rs) (`ime.rs`, `input.rs`, `session.rs`, `pipeline.rs`), [vm/protocol/mod.rs](../../crates/javascript/src/session/player/vm/protocol/mod.rs) (`style.rs`, `props.rs`, `media_input.rs`, `physics.rs`), [dom/list/](../../crates/javascript/src/session/player/vm/dom/list/mod.rs) (`mod`, `state`, `parse`, `diff`, `update`, `bind`, `pool`, `range`, `store`) with transactional `update()`, and [tests/mod.rs](../../crates/javascript/src/session/tests/mod.rs), and moved `JsSession::input`'s read-only guard to `engine::text::Edit::is_read_only_safe()`.

### 4D (Done): `crates/engine/src/raster` Playback Decomposition, Concrete Shared Helpers & Vulkan Cleanup
- Split `crates/engine/src/raster/playback.rs` (3,010 lines) into cohesive submodules under `crates/engine/src/raster/playback/` (`mod.rs`, `shadow_cache.rs`, `commands.rs`, `primitives.rs`, `text.rs`, `filters.rs`, `tests.rs`) preserving all `pub(crate)` entry points.
- Extracted concrete shared helpers across [present.rs](../../crates/engine/src/raster/present.rs) and [submit.rs](../../crates/engine/src/raster/submit.rs) with completion-plan lease safety, without forcing a leaky `GpuBackend` trait.
- Split [vulkan/](../../crates/engine/src/raster/vulkan/mod.rs) (`external_memory`, `swapchain`, `wsi`) with three-stage recovery and [metal/](../../crates/engine/src/raster/metal/mod.rs) (`import`, `present`, `slices`, `timing`).

### 4E (Done): `crates/engine/src/host` Encapsulation (Gated by `just vsync-check`)
- Encapsulated `RasterEngine`'s state behind explicit transition methods, extracted inline `dispatch_command` arms into their command modules, and replaced implicit `use super::` imports.
- Preserved the TLA+ vsync ownership model (`just vsync-check` passing) and kept `.agents/skills/verify-vsync-ownership/SKILL.md` aligned with `HEAD`.
- Split [diagnostics/remote/](../../crates/engine/src/host/diagnostics/remote/mod.rs) (`session_rpc`, `frame_rpc`, `trace_rpc`, `ui_rpc`, `net_rpc`) and [diagnostics/trace_export/](../../crates/engine/src/host/diagnostics/trace_export/mod.rs) (`builder`, `frames`, `spans`, `intern`), and tightened `note_layers`/`set_profile` synchronization in `diagnostics/store.rs`.

### 4F (Done): Module-Level Hotspot Decomposition & `impl Tree` Convergence (Waves 1–4)

To eliminate the remaining 1,500–2,400-line monoliths and the cognitive load of **37 `impl Tree` blocks** (0 new crates; submodules + narrow re-exports + split-borrow contexts):

- **Convergence pattern for `impl Tree`**:
  1. Sink pure single-subsystem methods off `impl Tree` onto `MotionScrollEngine`, `DebugState`/`RepaintTracker`, `InteractionState`, `SceneState`, and `StyleEngine`.
  2. Replace internal cross-field `impl Tree` helpers with explicit split-borrow contexts (`HitCtx<'a>`, `RecordCtx<'a>`, `ScrollCtx<'a>`) so read/write field boundaries are enforced by Rust's borrow checker.
  3. Merge duplicate `impl Tree` blocks within the same file (`scroll.rs`, `text.rs`, `semantics.rs`, `scroll_rules.rs`, `record/retained.rs`) and restrict `impl Tree` to outer facade methods (target achieved: **12** facade `impl Tree` blocks).

- **Wave 1 (Foundations — Done)**:
  - **PR-A (Done — Phase 3A)**: Added typed `#[repr(u8)] enum EventKind` + `EventPhase` + `EventMask(u64)` in [event_kind.rs](../../crates/embedder/src/types/event_kind.rs) and `EventRoute` in [bindings.rs](../../crates/javascript/src/session/player/vm/bindings.rs); split `References` in [vm/mod.rs](../../crates/javascript/src/session/player/vm/mod.rs) into `EventRouter`, `ImagePipeline`, `NavigationHooks`, and `ShaderRegistry`.
  - **PR-B (Done — `embedder/common` image pipeline convergence)**: Split `images.rs` into [images/mod.rs](../../crates/engine/src/host/images/mod.rs) (`types`, `assets`, `cache`, `upload`, `disk_cache`, `remote`, `animated`, `aliases`), migrated `host/image_loader.rs` into [images/service/mod.rs](../../crates/engine/src/host/images/service/mod.rs) (`jobs`, `pipeline`, `tests`) behind `ImageSink` (zero `crate::host` imports in `images/`), and wired `InboxImageSink` in [host/cache_cmds.rs](../../crates/engine/src/host/runtime/cache_cmds.rs).
  - **PR-C (Done — `crates/cli` domain layout)**: Reorganized the 38 flat files under `crates/cli/src/` into acyclic domain directories (`project/`, `plugins/`, `platforms/{android,ios}/`, `workflow/`, `quality/`, `diagnostics/`), extracting `project/ios_config.rs` to break the `ios` ↔ `app`/`sync`/`build` cycle, and split `project/migrate/` and `workflow/plan/`.

- **Wave 2 (`crates/engine/src/tree/` hotspot decomposition & `impl Tree` reduction — Done)**:
  - **PR-D (Done — `tree/node/` + `tree/hit/`)**: Split `node.rs` (1,872 lines) into [node/mod.rs](../../crates/engine/src/tree/node/mod.rs) (`types`, `payload`, `geom`, `arena`, `view`); split `hit.rs` (1,550 lines) into [hit/mod.rs](../../crates/engine/src/tree/hit/mod.rs) (`math`, `traversal`, `ancestors`, `tests`) using read-only `HitCtx<'a>`.
  - **PR-E (Done — `tree/store/`)**: Split `store.rs` (1,646 lines) into [store/mod.rs](../../crates/engine/src/tree/store/mod.rs) (`create`, `mutate`, `reconcile`, `retire`, `query`) with a single facade `impl Tree`.
  - **PR-F (Done — `tree/scroll/`)**: Consolidated `scroll.rs` (2,036 lines) + `scroll_rules.rs` (508 lines) into [scroll/mod.rs](../../crates/engine/src/tree/scroll/mod.rs) (`motion_list`, `physics`, `chain`, `pull`, `program`, `tick`, `rules`), reducing 4 `impl Tree` blocks to 1 (and merging duplicate `impl Tree` blocks in `text.rs` and `semantics.rs`).
  - **PR-G (Done — `tree/record/`)**: Moved the 10 node paint-property setters out of `record/mod.rs` (1,618 lines) into [paint_props.rs](../../crates/engine/src/tree/paint_props.rs); split `record/{state,paint_prep,pictures,tests}.rs` and converted `flat.rs`, `layers.rs`, `retained.rs`, and `pictures.rs` off `impl Tree`, reducing 5 `impl Tree` blocks in `record/` to 1 (overall `impl Tree` count reduced from 37 to 29, then converged to 12 in Wave 4).
  - **PR-H (Done — `tree/list/driver/`)**: Split `tree/list/driver.rs` (2,388 lines) into [driver/mod.rs](../../crates/engine/src/tree/list/driver/mod.rs) (`types`, `diff`, `window`, `layout`, `viewability`) and extracted 4 linear stage helpers in `tick` (`refresh_window`, `reconcile_slots`, `sync_sticky_pin`, `record_range_and_viewability`).

- **Wave 3 (`runtime-js` list & mobile embedder alignment — Done)**:
  - **PR-I (Done — `runtime-js/dom/list/`)**: Split `dom/list.rs` (1,938 lines) into [dom/list/](../../crates/javascript/src/session/player/vm/dom/list/mod.rs) (`mod`, `state`, `parse`, `diff`, `update`, `bind`, `pool`, `range`, `store`) and made `update()` transactional with counters.
  - **PR-J (Done — `embedder/android` alignment with `embedder/macos`)**: Split `app.rs` (1,556 lines) into [app/](../../crates/embedder/src/android/app/mod.rs) (`mod`, `bridge`, `services`, `lifecycle`, `surface_state`, `ime`, `assets`, `hardware_frame`) and `app/entrypoints.rs` (1,532 lines) into [app/jni/](../../crates/embedder/src/android/app/jni/mod.rs) (`mod`, `lifecycle`, `surface`, `input`, `ime`, `textures`, `dev`, `a11y`) (preserving `android/src/vsync.rs` path for `just vsync-check`).
  - **PR-K (Done — `embedder/ios` alignment with `embedder/macos`)**: Split `bridge.rs` (1,287 lines) into flat modules (`vsync.rs`, `events.rs`, `services.rs`, `textures.rs`, `dev.rs`, `host.rs`, `bundle.rs`, `compositor.rs`, `decode.rs`, `input.rs`, `surface.rs`, and thin `ffi.rs` matching `include/impasto_ios.h`).

- **Wave 4 (Regression prevention & documentation — Done)**:
  - **PR-L (Done)**: Hardened the Rust lexical scanner, 3-valued `#[cfg(...)]` evaluator, and grouped `use` flattener in [check-javascript-boundaries.py](../../tools/check-javascript-boundaries.py); added `check_impl_tree_budget` (max 12 / max 1 per file), `check_embedder_images_boundary`, and `check_non_test_file_line_budget` (1,500-line ceiling with `crates/javascript/src/bundler/jsx.rs: 1653` sole ratchet allowlist); added full invariant unit tests in [test-repo-invariants.py](../../tools/test-repo-invariants.py); finalized `sync_commit` in [SKILL.md](../../.agents/skills/verify-vsync-ownership/SKILL.md); and updated [entropy-reduction.md](./entropy-reduction.md).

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
| **`crates/engine/src/raster` heavy `GpuBackend` trait** | Use concrete shared helpers on `Rasterizer` | Avoids leaking Metal/Vulkan/EGL/Offscreen differences into a trait |
| **SQLite `OPEN_DATABASES` / HTTP `DOWNLOADS` / `DiskImageCache`** | **Never split per session**; coordinate by canonical path | Prevents cross-window DB deletion, `.part` corruption, and cache write races |
| **`crates/js-host` new crate** | Do not split; keep in `crates/javascript` | Top-level `#[cfg(feature = "runtime")]` already isolates `dep-info` rebuilds; splitting adds a crates.io package with zero build win |
| **`crates/embedder-{diagnostics,images}` new crates** | Do not split; keep as submodules in `crates/engine/src/host` | Single consumer family (3 platform hosts); note `devtools-server` cannot make `tokio-tungstenite`/`devtools-protocol` Cargo-optional while `#[cfg(any(debug_assertions, feature = "devtools-server"))]` auto-enables them in debug builds without changing dev CLI/build flags |
| **`crates/plugin-build` new crate** | Defer until a second consumer exists | Currently consumed only by `crates/cli`; keep as cohesive internal modules |
| **`crates/scene` new crate** | **Do not extract (measured)** | `cargo build -p impasto-embedder-macos --timings` measured `engine::tree` body edit (8.10s total: `engine` 7.24s, pipelined `raster` 0.42s / `embedder` 1.22s / `embedder-macos` lib 0.53s all finish by 2.61s) and `.rmeta` edit (13.20s total: `engine` 12.02s, pipelined `raster` 0.38s / `embedder` 1.39s / `embedder-macos` lib 0.71s all finish by 3.06s). Extracting `crates/scene` saves 0.0s on the critical path; keep the CI-enforced unidirectional boundary (`check_engine_tree_boundaries`) inside `crates/engine` with 0 new crates |
