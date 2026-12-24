# Impasto Benchmark Suite

Unified core component, styling, engine, and end-to-end jank benchmarks adapted from `longbridge/nsh`.

## TSX Workloads (`examples/bench/src/`)

- `grid.tsx` (`Grid`): 200 `TsButton` instances in a `Scroll` view; pressing `Bump` updates every title.
- `rows.tsx` (`Rows`): 1,000-row virtualized `List` with one `TsButton` per row.
- `positional.tsx` (`PositionalClasses`): 1,000 sibling views using `w-2 h-2 bg-red-500 odd:bg-blue-500` via `.map()` or `<Each>`.
- `jank.tsx` (`JankBench`): continuous animated spinner + pulse bar alongside a 10,000-row virtualized `List`, emitting `@@jank` phase markers.
- `main.tsx`: interactive launcher hub switching across all 4 workloads in one window.

Run headless tests:

```sh
just bench-test
```

## Motion Lab

[![Two native recordings with a JS timer and a compositor animation in each window](../../docs/assets/motion-lab.webp)](../../docs/assets/motion-lab.mp4)

Run the same TSX scene twice from the repository root on macOS. Close the first window before starting the second.

```sh
just motion-lab
IMPASTO_DEDICATED_UI=1 just motion-lab
```

The [orange hand](src/motion-lab.tsx) samples elapsed time from a JS timer. A looping motion timeline drives the green hand. Both turn once every two seconds. Four seconds after mount, the demo arms a [100 ms busy loop](src/stall.tsx) and gives the status text 250 ms to render. Click **Block JS** to repeat. **Burst** runs five separate 100 ms callbacks with 100 ms breaks. Either button cancels the scheduled first run. A single 500 ms callback exceeds the native host’s 128 ms callback budget.

On macOS 14 and later, the window display link runs on the AppKit main thread. By default, the host moves JS to that same thread after startup. The debug-only switch keeps JS on the initial UI thread. The display link can then keep feeding the raster thread while JS is busy, provided the scene is eligible for compositor playback. A global frame hook prevents that handoff.

The [recording](../../docs/assets/motion-lab.mp4) shows two macOS Metal debug runs aligned at the stall, first at normal speed and then at 0.05×. In the [DevTools sample](motion-lab.csv), the largest gap between consecutive presented frame timestamps was 100.8 ms by default and 11.1 ms with a dedicated UI thread. These numbers describe the recorded runs only.

To check the calculation, filter the DevTools frame stream to `presented` entries with `at_ms` between 4200 and 4400, sort by `at_ms`, then subtract consecutive timestamps within each run. The CSV retains the runtime's queue labels, `platform-ui` and `ui-boot`. The video is sampled separately from the display and has a lower frame rate.

## Rust engine, reactive, and style microbenchmarks

Run all release microbenchmarks.

```sh
just bench-rust
```

The recipe runs these ignored Rust tests.

- `engine` integration tests with `--features js`. `bench_components`, `bench_cold_start_bytecode`, `bench_positional_mount`, `bench_calls`, `bench_list_scroll`, `bench_list_scroll_8px`, `bench_gc_animation`, and `bench_dom_counts`.
- `engine` library test. `bench_list_rebuild_offsets`.
- `reactive` library test. `bench_reactive_updates`.
- `style` integration tests. `bench_tailwind_class_mount` and `bench_gradient_parse`.
- `style` library test. `bench_gradient_oklab`.

## End-to-End Jank Gate (`examples/bench/jank/jank.py`)

Uses `IMPASTO_FPS=1` (`impasto::startup first_frame` and 1-second `impasto::fps` summaries) with an awake macOS display:

```sh
cargo build --release -p impasto-cli -p impasto-embedder-macos
just bench-jank --runs 3 --write
just bench-jank --runs 3
```

## Cross-build comparison and process sampling

Compare two compiled `engine` `bench` test binaries across alternating rounds.

```sh
python3 tools/engine-bench-compare.py run BASE_BIN HEAD_BIN --rounds 5 --json /tmp/bench.json
python3 tools/engine-bench-compare.py table /tmp/bench.json --threshold 10
```

Use `tools/bench-compare.py` to compare CPU encode times for full and partial replay on a single GPU.

Sample process-tree startup latency, idle CPU and RSS, and binary or asset sizes.

```sh
python3 tools/bench.py startup --runs 5 --out /tmp/startup -- target/release/macos --js ...
python3 tools/bench.py run --rounds 3 --seconds 10 --out /tmp/idle -- target/release/macos --js ...
python3 tools/bench.py size --out /tmp/size cli=target/release/impasto host=target/release/macos
```
