# Platform Targets (macOS, iOS, Android, and Experimental HarmonyOS / OpenHarmony)

Each application keeps editable native shells in `macos/`, `ios/`, `android/`, and (optionally) `ohos/`, while `impasto sync` manages generated plugin bindings and build plans in `.impasto/`.

## v0.1.0 Release Support Matrix

| Target | v0.1.0 Status | Baseline & Runtime Entry |
|---|---|---|
| **Android** | Supported | API 26+ (Vulkan 1.1+ / EGL GLES 3.0) via 4-object `ImpastoActivity` / `ImpastoFragment` |
| **iOS** | Supported | iOS/iPadOS 15.0+ (Metal) via 4-object `ImpastoViewController` |
| **macOS** | Supported | macOS 13+ (Metal) via single-window default template (`ImpastoWindowController`) |
| **HarmonyOS / OpenHarmony (`ohos`)** | **Experimental** | OpenHarmony 6.1.1-LTS / Stage Model + `XComponent`; security redlines fixed, not part of v0.1.0 GA |
| **Multi-window migration & standalone embedded views** | **Experimental** | 4-object runtime core is live; cross-window script migration and standalone embedded surface hosting remain experimental in v0.1.0 |

Unverified GPU backend combinations and unverified native plugin platform paths are also treated as experimental for v0.1.0.

## Skia Renderer Selection (Graphite & Ganesh)

On macOS, iOS (Metal), Android, and experimental HarmonyOS / OpenHarmony (Vulkan 1.1+), the default `RasterOptions::architecture` setting (`SkiaArchitecture::Auto`) tries Skia Graphite on supported GPUs and falls back to Skia Ganesh if GPU or swapchain capabilities are unsupported or Graphite initialization fails (and on Android/OpenHarmony, falls back from Vulkan to EGL/GLES Ganesh if Vulkan 1.1+ is unavailable). Rust embedders can explicitly request `SkiaArchitecture::Ganesh` for compatibility or `SkiaArchitecture::Graphite` to require Graphite. After device initialization, `Rasterizer::active_skia_architecture()` reports the active renderer.

Building both Graphite and Ganesh renderers from source on macOS, iOS, and Android requires Ninja.

## macOS

- **Window config**: configure initial size, minimum size, title, and `autosave_name` in `app.toml` under `[macos.window]`.
- **Permissions & entitlements**: declare `[macos.usage_descriptions]` and `[macos.entitlements]` in `app.toml` and mirror signing entitlements in `macos/Runner.xcodeproj`.
- **Build & run**:
  ```sh
  impasto run -d macos
  impasto build macos
  ```
- **Repository verification**:
  ```sh
  cargo clippy --locked -p impasto-embedder -p impasto-dev-host --all-targets -- -D warnings
  cargo test --locked -p impasto-embedder -p impasto-dev-host
  just host
  ```

## iOS

- **Deployment target**: iOS/iPadOS 15.0+ (`aarch64-apple-ios` for devices; `aarch64-apple-ios-sim` / `x86_64-apple-ios` for simulators).
- **Default supported entry**: `ImpastoViewController` backed by the 4-object runtime (`ImpastoRuntime` / `ImpastoWindow` / `ImpastoSurface` / `ImpastoScriptContext`). Standalone embedded view hosting and cross-window script migration are experimental in v0.1.0.
- **Build & distribution**: supports simulator builds (`impasto build ios --ios-simulator`), device builds, signed `.xcarchive` (`impasto build ios-archive`), IPA export (`impasto build ipa --export-options ExportOptions.plist`), and static XCFramework embedding (`impasto build ios-xcframework`).
- **Full guide**: see [iOS Build & UIKit Embedding](../../crates/embedder/ios/README.md) for `[ios]` manifest fields, signing setup, `ImpastoHost` Swift embedding, and Swift plugin integration.
- **Repository verification**:
  ```sh
  just ios-build-check
  just ios-sim-test --debug --udid <UDID>
  ```

## Android

- **Toolchain**: JDK 17, Android SDK 35, NDK `28.2.13676358`, and Rust targets `aarch64-linux-android`, `x86_64-linux-android`.
- **Artifacts**: supports debug/release APK (`impasto build apk`), Android App Bundle (`impasto build appbundle`), and AAR + companion plugin AARs for embedding in existing Android apps (`impasto build aar`).
- **Signing**: release APKs/AABs read `IMPASTO_ANDROID_KEYSTORE`, `IMPASTO_ANDROID_STORE_PASSWORD`, `IMPASTO_ANDROID_KEY_ALIAS`, and `IMPASTO_ANDROID_KEY_PASSWORD` when set, otherwise producing unsigned artifacts.
- **Verification & 16 KB page-size check**: validate ABI coverage, ELF `LOAD` alignment, and uncompressed JNI zip alignment with `tools/check-android-package.py`.
- **Repository verification**:
  ```sh
  just android
  just android-build-check
  just android-device-test
  ```

## HarmonyOS NEXT / OpenHarmony (`ohos` — Experimental)

> **Experimental in v0.1.0:** OpenHarmony 6.1.1 support has its security and template hygiene redlines resolved, but remains experimental (excluded from the v0.1.0 GA matrix and standard Framework SDK archive; watch/live-reload and full `assemble` parity are not yet complete).

- **Security & template hygiene**:
  - `PermissionsPlugin` (`@impasto/permissions`) enforces **default-deny**: unknown or unmapped permission identifiers always return `"denied"`, and granted status requires an explicit `PERMISSION_GRANTED` result from `abilityAccessCtrl`.
  - App templates reference the synced host HAR via **relative paths** (`../.impasto/ohos/host` in `ohos/build-profile.json5` and `file:../../.impasto/ohos/host` in `ohos/entry/oh-package.json5`)—never machine-local absolute paths.
  - Template `ohos/build-profile.json5` omits invalid placeholder `signingConfig: "default"` references, and template `ohos/entry/src/main/module.json5` no longer hardcodes `ohos.permission.INTERNET`.
- **Toolchain**:
  1. Install the Rust target: `rustup target add aarch64-unknown-linux-ohos`.
  2. Install DevEco Studio (or the standalone OpenHarmony 6.1.1-LTS SDK with `native/`, `hvigorw`, `ohpm`, and `hdc`). Set `DEVECO_SDK_HOME` or `OHOS_NDK_HOME` if installed outside `/Applications/DevEco-Studio.app/Contents/sdk`.
  3. Verify your setup with `impasto doctor --platform ohos` and `impasto devices`.
- **Manifest (`[ohos]` in `app.toml`)**:
  - `[ohos]` uses strict schema validation (`deny_unknown_fields`) and accepts: `bundle_name`, `version_code`, `min_api_version` (must be `>= 12`), `abis` (`"arm64-v8a"` / `"x86_64"`), `permissions`, and `deep_links`.
  - Default app templates target `compatibleSdkVersion: "5.0.0(12)"` and `targetSdkVersion: "6.0.1(21)"`.
  - Scaffold a project with `impasto create my_app --platforms ohos` (or add `"ohos"` to `targets` and run `impasto sync --platform ohos`).
  - The ArkTS Stage host module lives in `@impasto/host` (`crates/embedder/ohos/host/`, staged into `.impasto/ohos/host`) and embeds Impasto inside `XComponent` + `NodeContainer`.
- **Build & run**:
  ```sh
  impasto sync --platform ohos
  impasto build hap          # unsigned/signed .hap (also supports: ohos-app, har)
  impasto run -d ohos        # or -d ohos:<serial>
  ```
- **Device signing**: HarmonyOS NEXT physical devices enforce signature verification on `hdc install`. Open `ohos/` in DevEco Studio and configure signing under `File -> Project Structure -> Signing Configs` before installing on a device.
- **Optional experimental prebuilt Skia archive (`tools/ohos-skia/`)**: Source checkouts include an optional ARM64 archive under [`tools/ohos-skia/0.159.0/`](../../tools/ohos-skia/0.159.0/) built with OpenHarmony 6.1.1-LTS (Graphite Vulkan + Ganesh GL/Vulkan + TextLayout). It is **not** shipped in the standard Framework SDK archive. [`tools/ohos-skia.py`](../../tools/ohos-skia.py) verifies its SHA-256 checksum and sets `SKIA_BINARIES_URL`.
- **Repository verification**:
  ```sh
  just ohos-engine
  just ohos-skia-check
  just ohos-build-check
  ```

## Cross-Compilation (CLI & Release Targets)

Impasto uses `zig` + `cargo-zigbuild` for Linux cross-compilation (pinned glibc 2.28 and static musl binaries), native Apple SDK cross-architecture compilation for macOS (`aarch64-apple-darwin` + `x86_64-apple-darwin` on Apple Silicon), and `cargo-xwin` (or native MSVC) for Windows.

- **Inspect local toolchain and targets**:
  ```sh
  just cross-doctor
  just cross-setup --all
  ```
- **Build and verify Linux CLI binaries from macOS or Linux**:
  ```sh
  just cross-cli x86_64-unknown-linux-gnu --release --verify
  just cross-cli aarch64-unknown-linux-gnu --release --verify
  just cross-cli x86_64-unknown-linux-musl --release --verify
  just cross-cli aarch64-unknown-linux-musl --release --verify
  ```
- **Build all Linux targets in one command**:
  ```sh
  just cross-linux-all --release
  ```
- **Verify and package a release archive locally**:
  ```sh
  tools/cross-build.sh build aarch64-unknown-linux-gnu --release --glibc 2.28 --verify --package-archive 0.1.0 --output-dir target/dist
  ```
- **Artifact contract**: `tools/verify-cross-artifact.py` checks ELF/Mach-O/PE architecture headers, enforces the Linux `GLIBC` version ceiling (default `2.28`) with no `libstdc++`/`libfontconfig` dynamic dependencies, and confirms `*-musl` binaries are statically linked.
