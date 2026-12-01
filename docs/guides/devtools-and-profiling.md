# DevTools and Profiling

Impasto ships both a standalone macOS DevTools workbench (`examples/devtools-desktop`) and a cross-platform browser client, backed by a bounded telemetry ring, Perfetto trace export, and headless raster microbenchmarks.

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

# Launch the legacy standalone HTML client in any browser (supported on Linux/macOS)
impasto devtools --html --port 8765
impasto devtools --html -d android --port 8765
impasto devtools --html -d ios:<UDID> --port 8765
```

Useful `impasto devtools` flags:

- `--source-root <path> --editor vscode|cursor|zed`: resolve Inspector links to local source files
- `--symbols build/app.sym`: symbolicate captured release JavaScript frames
- `--compiler <wasm-dir>`: load the offline Wasm TSX compiler (`bundler.js` + `bundler_bg.wasm`)
- `--local-port <port>`: pin the forwarded USB tunnel port (`adb forward` or `libusbmuxd` `iproxy`)

You can also pass `IMPASTO_DEVTOOLS_PORT` and a 32–128 char hex `IMPASTO_DEVTOOLS_TOKEN` manually when launching a debug build (release builds omit the DevTools listener unless built with the `embedder/devtools-server` feature).

## Telemetry Architecture

```mermaid
flowchart LR
    JS["JavaScript · Resources & Queues"] --> UI["Engine · UI Phases & Workload"]
    UI --> H["TelemetryHub · Frame & Span Rings"]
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
- `IMPASTO_TRACE_DETAIL=detailed`: include `TRACE`-level spans, Solid component/reactive flushes, `performance.mark`/`measure` user markers, and ~1 ms QuickJS checkpoint module stacks.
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
| **L1 Structural** | Deterministic draw calls, render passes, buffer/bind-group creations, upload bytes, layout & shaping counts | Automated assertions in `cargo test -p raster` and `just solid` |
| **L2 Paired A/B** | Encoding, submission, and GPU pass p50/p95 deltas between two checkouts on the same machine | `python3 tools/bench-compare.py /path/to/base /path/to/head --rounds 5 --out /tmp/ab.json` |
| **L3 Device Traces** | Cold start, 120 Hz scroll cadence, input-to-present latency, and mobile thermals | `tools/android-frame-trace.sh` (Perfetto) on Android; Xcode Instruments on macOS/iOS |

Run standalone release raster microbenchmarks with `just bench` (or `IMPASTO_BENCH_GPU=0 just bench` for CPU-only comparison). Each benchmark emits structured `IMPASTO_BENCH_JSON` lines with warmup/first-frame/p50/p95 metrics. Report hardware, OS version, refresh rate, DPR, and build mode alongside any performance measurements.
