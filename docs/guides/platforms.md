# Platform Targets (macOS, iOS, Android)

Impasto currently targets macOS 13+ (Metal), iOS 15+ (UIKit / Metal), and Android API 26+ (GLES / Vulkan). Each application maintains editable platform shells in `macos/`, `ios/`, and `android/` while `impasto sync` manages generated plugin bindings in `.impasto/`.

## Metal renderer selection

On macOS and iOS, the default `RasterOptions::architecture` setting
(`SkiaArchitecture::Auto`) tries Graphite on supported GPUs and falls back to
Ganesh if the GPU is unsupported or Graphite initialization fails. Rust embedders
can request `SkiaArchitecture::Ganesh` for compatibility or
`SkiaArchitecture::Graphite` to require Graphite. After device initialization,
`Rasterizer::active_skia_architecture()` reports the active renderer.
Building both Metal renderers from source requires Ninja.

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

## OpenHarmony ARM64 (engine only)

Run `just ohos-engine` to build `impasto-engine` with the `raster` feature for
`aarch64-unknown-linux-ohos`. The link check verifies CPU raster, SkParagraph and
Ganesh GL/Vulkan symbols in the executable. It does not run the tests on a
device. Window presentation, an application host and HAP packaging remain outside
this check.

1. Install the Rust target with `rustup target add aarch64-unknown-linux-ohos`.
2. Install Python 3.11+, CMake and the OpenHarmony native SDK (tested on API 12). Set
   `OHOS_NDK_HOME` to the directory containing `native/`. If that directory is
   missing, the check tries `~/Library/OpenHarmony/Sdk/5.0.0-Release`.
3. Run `just ohos-engine` from the repository root. Run `just ohos-skia-check`
   to cross-link `raster_golden_suite` and check its symbols.

Git includes the [ARM64 Skia archive](../../tools/ohos-skia/0.159.0/).
The [build script](../../tools/ohos-skia.py) checks its SHA-256 and passes a
local URL to Cargo. A clean checkout needs no separate rust-skia source tree.
ARM64 OHOS disables fallback to an unpatched source build.

The archive was built from rust-skia `25e3ffb07f184be28da9` with local OHOS
patches. Its filename uses the published `skia-bindings` 0.159.0 revision
`3efd44b091e3bab76a56` so the crate can resolve its exact version, target and
feature set. When upgrading, verify binding compatibility, replace the archive
and update the checksum and revision information together.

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
