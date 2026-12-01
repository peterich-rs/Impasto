# Examples

Each directory under `examples/` is a standalone Impasto project demonstrating part of the framework:

| Example | Description | How to Run / Verify |
|---|---|---|
| [`gallery-solid`](gallery-solid) | Simulated market watchlist & interactive chart app exercising `VirtualList`, Canvas charts, scroll compositor tracks, routing, and theming | `just host`, `just solid-app`, `just android`, `just ios-sim-test` |
| [`workflow-studio`](workflow-studio) | Node-graph desktop/mobile canvas workbench exercising pan/zoom, wire rendering, inspectors, and GPU benchmarks | `just studio-host` |
| [`devtools-desktop`](devtools-desktop) | Standalone macOS DevTools workbench built with Impasto, featuring live frame timelines, Canvas charts, and Rust telemetry storage | `just devtools-desktop` or `impasto devtools` |
| [`native-order`](native-order) | Application-local Rust crate (`@app/order`) calling `impasto-http`, exposing resource objects and streams | `cargo run -p cli -- --project examples/native-order test` |
| [`native-camera`](native-camera) | Native camera preview, QR scanning, JPEG capture, and permissions on macOS, iOS, and Android | `cargo run -p cli -- --project examples/native-camera run` |
| [`media-webview-acceptance`](media-webview-acceptance) | Local video geometry fixtures, audio focus and native WebView input | `just media-build-check macos` (also accepts `ios` or `android`) |
| [`android-acceptance`](android-acceptance) | Mobile acceptance suite for deep links, task restoration, scoped permissions, 16 KB alignment, and Android `Fragment` embedding | See [`android-acceptance/README.md`](android-acceptance/README.md) |
