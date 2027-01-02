# Rendering Pipeline and Host Scheduling

Impasto separates script/layout execution from GPU rasterization so scrolling, native animations, and input-driven updates remain responsive across 60–120 Hz displays.

## Frame Pipeline

```text
Input / Vsync ──▶ ScriptCore (QuickJS + reactive graph + Taffy layout + Tree::record_layers)
                        │  immutable FrameOutput (Arc<LayerTree>, damage, IME, semantics, platform views)
                        ▼
                  SurfaceCore (FrameScheduler / CompositorMode handoff + SnapshotBuffer)
                        │
                        ▼
                  SharedRasterEngine (single GPU thread · Skia Graphite/Ganesh + SkParagraph)
                        │
                        ▼
                  Platform Present (Metal CAMetalLayer · Android Vulkan/EGL · experimental OHOS Vulkan/EGL)
```

1. **Recording & Retained Deltas** ([`crates/engine/src/tree/record`](../../crates/engine/src/tree/record)): `Tree` resolves styles, Taffy flexbox/grid layout, and `SkParagraph` shaping, then emits an immutable `Arc<LayerTree>` with retained picture caches and local damage metadata.
2. **Synchronous Input-to-Vsync Arming**: platform touch/pointer/wheel events arm the surface's virtual vsync synchronously on the input path before returning to the OS event loop, reducing input-to-present latency across iOS, macOS, Android, and experimental OHOS.
3. **Off-Thread Compositor (`CompositorMode`)** ([`crates/engine/src/host/multi_window/compositor.rs`](../../crates/engine/src/host/multi_window/compositor.rs)): when active scroll physics or `CompositorProgram` animations (`impasto/motion`) are eligible, `SharedRasterEngine` takes exclusive vsync ownership and renders directly at display refresh rate with zero UI-thread wakeups. On handoff or invalidation, `CompositorMode` atomically stops before UI re-arms vsync.
4. **Shared GPU Rasterizer** ([`crates/engine/src/host/multi_window/shared_raster.rs`](../../crates/engine/src/host/multi_window/shared_raster.rs), [`crates/engine/src/raster`](../../crates/engine/src/raster)): one `SharedRasterEngine` per `RuntimeCore` serves multiple `RenderSurfaceId`s, sharing the GPU device, glyph atlas, SkSL pipelines, and texture cache.

## Skia Backends (Graphite & Ganesh)

- **macOS & iOS**: Metal backend supporting Skia Graphite (default under `SkiaArchitecture::Auto` on capable GPUs) with automatic fallback to Skia Ganesh.
- **Android**: Vulkan 1.1+ (Graphite / Ganesh) with EGL/GLES 3.0 fallback.
- **HarmonyOS / OpenHarmony (`ohos`, experimental)**: Vulkan 1.1+ (`VK_OHOS_surface` / `OH_NativeBuffer`) and EGL/GLES 3.0 using a 24 MiB mobile picture cache cap and the optional prebuilt OpenHarmony 6.1.1-LTS Skia archive (`tools/ohos-skia/`).

Note: for v0.1.0, unverified GPU backend combinations and OHOS 6.1.1 remain marked experimental; embedders can explicitly select `SkiaArchitecture::Ganesh` or `SkiaArchitecture::Graphite` when needed.

## Formal Vsync Ownership Verification (`just vsync-check`)

Cross-thread display-link ownership between `FrameScheduler`, `CompositorMode`, `SurfaceCore`, `ScriptCore`, `SharedRasterEngine`, and the four OS vsync drivers is formally model-checked in TLA+ ([`tools/vsync-ownership/VsyncOwnership.tla`](../../tools/vsync-ownership/VsyncOwnership.tla)).

- **Coverage manifest** ([`tools/vsync-ownership/covered.sha256`](../../tools/vsync-ownership/covered.sha256), **10 covered files**):
  - `crates/engine/src/host/scheduler.rs`
  - `crates/engine/src/host/multi_window/compositor.rs`
  - `crates/engine/src/host/multi_window/surface_core.rs`
  - `crates/engine/src/host/multi_window/script_core.rs`
  - `crates/engine/src/host/multi_window/shared_raster.rs`
  - `crates/embedder/src/display_clock.rs`
  - `crates/embedder/src/android/vsync.rs`
  - `crates/embedder/src/macos/vsync.rs`
  - `crates/embedder/src/ios/vsync.rs`
  - `crates/embedder/src/ohos/vsync.rs`
- **Verified TLC baseline**: `53,051,119` states generated, `4,796,328` distinct states, search depth `43`, `0` invariant violations.
- **Commands**: run `just vsync-check` to execute TLC and `tools/vsync-ownership/check.sh --check-drift` (also part of `just boundaries`) to detect unmodeled edits to the 10 covered files.

## Related Documentation

- [Animation Architecture](animation-architecture.md)
- [Scrolling and Gestures](../guides/scrolling-and-gestures.md)
- [DevTools and Profiling](../guides/devtools-and-profiling.md)
- [Platform Targets](../guides/platforms.md)
