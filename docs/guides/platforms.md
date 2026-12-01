# Platform Targets (macOS, iOS, Android)

Impasto currently targets macOS 13+ (Metal), iOS 15+ (UIKit / Metal), and Android API 24+ (GLES / Vulkan). Each application maintains editable platform shells in `macos/`, `ios/`, and `android/` while `impasto sync` manages generated plugin bindings in `.impasto/`.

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
  cargo clippy --locked -p embedder-macos --all-targets -- -D warnings
  cargo test --locked -p embedder-macos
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
- **Reference acceptance app**: see [FieldNotes Acceptance App](../../examples/android-acceptance/README.md) for deep links, task restoration, scoped permissions, 16 KB page-size checks, and native `Fragment` embedding.
- **Repository verification**:
  ```sh
  just android
  just android-build-check
  just android-device-test
  ```
