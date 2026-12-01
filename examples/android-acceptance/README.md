# FieldNotes Acceptance App

Scaffolded from `impasto create android-acceptance`, this example exercises mobile deep links (`impasto-demo://record/<id>`), native document picking, scoped runtime permissions, system share sheets, in-app browsing, connectivity, app info, haptics, and clipboard format probing. Transient routing, scroll offset, and short form state use framework task restoration, while manually saved drafts persist in `AsyncStorage`. After process death, the host restores task state before delivering incoming deep links.

Running `impasto analyze` checks the TSX sources. Building requires JDK 17, Android SDK 35, NDK `28.2.13676358`, and the `aarch64-linux-android` and `x86_64-linux-android` Rust targets (`[android].abis` selects packaged ABIs).

## Android Verification Flow

```sh
impasto build apk --debug
adb install -r build/android/gradle/app/outputs/apk/debug/app-debug.apk
adb shell am start -W -a android.intent.action.VIEW \
  -d impasto-demo://record/42 dev.impasto.fieldnotes
adb push assets/inspection.txt /sdcard/Download/impasto-inspection.txt
```

1. Enter inspection notes and pick `impasto-inspection.txt` from Downloads. To test task restoration, return to the home screen directly; to test persistent storage, save the draft first. Wait for the app to enter the background, then kill and relaunch it:
   ```sh
   adb shell input keyevent KEYCODE_HOME
   adb shell am kill dev.impasto.fieldnotes
   adb shell pidof dev.impasto.fieldnotes
   adb shell am start -W -a android.intent.action.MAIN -c android.intent.category.LAUNCHER -f 0x10200000 \
     -n dev.impasto.fieldnotes/dev.impasto.host.ImpastoActivity
   ```
   Confirm `pidof` prints nothing before relaunch, and that record `42`, notes, and the attachment name reappear.
2. On the record screen, request camera, photos, location, and exact alarm permissions:
   - On Android 14+, selecting partial photos returns `limited`; selecting coarse location returns `limited`.
   - On Android 12+, returning from system settings after granting exact alarms refreshes the status automatically.
   - Rotate the screen while a permission dialog is open to verify the request still resolves across `Activity` recreation.

### Release Artifacts & 16 KB Page-Size Check

`impasto build apk`, `impasto build appbundle`, and `impasto build aar` build release variants. Configure signing for APKs and AABs via `IMPASTO_ANDROID_KEYSTORE`, `IMPASTO_ANDROID_STORE_PASSWORD`, `IMPASTO_ANDROID_KEY_ALIAS`, and `IMPASTO_ANDROID_KEY_PASSWORD` (omitting them produces `app-release-unsigned.apk` and an unsigned AAB). JavaScript source maps are written to `build/android/bundle/release/app.js.map`, and native debug symbols to `build/android/gradle/app/outputs/native-debug-symbols/release/`.

Validate ABI coverage, ELF `LOAD` alignment, and uncompressed JNI zip alignment with `tools/check-android-package.py`. On a 16 KB page-size device, confirm `adb shell getconf PAGE_SIZE` prints `16384` and re-run the flow above ([Android 16 KB page-size guidance](https://developer.android.com/guide/practices/page-sizes)).

## Native Android `Fragment` Embedding

Run `impasto build aar` first. `native-host/` is a standalone Android project consuming `build/android/aar/app-release.aar` and companion plugin AARs, declaring AndroidX dependencies explicitly and registering plugins for the embedded host. The native `Activity` renders a native header and hosts the Impasto page in a `Fragment` bound to `viewLifecycleOwner` with a stable `restorationId` and the host's back dispatcher (closing the session in `onDestroyView`). File picking uses the native `ActivityResultRegistry`, native fields/checklists use `EditText` and `ScrollView`, and the native camera button pushes captured frames into an RGBA producer `Surface` backing an `ExternalTexture`.

```sh
../../crates/embedder/android/apk/gradlew -p native-host assembleDebug
adb install -r native-host/build/outputs/apk/debug/native-host-debug.apk
adb shell am start -W -n dev.impasto.fieldnotes.embedded/.NativeActivity
```

## iOS Simulator & Device Verification

The same TSX entrypoint verifies deep links, scene restoration, IME, accessibility, document picking, permissions, and system sharing on iOS (replace `booted` / `ios` with a `<UDID>` if multiple simulators are running):

```sh
impasto run -d ios --debug
xcrun simctl openurl booted impasto-demo://record/42
```

- Test cold-start links by terminating first (`xcrun simctl terminate booted dev.impasto.fieldnotes`) before opening the URL; verify warm routing by opening `impasto-demo://record/43` while running.
- For Universal Links, configure `[ios].associated_domains` with a domain serving a matching AASA file and test `https://<domain>/records/42`.
- Verify CJK and diacritic IME composition/selection/backspace in notes, VoiceOver focus and activation, document picker + share sheet cancellation recovery, background process termination restoration, and camera permission states (denied, granted, toggled in Settings) on a signed iPhone/iPad.
