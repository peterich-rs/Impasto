# Platform Targets (macOS, iOS, Android)

Impasto currently targets macOS 13+ (Metal), iOS 15+ (UIKit / Metal), and Android API 26+ (GLES / Vulkan). Each application maintains editable platform shells in `macos/`, `ios/`, and `android/` while `impasto sync` manages generated plugin bindings in `.impasto/`.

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
