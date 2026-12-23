# DevTools and Profiling

Impasto ships a standalone macOS DevTools workbench (`examples/devtools-desktop`), backed by a bounded telemetry ring, Perfetto trace export, and headless raster microbenchmarks.

## Launching DevTools

Attach DevTools directly when launching a debug app:

```sh
impasto run --devtools
```

Or launch the client separately and attach to a running macOS, Android, or iOS debug session:

```sh
# Launch the macOS desktop workbench (auto-discovers local and USB sessions)
impasto devtools
impasto devtools --attach <PID|android:<serial>|ios:<UDID>>
```

You can also pass `IMPASTO_DEVTOOLS_PORT` and a 32–128 char hex `IMPASTO_DEVTOOLS_TOKEN` manually when launching a debug build (release builds omit the DevTools listener unless built with the `embedder/devtools-server` feature).

## In-app inspector

Add `@impasto/devtools` as a built-in dependency in `app.toml`. Call `installDevtools()` from your app's `mount` callback on hosts with DevTools enabled. The launcher opens the console, network and performance pages, view inspector, and layout diagnostics. The Gallery uses `launcher: false` and opens the inspector from Settings. Run `just test-ts` for the in-app tests and `just devtools-desktop` for the macOS workbench checks.

## Telemetry Architecture

```mermaid
flowchart LR
    JS["JavaScript · Resources & Queues"] --> UI["Engine · UI Phases & Workload"]
    UI --> H["DiagnosticsStore · Frame & Span Rings"]
    R["Raster · Resources & Async GPU Timestamps"] --> H
    P["Embedder · Vsync, Present & IO"] --> H
    UI --> S["OS Profiler"]
    P --> S
    H --> T["Perfetto Trace (.pftrace)"]
    H --> B["Benchmarks & Inspect"]
    H --> D["In-App DevTools"]
    H --> W["Out-of-Process DevTools"]
```

- **Ownership**: `javascript` reports runtime counters, `engine` reports UI phases and scene counts, `raster` reports encoding/resource counts and async GPU timestamp samples, and `embedder/common` correlates them under a monotonic host nanosecond clock and process-local frame ID + GPU device generation.
- **Bounded storage**: frame summaries (up to 1,024 per capture) and timeline spans across 5 lanes (`Platform`, `UI`, `Raster`, `IO`, `GPU`) live in bounded rings. GPU samples start as `Pending` and backfill asynchronously when timestamp readback completes.

### Telemetry Levels (`IMPASTO_TELEMETRY`)

| Level | Behavior |
|---|---|
| `off` | Release default. Budget-boundary logging only; hot paths skip telemetry rings and GPU queries. |
| `counters` | Debug default. Bounded frame ring with scheduling, UI, Raster, and atlas counters. |
| `gpu` | Enables GPU timestamp capability at device creation and records per-pass GPU timings continuously. |

## Perfetto Trace Capture

Capture a startup-to-steady-state trace (~5 s) on any host:

```sh
IMPASTO_TRACE=/tmp/impasto-trace.pftrace just host
```

Optional flags:
- `IMPASTO_TRACE_DETAIL=detailed`: include `TRACE`-level spans, component and reactive flushes, `performance.mark`/`measure` user markers, and ~1 ms QuickJS checkpoint module stacks.
- `IMPASTO_TRACE_GPU=0`: disable GPU timestamp queries during capture.

Output paths must end in `.pftrace` and can be opened directly in [ui.perfetto.dev](https://ui.perfetto.dev) or exported from the DevTools Capture view. For release builds, remap QuickJS stacks to TSX source positions with:

```sh
impasto symbolicate build/app.sym --trace raw.pftrace --output mapped.pftrace
```

Verify trace structure locally against a pinned Trace Processor binary via `IMPASTO_TRACE_PROCESSOR=/path/to/trace_processor tools/check-trace-export.sh`.

## Performance Regression & Benchmarking

Impasto separates performance measurement into three tiers:

| Tier | What It Measures | How to Run |
|---|---|---|
| **L1 Structural** | Deterministic draw calls, render passes, buffer/bind-group creations, upload bytes, layout & shaping counts | Automated assertions in `cargo test -p impasto-raster` and `just test-ts` |
| **L2 Paired A/B** | Headless CPU encode p50/p95 and draw counts for matched full and partial redraw | `python3 tools/bench-compare.py --rounds 5 --out /tmp/ab.json` |
| **L3 Device Traces** | Cold start, 120 Hz scroll cadence, input-to-present latency, and mobile thermals | `tools/android-frame-trace.sh` (Perfetto) on Android; Xcode Instruments on macOS/iOS |

The paired benchmark warms each path before timing 120 frames per round and alternates the encode order. Run it on a host with a working raster GPU. You can pass one or two checkout paths that contain the harness. The results measure CPU encoding and draw calls on a persistent headless target. Use device traces to measure GPU tile loads and window presentation.

Window surfaces use full redraw. A persistent headless target can reuse the previous scene revision if the dirty rectangle covers at most 55% of the target and the scene supports direct output. A new or stale target, a format conversion, and effects with unverified sampling bounds require a full redraw. The frame record reports `partial_redraw` and `damage_area_pct` as the actual encoding decision and written percentage.

Frames with a compositor block include the reason and any associated view IDs. The Frames inspector can highlight the blocking view or the related motion. A global frame callback links to the frame's JS & reactive tab.
