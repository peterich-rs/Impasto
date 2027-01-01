# Plugins and Native Rust Modules

Impasto applications start from `src/main.tsx` (or `src/main.<platform>.tsx` when a platform-specific entry exists). Applications can expose private native modules under `@app/*` from a local `rust/` crate, and share reusable capabilities through packages declared in `app.toml` under `[dependencies]`.


Use `"impasto"` (and `"impasto/motion"`, `"impasto/canvas"`, `"impasto/debug"`) for core UI, animations, Canvas 2D, and diagnostics. Official capability packages under `packages/*` are independent packages and are **not** bundled into the Framework SDK—declare them in `app.toml` via `{ path = "..." }` or `{ git = "...", tag = "..." }` (legacy `"builtin"` declarations have been removed).

## Application vs. Plugin Structure

Run `impasto create demo --with-rust` (or `impasto init-rust` inside an existing app) to add an application Rust crate. Run `impasto create my-plugin --plugin --platforms ios,android` (or include `macos`, experimental `ohos`) to scaffold a standalone plugin with Rust bindings, runnable headless tests, and a host `example/` app wired to `{ path = ".." }` for end-to-end native verification (`cd my-plugin/example && impasto run`).

The camera plugin has Android, iOS, macOS, and experimental HarmonyOS / OpenHarmony (`ohos/`) projects. See [`packages/camera`](../../packages/camera).

```text
packages/camera/
├── plugin.toml
├── package.json
├── tsconfig.json
├── src/index.tsx
├── rust/
│   ├── Cargo.toml
│   └── src/
├── android/
│   ├── settings.gradle.kts
│   ├── build.gradle.kts
│   ├── consumer-rules.pro
│   └── src/main/
├── apple/
│   ├── Sources/ImpastoCamera/
│   ├── ios/
│   │   └── Package.swift
│   └── macos/
│       └── Package.swift
└── ohos/                      # Experimental
    ├── oh-package.json5
    └── src/main/ets/
```

### `plugin.toml`

```toml
[plugin]
platforms = ["ios", "macos", "android", "ohos"]
min_impasto_version = "0.1.0"

[rust]
path = "rust"

[android]
path = "android"
package = "dev.impasto.plugins.camera"
plugin_class = "CameraPlugin"

[ios]
path = "apple/ios"
package = "ImpastoCamera"
module = "ImpastoCamera"
plugin_class = "CameraPlugin"
usage_description_keys = ["NSCameraUsageDescription"]

[macos]
path = "apple/macos"
package = "ImpastoCamera"
module = "ImpastoCamera"
plugin_class = "CameraPlugin"
usage_description_keys = ["NSCameraUsageDescription"]

[ohos]
path = "ohos"
package = "@impasto/camera-ohos"
plugin_class = "CameraPlugin"

[android.permissions]
"android.permission.CAMERA" = ["@impasto/camera/native#openCamera"]
```

- `package.json`'s `exports` points to the public TypeScript entrypoint, which imports the native ESM specifier (e.g., `@impasto/camera/native`) exposed by Rust.
- Package names map deterministically to Cargo crates, Rust identifiers, and Gradle modules:

| Impasto Package | Cargo Crate | Rust Import | Gradle Module |
|---|---|---|---|
| `@impasto/permissions` | `impasto-permissions` | `impasto_permissions` | `:impasto_permissions` |
| `@acme/ble-peripheral` | `acme-ble-peripheral` | `acme_ble_peripheral` | `:acme_ble_peripheral` |
| `my-plugin` | `my-plugin` | `my_plugin` | `:my_plugin` |

### Platform Integration & Permission Pruning

- **Android**: plugins use standard Gradle Library modules (referencing host types via `compileOnly(project(":impasto-host"))`). Permissions declared under `[android.permissions]` map each permission to `<native_specifier>#<export>` entries (or `[]` for plugin-init permissions). Release builds merge only permissions reachable from live imports; namespace/object imports or Rust-to-Rust calls preserve associated permissions conservatively.
- **Apple (iOS / macOS)**: plugins use Swift Packages depending on `ImpastoHost` as needed. `impasto sync` generates a local `ImpastoGeneratedPlugins` umbrella package under `.impasto/darwin/<platform>/`. Applications declare usage descriptions and entitlements in `app.toml` (and matching `Runner` Xcode targets).
- **HarmonyOS / OpenHarmony (experimental)**: ArkTS plugins live in `ohos/` (`oh-package.json5` depending on `@impasto/host`, staged into `.impasto/ohos/host` via relative paths). `@impasto/permissions`'s `PermissionsPlugin` defaults to `"denied"` for any unknown or ungranted permission.
- **Scoped capabilities**: `[plugins."@impasto/permissions"]` supports `enabled = ["camera", "photos"]` to lock enabled capabilities across debug and release builds (filtering linked SwiftPM products and generated Android manifests). Set `android_bluetooth_never_for_location = true` to emit `neverForLocation` on Bluetooth scan permissions.
- **Unified TLS**: owned Rust networking plugins (`@impasto/http`, `@impasto/websocket`) and engine remote image loading share `rustls` (`aws_lc_rs`) + `webpki-roots` across all targets (see [Unified Network & TLS Stack](../architecture/network-tls-stack.md)).

## Exporting Rust Modules to JavaScript

Plugins and application Rust crates depend on the `impasto` SDK crate rather than `impasto-engine`, `impasto-embedder`, or `impasto-javascript` directly:

```rust
#[impasto::module(name = "Orders", specifier = "@app/orders")]
struct Orders;

#[impasto::export]
impl Orders {
    pub fn count() -> u32 {
        42
    }
}

pub fn register(registrar: &mut impasto::PluginRegistrar) {
    registrar.add(Orders::plugin());
}
```

- Use `object = true` to export a singleton object alongside named functions.
- Use `#[derive(ImpastoType)]` for data structs/enums, `#[derive(ImpastoEvents)]` for typed events, and `#[impasto::object]` for managed resource handles.
- `#[impasto::export]` supports sync, async, main-thread, blocking, and backpressured stream methods.
- Metadata extraction runs on the host machine, while `init` runs when a window starts. Gate platform-specific symbols with `cfg(target_os)` or `cfg(impasto_metadata)`.

### Host Primitives (`PluginContext`)

| Primitive | Purpose |
|---|---|
| Scheduling & cancellation | `Runtime` provides async, blocking, and main-thread executors; track work with `Task` and `CancelToken` |
| Sandboxed directories | `AppPaths` provides documents, app data, cache, and temp directories |
| State & lifecycle | Read lifecycle state, window focus, cold-start URLs, restoration state, and shared window state (`Subscription` auto-unsubscribes on drop) |
| Platform host handle | Android plugins access `Activity` / `View` and activity/permission/intent callbacks via `ImpastoHost` and `impasto::os::android`; Apple plugins access the active controller or window via `ImpastoHost` |
| Native channels | `NativeChannel` for one-shot requests and `NativeEventChannel` (`subscribe_latest`) for native platform event streams |
| Native composition | External texture registry for camera/video frames and Platform View protocol for embedding native views |
| Window extensions & telemetry | Share per-window Rust services via `insert_extension` / `extension`; emit diagnostics via `DiagnosticsSink` |

Continuous events use package-prefixed topics (e.g., `@impasto/connectivity/status`), with `@impasto/events/start` and `@impasto/events/stop` lifecycle hooks on the platform side.

## Cross-Package Rust Dependencies

Add independent first-party or third-party Rust-backed plugins with `impasto add @impasto/http --path <path> --rust` (or `--git <url> --tag <tag> --rust`), or declare them directly in `rust/Cargo.toml`:

```toml
[dependencies]
impasto = { version = "0.1.0", registry = "impasto" }

[target.'cfg(any(target_os = "android", target_os = "ios"))'.dependencies]
impasto-permissions = { version = "0.1.0", registry = "impasto" }
```

Running `impasto sync` generates a local Cargo index under `.impasto/cargo/index/` and `[patch.impasto]` overrides pointing to resolved SDK and plugin sources. Dependencies are validated across the closure, topologically ordered for window initialization (so dependent plugins see extensions registered by upstream plugins), and wired into `.impasto/cargo/Cargo.toml` for IDE support.

Reference examples:
- [`examples/native-order`](../../examples/native-order): app-local Rust calling `impasto-http`, resource objects, and streams.
- [`examples/native-camera`](../../examples/native-camera): Swift and Kotlin camera bridges, QR scanning, JPEG capture, and `ExternalTexture`.
- [`packages/storage`](../../packages/storage): workspace plugin whose private `mmkv-sys` crate wraps a vendored C/C++ library (`cc` + `cxx-build`), paired with native Apple Keychain / Android Keystore master-key encryption.
- `@impasto/permissions/testing`: permission mocking inside `impasto test`.

## C/C++ Plugins (`packages/storage`)

Plugins that wrap a C or C++ library keep the native `-sys` crate next to the public entry crate (`packages/<name>/rust/<name>-sys`, `packages/<name>/rust/impasto-<name>`) and point `[rust].path` in `plugin.toml` at the entry crate. In-tree, both are root workspace members so `cargo fmt`, `cargo clippy`, and `cargo test` cover them with one invocation and one `Cargo.lock`; the `-sys` crate stays out of the local registry because only the entry crate is indexed. The same layout works as an isolated workspace in a third-party repo.

- **Fast host metadata extraction**: When `impasto sync` or host tooling runs with `--cfg impasto_metadata`, `build.rs` skips C/C++ compilation (`CARGO_CFG_IMPASTO_METADATA`) and the `-sys` crate compiles lightweight FFI stubs while preserving exact public Rust/TypeScript signatures.
- **C++ runtime linking**: Use `link-cplusplus = { version = "1.0", features = ["nothing"] }` and `.cpp_link_stdlib(None)` so `-sys` crates control C++ runtime linkage uniformly:
  - **Android**: Export `CC_<triple>`, `CXX_<triple>`, `AR_<triple>`, `CARGO_NDK_PLATFORM`, and `CARGO_NDK_SYSROOT_PATH` in Gradle (`CargoImpasto`), and copy NDK `libc++_static.a` and `libc++abi.a` into an isolated `OUT_DIR` subdirectory so `libimpasto.so` stays single-`.so` with zero `libc++_shared.so` dependency.
  - **Apple (iOS / macOS)**: Link `-lc++` explicitly (`cargo:rustc-link-lib=c++`) and set platform deployment target flags on C/C++ and assembly compile units.
- **Secure master keys + MMKV**: On Apple (`Security.framework`) and Android (`AndroidKeyStore` AES-256-GCM), `@impasto/storage` protects per-store 256-bit master keys in platform hardware-backed storage to key AES-256 encrypted MMKV instances (`openSecureStorage`), alongside direct small-secret helpers (`keychain`).

### Image providers and external frames

A plugin can register a window-scoped image provider with `context.images().register_scheme(scheme, provider)`. Keep the returned subscription for as long as the scheme should be active. A replacement registration takes precedence and dropping an older subscription leaves the replacement active. A registered `https` provider receives requests before the built-in HTTPS fetcher.

Implement `impasto::image::ImageProvider` to return encoded image bytes, straight-alpha RGBA pixels, or a live external texture key such as `external:native_1`. The request includes the layout target in physical pixels, display density and a cancellation token. For a live texture, supply an ownership guard when the cache entry should keep the producer alive. Several URIs can refer to the same producer. Reloading one URI releases its guard and preserves the other bindings.

External frame geometry describes the correction still needed after capture or decode. Pixel aspect ratio is the width of a source pixel divided by its height. The renderer applies the aspect ratio before rotating clockwise and then mirroring in display coordinates. Use identity geometry for square-pixel frames that the producer has already oriented. Updating geometry on a paused texture reuses its GPU storage.

On Apple, register the texture with `makeExternalTexture(named:)` and pass ready Core Video buffers to `update(_:orientation:pixelAspectRatio:)`. BGRA and bi-planar 8-bit YUV frames can be sampled directly on the host's Metal device. Keep producer storage immutable until the host releases its retain. The producer mailbox retains one pending buffer and allows three prepared frames in flight. Call `setGeometry(orientation:pixelAspectRatio:)` to correct a paused frame, and unregister the producer when closing its session.

On Android, query `ImpastoView.supportsHardwareTextures` when choosing the preview size. Hardware import requires API 33+, a compatible Vulkan device, an uncropped buffer, and a signaled fence. The maximum producer dimensions are 4096 by 4096. Software readback is limited to 2,073,600 pixels, including when an individual hardware frame fails to import. An oversized rejected frame leaves the previous valid frame on screen.

The DevTools frame record reports `external_direct_import`, `external_gpu_convert`, `external_cpu_readback`, and `external_rejected`. Counts cover producer imports and readbacks on the raster host. Rendering the same producer under additional image-provider aliases does not add imports.
