# Impasto Benchmark — 12 iOS Layouts & Motion

One unified Impasto application (`examples/bench/src/main.tsx`), one continuous cross-page user journey spanning all **12 classic iOS layouts**, and one global performance report.

## Unified Application & Connected 12-Layout Journey

Launch interactively on macOS:

```sh
just bench
```

The app opens on the **3×4 Types of iOS Layouts** live interactive overview matrix and connects all 12 production-grade business pages through shared state, navigation, scroll anchors, and Liquid Glass surfaces (`@impasto/glisse`):

1. **List (`List`)** — Mail inbox (`ListStore`, live `<SearchField>`, filter chips, FLIP inserts, horizontal swipe-to-action rows)
2. **Grid (`LazyVGrid`)** — Media library (`2/3/4` column toggle, `ArtworkCanvas` squircle tiles, favorite spring pop, shared favorites)
3. **Carousel (`ScrollView(.horizontal)`)** — App Store Today peeking carousel (`bindScroll` `PaintX` off-thread `CompositorScrollProgram` parallax & scale)
4. **Tab Bar (`TabView`)** — 4-tab iOS 26 Liquid Glass shell (`Today`, `Explore`, `Library`, `Search`) with content scrolling under the floating glass bar
5. **Sheet (`.sheet`)** — Vector map with multi-detent draggable sheet (`medium`/`large`/dismiss) driving background `scale`, `translateY`, `borderRadius`, and scrim dim
6. **Push (`NavigationStack`)** — 4-level project hierarchy with 30% background parallax, persisted subtasks, and interactive edge swipe-back (slow cancel vs fast commit)
7. **Sticky Header (`pinnedViews`)** — Pinned financial/directory `<List stickyIndices>` with per-row `<SparklineCanvas>`, filtering, and follow persistence
8. **Paging Feed (`.paging`)** — Full-screen vertical snap-paging feed with active-only `<Canvas>` wave synthesis, glass interaction rail, and comments drawer
9. **Bento (`Grid`)** — Asymmetric dashboard with partial-redraw hero waveform `<Canvas>`, `<MetricRingCanvas>`, time-range controls, and cross-page settings sync
10. **Form (`Form`)** — Inset grouped Settings (`<InsetCard>`, `<Switch>` parent-child disable, `<Slider>`, `<Stepper>`, `<DisclosureCard>`, HTTPS validation, Light/Dark theme)
11. **Card Stack (`DragGesture`)** — Free-drag peeking deck with derived rotation, stamps, generation-guarded interrupted throws, velocity inheritance, and Undo
12. **Stretchy Header (`.visualEffect`)** — Album detail page driven by `bindScroll(..., { axis: "y", includeOverscroll: true })` (`PaintY` off-thread `CompositorScrollProgram`) for negative rubber-band stretch + collapse into a floating Liquid Glass nav bar

Run headless behavioral & cross-page journey tests:

```sh
just bench-test
```

## Whole-App macOS Performance Gate (`examples/bench/jank/jank.py`)

Drives the unified Release app end-to-end with real host `Command::Pointer` / `Command::Input` events (`IMPASTO_INPUT_STDIN=1`), preserving every presented frame from startup to the final overview checkpoint without discarding warmup windows:

```sh
cargo build --release -p impasto-cli -p impasto-embedder-macos
just bench-jank --runs 3 --write
just bench-jank --runs 3
just bench-jank --stress heavy
just bench-jank --runs 1 --duration 600
just bench-jank --stall-probe 80
just bench-jank --json report.json
```

<a id="motion-lab"></a>

## Motion Lab

[![Two native recordings with a JS timer and a compositor animation in each window](../../docs/assets/motion-lab.webp)](../../docs/assets/motion-lab.mp4)

Run the same TSX scene twice from the repository root on macOS. Close the first window before starting the second.

```sh
just motion-lab
IMPASTO_DEDICATED_UI=1 just motion-lab
```

The [orange hand](src/motion-lab.tsx) samples elapsed time from a JS timer. A looping motion timeline drives the green hand. Both turn once every two seconds. Four seconds after mount, the demo arms a [100 ms busy loop](src/stall.tsx) and gives the status text 250 ms to render. Click **Block JS** to repeat. **Burst** runs five separate 100 ms callbacks with 100 ms breaks.

## Rust Engine, Reactive, Style & Runtime Microbenchmarks

```sh
just bench-rust
```

Process-tree startup latency, idle RSS, and artifact sizes:

```sh
python3 tools/bench.py startup --runs 5 --out /tmp/startup -- target/release/macos --js ...
python3 tools/bench.py run --rounds 3 --seconds 10 --out /tmp/idle -- target/release/macos --js ...
python3 tools/bench.py size --out /tmp/size cli=target/release/impasto host=target/release/macos
```
