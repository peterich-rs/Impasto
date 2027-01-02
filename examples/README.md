# Examples

Each directory under `examples/` is a standalone Impasto project demonstrating part of the framework. Examples declare first-party packages explicitly via `{ path = "../../packages/..." }` in `app.toml`.

| Example | Description | How to Run / Verify |
|---|---|---|
| [`showcase`](showcase) | Unified 12-demo core showcase app covering counter, keymaps, Tailwind/styles, text selection, Canvas/Path2D, SkSL shaders, gestures, lists, overlays, physics, and collapsing headers | `just showcase`, `just showcase-test` |
| [`studio`](showcase/src/studio) | Interactive SkSL sculptures with three materials, drag rotation and animated transitions | `just studio`, `just showcase-test` |
| [`glisse`](glisse) | Interactive showcase for `@impasto/glisse` (the iOS 26 / macOS Tahoe Liquid Glass component library over live procedural SkSL wallpapers) | `just glisse`, `just glisse-test` |
| [`sakuga`](sakuga) | Interactive showcase for `@impasto/sakuga` (native motion, spring physics, and foreground VFX layers) | `just sakuga`, `just sakuga-test` |
| [`bench`](bench) | Unified 12-layout iOS benchmark & end-to-end 120Hz jank harness plus Motion Lab | `just bench`, `just bench-test`, `just bench-rust`, `just bench-jank` |
| [`gallery`](gallery) | Simulated market watchlist & interactive chart app exercising `List` virtualization, Canvas charts, deep links, and theming | `just host`, `just gallery-test`, `just android`, `just ios-sim-test` |
| [`devtools-desktop`](devtools-desktop) | Standalone macOS `Impasto DevTools.app` workbench (distributed/built independently from the SDK), featuring live frame timelines, Canvas charts, and Rust telemetry storage | `just devtools-desktop` or `impasto devtools` |
| [`native-order`](native-order) | Application-local Rust crate (`@app/order`) calling `impasto-http`, exposing resource objects and streams | `cargo run -p impasto-cli -- --project examples/native-order test` |
| [`native-camera`](native-camera) | Native camera preview, QR scanning, JPEG capture, and permissions on macOS, iOS, and Android | `cargo run -p impasto-cli -- --project examples/native-camera run` |
| [`media-webview-acceptance`](media-webview-acceptance) | Local video geometry fixtures, audio focus and native WebView input | `just media-build-check macos` (also accepts `ios`, `android`, or experimental `ohos`) |
