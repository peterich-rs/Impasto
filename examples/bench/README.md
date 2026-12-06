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

## Rust Engine, Reactive & Style Microbenchmarks

Run all release microbenchmarks:

```sh
just bench-rust
cargo test --release --locked -p engine --lib bench_list_rebuild_offsets -- --ignored --nocapture
```

Included ignored tests:
- `engine` (`tests/bench.rs`, `--features js`): `bench_components`, `bench_positional_mount`, `bench_calls`, `bench_list_scroll`, `bench_gc_animation`.
- `engine` (`lib`): `bench_list_rebuild_offsets`.
- `reactive`: `bench_reactive_updates`.
- `style`: `bench_tailwind_class_mount`, `bench_gradient_parse`.

## End-to-End Jank Gate (`examples/bench/jank/jank.py`)

Uses `IMPASTO_FPS=1` (`impasto::startup first_frame` and 1-second `impasto::fps` summaries) with an awake macOS display:

```sh
cargo build --release -p cli -p embedder-macos
just bench-jank --runs 3 --write
just bench-jank --runs 3
```

## Cross-Build Comparison & Process Sampling (`tools/`)

Compare two compiled `engine` `bench` test binaries across alternating rounds:

```sh
python3 tools/engine-bench-compare.py run BASE_BIN HEAD_BIN --rounds 5 --json /tmp/bench.json
python3 tools/engine-bench-compare.py table /tmp/bench.json --threshold 10
```

Sample process-tree startup latency, idle CPU/RSS, and binary/asset sizes:

```sh
python3 tools/bench.py startup --runs 5 --out /tmp/startup -- target/release/macos --js ...
python3 tools/bench.py run --rounds 3 --seconds 10 --out /tmp/idle -- target/release/macos --js ...
python3 tools/bench.py size --out /tmp/size cli=target/release/impasto host=target/release/macos
```
