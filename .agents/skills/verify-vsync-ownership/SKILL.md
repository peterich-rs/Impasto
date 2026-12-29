---
name: verify-vsync-ownership
description: "Formally verify Impasto's cross-thread display-link/vsync ownership, FrameScheduler, CompositorMode handoff, frame scheduling, and surface retirement protocol with TLA+/TLC. Use whenever changing vsync routing, FrameScheduler, CompositorMode, FramePipeline, surface open/retire, or lifecycle pause/resume in crates/engine/src/host or crates/embedder."
---

# Verify vsync ownership

This skill checks the cross-thread protocol that transfers display-link / vsync ownership between the UI thread (`FrameScheduler`, `UiEngine`) and the Raster thread (`CompositorMode`, `RasterEngine`) across the platform `Vsync` token gate.

## Properties verified

Each invariant states one promise and the user harm prevented when it breaks:

- **`SingleVsyncOwner`**: `FrameScheduler` on UI and `CompositorMode` on Raster never hold armed/expected vsync tokens at the same time; breaking this lets both threads overwrite the platform clock's pending callback slot or race on frame production, causing double-paced renders or missed frames.
- **`NoOrphanedUiToken`**: Whenever `FrameScheduler` considers a UI token armed, that exact token is still pending on the platform clock, in-flight in the vsync router, or queued in `Inbox`; breaking this leaves UI waiting indefinitely for a vsync callback that can never arrive, freezing input and UI updates until pause/resume.
- **`NoOrphanedCompositorToken`**: Whenever `CompositorMode` expects a Raster token, that exact token is still pending on the platform clock, in-flight in the router, queued on Raster, or actively rendering; breaking this halts compositor-driven scrolling or animations mid-flight without handing ownership back to UI.
- **`CompositorOwnershipConsistent`**: Whenever `CompositorMode` expects a token, `UiEngine.compositor.generation` matches `CompositorMode.active.generation`, and once `CompositorMode` clears `expected` on handoff, a `CommitCompositorState` command for that generation sits in `Inbox`; breaking this leaves UI thinking Raster owns vsync after Raster stopped, permanently blocking UI rendering.
- **`NoOrphanedPrefetch`**: A list window stays in `Preparing` only while its UI turn can publish or clear it. An early return clears the window while Raster retains vsync.
- **`NoDeadlock`**: Except when the finite token budget is exhausted in an idle drained state (`BoundReached`), the protocol never reaches a state where no thread or vsync step can proceed; breaking this catches cross-thread stalls across surface retirement, pause/resume, and compositor handoff.

## Coverage record & content-hash baseline

Drift detection compares the SHA-256 content hash of each covered file against [covered.sha256](../../../tools/vsync-ownership/covered.sha256), rather than tracking a git commit SHA. This stays valid across squash merges, rebases, cherry-picks, and shallow clones, and flags the exact file(s) that changed.

Covered files and symbols:

- `crates/engine/src/host/scheduler.rs`: `FrameScheduler` (`request`, `accept`, `finish`, `cancel`, `armed`, `token_armed`, `busy`)
- `crates/engine/src/host/runtime/compositor_animation.rs`: `CompositorMode` (`begin`, `cancel`, `cancel_callback`, `continue_callback`, `route`, `frame`, `handoff`, `activate`, `stop`)
- `crates/engine/src/host/runtime.rs`: `FramePipeline` (`is_busy`, `admit`, `submit`, `complete`), `Link::begin_destroy`, `on_command`, `dispatch_command`, `end_frame`, `refresh_wake`, `arm`, `UiEngine::cancel_vsync`
- `crates/engine/src/host/runtime/boot.rs`: `bind_vsync_routing`, `Shell::retire_surface_on_raster`, `Inbox::bind` call site
- `crates/engine/src/host/runtime/raster_engine.rs`: `RasterEngine` (`can_present_compositor`, `retire_surface`, `open_surface_target`, `flush_gpu`, `resume_gpu_after_submit`, `mark_gpu_dead`, `resume_and_rearm_surface`, `clear_installed_scene`), `RasterPort`, `raster_frame`
- `crates/engine/src/host/runtime/frame_cmds.rs`: `handle`, `deadline`, `prefetch_compositor_window`, `commit_compositor_state`, `wake`, `frame`
- `crates/engine/src/host/runtime/ui_frame.rs`: `on_frame`, `submit_frame`, `finish_raster_frame`
- `crates/engine/src/host/runtime/session_cmds.rs`: `handle` (`Command::Development` / `development` / `update_source`), `lifecycle` (pause/resume)
- `crates/engine/src/host/runtime/surface_cmds.rs`: `retire`, `did_retire`, `ready`, `retry`, `open`, `apply`
- `crates/engine/src/host/queue.rs`: `Inbox` (`take_work`, `has_pending`, `discard_surface`, `admits_surface`)
- `crates/engine/src/host/multi_window/surface_core.rs`: `SurfaceCore` (`on_vsync_tick`, `on_script_frame`, `abort_script_frame`, `FrameTicket`, `attach_script`, `detach_script`, `evict_script`, `on_present_complete`, `on_script_disposed`, `cancel_armed_vsync`, `arm_vsync`)
- `crates/engine/src/host/multi_window/script_core.rs`: `ScriptCore` (`tick_frame`, `deliver_command_batch`, `reserve_attach`, `finish_attach`, `detach_from_surface`, `try_handoff_to_platform_ui`, `finish_pending_handoff`, `close_inner`)
- `crates/embedder/src/display_clock.rs`: `WindowDisplayClock`, `SurfaceVsync` (`request_frame_with_rate`, `cancel_if_token`, fan-out dispatch)
- `crates/embedder/src/android/vsync.rs`: `FrameClock` (`on_vsync`, `publish`, `request_frame_with_rate`, `cancel_if_token`)
- `crates/embedder/src/macos/vsync.rs`: `WindowClock` / `WindowTarget` (`tick`, `request_frame_with_rate`, `cancel_if_token`)
- `crates/embedder/src/ios/vsync.rs`: `DisplayLink` (`frame`, `request_frame_with_rate`, `cancel_if_token`)
- `crates/embedder/src/ohos/vsync.rs`: `OhosFrameClock` / `OhosVsyncDriver` (`on_vsync`, `publish`, `request_frame_with_rate`, `cancel_if_token`, `update`, `on_callback`)

### Check whether a change touches covered code

Run:

```sh
tools/vsync-ownership/check.sh --check-drift
```

Also check for new callers or moved functions touching `FrameScheduler`, `CompositorMode`, `Vsync::request_frame_with_rate`, `Vsync::cancel_if_token`, or `UiEngine::compositor.generation`.

## How to run

Run TLC against [VsyncOwnership.tla](../../../tools/vsync-ownership/VsyncOwnership.tla) and [VsyncOwnership.cfg](../../../tools/vsync-ownership/VsyncOwnership.cfg):

```sh
just vsync-check
```

[check.sh](../../../tools/vsync-ownership/check.sh) resolves a working Java 11+ binary (without failing on broken shims), caches and SHA-256-verifies `tla2tools.jar` `v1.7.4` (`936a262061c914694dfd669a543be24573c45d5aa0ff20a8b96b23d01e050e88`), and runs TLC in a temporary `metadir` so no `states/` directory stays in the tree.

Read every TLC result with the pstack `/statechart` skill so any invariant violation is surfaced as its shortest path in plain words (and passing runs can be summarized or inspected cleanly).

## Interpreting failures & updating the model

When TLC fails:

1. Walk every state transition in the counterexample against the current Rust code using the line/function comments in [VsyncOwnership.tla](../../../tools/vsync-ownership/VsyncOwnership.tla).
2. **Real bug**: Every step in the trace can occur in the Rust implementation. Report the counterexample in the code's words (function names, threads, lock/atomic ordering) and fix the Rust code (or report the finding if read-only). **Never** weaken an invariant or add an unrealistic guard to silence a real bug.
3. **Model drift**: An action in the trace is impossible in the current Rust code because a guard, lock scope, command path, or atomic step intentionally changed. Update [VsyncOwnership.tla](../../../tools/vsync-ownership/VsyncOwnership.tla) to describe the new code faithfully, re-run [check.sh](../../../tools/vsync-ownership/check.sh) to confirm it passes, AND temporarily break the new guard in a scratch variant to prove the check still fails on a real violation before reverting the scratch break.
4. **Update baseline hashes**: Run `tools/vsync-ownership/check.sh --update-baseline` to refresh [covered.sha256](../../../tools/vsync-ownership/covered.sha256) **only after** confirming that [VsyncOwnership.tla](../../../tools/vsync-ownership/VsyncOwnership.tla) accurately models every covered file and [check.sh](../../../tools/vsync-ownership/check.sh) passes cleanly.

## Scope, bounds & exclusions

- **Bounds**: `MaxUiTok = 3` (up to 3 UI tokens), `MaxRasterTok = 3` (up to 3 Raster compositor tokens), `MaxAttachGen = 3` (script attach/detach generations), and `FramePipeline` single-frame in-flight gating `in_flight: bool` (matching TLA+ `uiFramesInFlight \in 0..1`).
- **Last verified baseline**: Passing (`44,450,035` states generated, `4,395,648` distinct states, search depth `43`, including `UiAcceptScriptFrame` / `UiCompleteScriptFrame` / `UiDropStaleScriptTick` / `UiDetachScript` / `UiAttachScript` / `DetachedOwnsNoVsync`, Android/OHOS `primedByTouch` / `consumedOrder` invalidation, OHOS `OhosFrameClock` / `OhosVsyncDriver`, and `raster_engine.rs` hardware image materialization; covered file hashes recorded in [covered.sha256](../../../tools/vsync-ownership/covered.sha256)).
- **Not covered**:
  - Single-threaded `RasterPort::Local` rendering and `FrameScheduler::prepare_next`.
  - Platform-specific Objective-C/Kotlin/Swift display-link internals below the Rust `Vsync` trait (`CADisplayLink`, `Choreographer`, iOS `DisplayLink`).
  - Image-readiness retries and races between installing a ready list window and starting a replacement window. Preparation is bounded to one turn per Raster token.
  - `SwitchableTaskRunner` UI/Platform boot-thread handoff (`MigratedUi`).
  - Wall-clock timing, frame jitter, `WakeTimer` deadlines, and `FrameCadence` refresh-rate hints.
