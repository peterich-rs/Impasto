# Examples

Each directory under `examples/` is a standalone Impasto project demonstrating part of the framework:

| Example | Description | How to Run / Verify |
|---|---|---|
| [`showcase`](showcase) | Unified 12-demo core showcase app covering counter, keymaps, Tailwind/styles, text selection, Canvas/Path2D, WGSL shaders, gestures, lists, overlays, physics, and collapsing headers | `just showcase`, `just showcase-test` |
| [`glisse`](glisse) | Interactive showcase for `@impasto/glisse` (the iOS 26 / macOS Tahoe Liquid Glass component library over live procedural WGSL wallpapers) | `just glisse`, `just glisse-test` |
| [`bench`](bench) | Core TSX benchmark workloads (`Grid`, `Rows`, `PositionalClasses`, 10k-row `JankBench`) and end-to-end 120Hz jank harness | `just bench-test`, `just bench-rust`, `just bench-jank` |
| [`gallery-solid`](gallery-solid) | Simulated market watchlist & interactive chart app exercising `List` virtualization, Canvas charts, deep links, and theming | `just host`, `just solid-app`, `just android`, `just ios-sim-test` |
| [`devtools-desktop`](devtools-desktop) | Standalone macOS DevTools workbench built with Impasto, featuring live frame timelines, Canvas charts, and Rust telemetry storage | `just devtools-desktop` or `impasto devtools` |
| [`native-order`](native-order) | Application-local Rust crate (`@app/order`) calling `impasto-http`, exposing resource objects and streams | `cargo run -p cli -- --project examples/native-order test` |
| [`native-camera`](native-camera) | Native camera preview, QR scanning, JPEG capture, and permissions on macOS, iOS, and Android | `cargo run -p cli -- --project examples/native-camera run` |
| [`media-webview-acceptance`](media-webview-acceptance) | Local video geometry fixtures, audio focus and native WebView input | `just media-build-check macos` (also accepts `ios` or `android`) |
