# Platform Targets (macOS, iOS, Android, HarmonyOS / OpenHarmony)

Impasto currently targets macOS 13+ (Metal), iOS 15+ (UIKit / Metal), Android API 26+ (GLES / Vulkan), and HarmonyOS NEXT / OpenHarmony API 13+ (Vulkan / GLES via Stage Model + XComponent). Each application maintains editable platform shells in `macos/`, `ios/`, `android/`, and `ohos/` while `impasto sync` manages generated plugin bindings in `.impasto/`.

## Skia renderer selection (Graphite & Ganesh)

On macOS, iOS (Metal), Android, and HarmonyOS / OpenHarmony (Vulkan 1.1+), the
default `RasterOptions::architecture` setting (`SkiaArchitecture::Auto`) tries
Skia Graphite on supported GPUs and falls back to Skia Ganesh if the GPU or
swapchain capabilities are unsupported or Graphite initialization fails (and on
Android/OpenHarmony, falls back from Vulkan to EGL/GLES Ganesh if Vulkan 1.1+ is
unavailable). Rust embedders can request `SkiaArchitecture::Ganesh` for
compatibility or `SkiaArchitecture::Graphite` to require Graphite. After device
initialization, `Rasterizer::active_skia_architecture()` reports the active
renderer. Building both Graphite and Ganesh renderers from source on macOS, iOS,
and Android requires Ninja; ARM64 OpenHarmony links against the vendored
Graphite + Ganesh prebuilt archive.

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
  cargo clippy --locked -p impasto-embedder-macos --all-targets -- -D warnings
  cargo test --locked -p impasto-embedder-macos
  just host
  ```

## iOS

- **Deployment target**: iOS/iPadOS 15.0+ (`aarch64-apple-ios` for devices; `aarch64-apple-ios-sim` / `x86_64-apple-ios` for simulators).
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
- Run `just android-device-test` for the Android host acceptance cases. The Gallery provides a complete Android Runner example.
- **Repository verification**:
  ```sh
  just android
  just android-build-check
  just android-device-test
  ```

## HarmonyOS NEXT / OpenHarmony (`ohos`)

- **Minimum API baseline**: HarmonyOS NEXT / OpenHarmony API 13+ (`aarch64-unknown-linux-ohos`), sharing the unified Vulkan 1.1+ (`VK_OHOS_surface` + `VK_OHOS_external_memory` / `OH_NativeBuffer`) and EGL/GLES 3.0 raster backends with Android.
- **Toolchain**:
  1. Install the Rust target: `rustup target add aarch64-unknown-linux-ohos`.
  2. Install DevEco Studio (or the standalone OpenHarmony SDK with `native/`, `hvigorw`, `ohpm`, and `hdc`). Set `DEVECO_SDK_HOME` or `OHOS_NDK_HOME` if installed outside `/Applications/DevEco-Studio.app/Contents/sdk`.
  3. Verify your setup with `impasto doctor --platform ohos` and `impasto devices`.
- **Manifest & scaffolding**:
  - Configure `[ohos]` in `app.toml` (`bundle_name`, `module_name`, `ability_name`, `compatible_sdk_version`, `target_sdk_version`, `permissions`, `deep_links`, `version_code`, `version_name`).
  - Scaffold a new project with `impasto create my_app --platforms ohos` (or add `"ohos"` to `targets` and run `impasto sync --platform ohos`).
  - The ArkTS Stage host module lives in `@impasto/host` (`crates/embedder/ohos/host/`) and embeds Impasto inside `XComponent` + `NodeContainer` (`PlatformViewLayer`).
- **Build & run**:
  ```sh
  impasto sync --platform ohos
  impasto build hap          # unsigned/signed .hap (also supports: ohos-app, har)
  impasto run -d ohos        # or -d ohos:<serial>
  ```
- **Device signing**: HarmonyOS NEXT real devices enforce signature verification on `hdc install`. Open `ohos/` (for example `examples/gallery/ohos/`) in DevEco Studio and enable automatic signing under `File -> Project Structure -> Signing Configs` before installing on a physical device.
- **Prebuilt Skia archive**: Git includes the [ARM64 Skia archive](../../tools/ohos-skia/0.159.0/) built with OpenHarmony 6.1.1-LTS (API 15+ min target, Graphite Vulkan + Ganesh GL/Vulkan + TextLayout). The [build script](../../tools/ohos-skia.py) verifies its SHA-256 and passes a local URL to Cargo (`SKIA_BINARIES_URL`), disabling unpatched source-build fallback. When upgrading `skia-bindings`, replace the archive and update the checksum and revision together.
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
