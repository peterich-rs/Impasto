# Rendering Pipeline and Host Scheduling

Impasto's UI queue executes scripts, layout, and display-list recording into an immutable `LayerTree`. The Raster queue consumes committed trees, reuses installed `CompiledPicture` entries keyed by `PictureId` and generation, and renders to the platform surface ([submission](../../crates/raster/src/submission.rs), [output](../../crates/raster/src/compositor/output.rs)).

WGSL shaders are validated at build time via Naga and target Metal (macOS/iOS), Vulkan/GLES (Android/Linux), or DX12 via wgpu.

## Design Rules

- **Single primary path per primitive**: text uses Swash bitmap glyph atlases only (no runtime CPU MSDF, vector outline fallback, or dual-source LCD subpixel branches); rectangles, shadows, and gradients use sequential instanced batching (no spatial reorderers, Early-Z depth splitting, or persistent `RenderBundle` caches); Canvas paths use a single rasterization path.
- **Host responsiveness over micro-optimizations**: avoid extra CPU complexity, intermediate caches, or abstraction layers when GPU render time is well below the frame budget.

## Four-Stage Frame Pipeline

1. **Prepare** ([`glyph_prepare.rs`](../../crates/raster/src/compositor/glyph_prepare.rs), [`atlas.rs`](../../crates/raster/src/atlas.rs))
   - Images decode on an I/O queue and upload on Raster.
   - Glyph preparation walks visible layers, pictures, scope chunks, and glyph bounds. Swash rasterizes grayscale or color bitmaps at physical font size and subpixel offset.
   - A per-frame CPU budget (`2 ms` steady state, `5 ms` cold first frame) bounds preparation; missing glyphs beyond the budget spill to Rayon and retry on completion while the previous frame remains on screen.
2. **Collect** ([`draw_list.rs`](../../crates/raster/src/compositor/draw_list.rs), [`canvas.rs`](../../crates/raster/src/compositor/canvas.rs))
   - A single draw-order traversal culls against clips and writes a flat `DrawList` referencing pipelines, bind groups, clips, and meshes by compact integer indices. Adjacent compatible instances merge.
   - Canvas paths use pre-generated Lyon meshes (convex paths draw directly with anti-aliased edges; complex fills and masks use MSAA resolve on demand).
3. **Encode** ([`passes.rs`](../../crates/raster/src/compositor/passes.rs))
   - Standard sRGB frames encode directly into a single main `RenderPass` with zero offscreen overhead.
   - Effects requiring offscreen work (blur, backdrop blur, blend/opacity groups, masks, color conversions) borrow transient textures from `AttachmentPool` on demand and return them once sampled. Late drawable acquisition defers acquiring the swapchain texture until known offscreen passes finish encoding.
4. **Present** ([`ui_frame.rs`](../../crates/embedder/common/src/host/ui_frame.rs))
   - Raster submits uploads and command buffers.
   - UI tracks a two-frame in-flight pipeline and coalesces pending scene/reload updates whenever Raster is busy.

## Cold Start and Handoff

Platform threads prepare the window, input routing, and display-link callbacks while `ui-boot` evaluates the JS entry and Raster initializes in parallel ([`task_runner.rs`](../../crates/embedder/common/src/task_runner.rs), [`host.rs`](../../crates/embedder/common/src/host.rs), [`vm.rs`](../../crates/javascript/src/runtime/quickjs/vm.rs)). After the first `LayerTree` submission, UI hands off to the platform main thread at a task boundary: pending timers preserve their original absolute deadlines and cancellation handles, and QuickJS refreshes its C stack limit before adopting platform frame budgets.

Steady-state input arrives before UI runs its frame. Both UI and Raster carry distinct `FrameToken`s on display callbacks so vsync cancellations only affect the matching token. Eligible scroll and opacity tracks are sampled directly on Raster at display cadence (see [Scrolling and Gestures](../guides/scrolling-and-gestures.md)).

## Diagnostics and Visual Verification

Only the following rendering diagnostic environment switches are permitted (enforced by `just boundaries`):

- Pipeline switches: `IMPASTO_PREWARM`, `IMPASTO_LATE_ACQUIRE`, `IMPASTO_PARALLEL_PREPARE`, `IMPASTO_GPU_VALIDATE`
- Surface switches: `IMPASTO_SURFACE_COLOR`, `IMPASTO_SURFACE_LATENCY`, `IMPASTO_PRESENT_MODE`

Verification commands:

```sh
cargo test --locked -p raster   # Draw semantics and pixel tests
just raster-golden              # GPU golden image regression tests
just host                       # macOS window smoke check (supports IMPASTO_DUMP=/path/to/frame.png)
```
