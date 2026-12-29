# iOS Build & UIKit Embedding

Impasto's iOS embedder targets iOS/iPadOS 15.0+ and requires macOS, Xcode, and the Apple Rust targets (`aarch64-apple-ios` for devices, `aarch64-apple-ios-sim` for Apple Silicon simulators, and `x86_64-apple-ios` for Intel simulators).

## Building and Installing

Run commands from your application root. The CLI syncs the app's Xcode project dependencies. `run` uses debug sources by default, while `build` defaults to release IQJS bytecode.

```sh
impasto run -d ios
impasto run -d ios:<UDID> --watch
impasto build ios --ios-simulator
impasto build ios
impasto build ios-archive
impasto build ipa --export-options ExportOptions.plist
```

- `run -d ios` targets the currently booted simulator; `-d ios:<UDID>` targets a specific simulator or paired physical device (installed via Xcode `devicectl`).
- `--watch` establishes a UUID-scoped development session at debug startup. Script edits stream ESM over a one-shot staging file and commit once the candidate session succeeds (falling back to the last valid frame on error). Asset, manifest, and host code changes trigger a rebuild and reinstall. Device sessions wait for reconnection if the cable disconnects. Release hosts execute only the bytecode bundled inside the app.
- Device builds require `development_team` under `[ios]` in `app.toml` along with a matching local signing identity and provisioning profile (automatic signing is used by default; `provisioning_profile` and `signing_certificate` configure manual signing).
- `build ios-archive` produces a signed `.xcarchive` alongside JavaScript source maps and `build.json` recording app/dSYM UUIDs. `build ipa` uses Xcode's local export flow with `destination` omitted or set to `export` ([Apple app distribution docs](https://developer.apple.com/documentation/xcode/distributing-your-app-for-beta-testing-and-releases)).
- iOS Release builds preserve compile-time proc-macro symbols so Xcode 27 stripping does not break dyld loading on the host; app and dSYM outputs continue to follow Xcode target settings ([Rust toolchain issue #157750](https://github.com/rust-lang/rust/issues/157750)).

Open `ios/Runner.xcodeproj` in Xcode after running `impasto sync --platform ios` to refresh the SwiftPM umbrella package. Rebuild with the CLI whenever plugins or Rust sources change. `Info.plist`, launch storyboards, and privacy manifests in `Runner` can be edited directly in Xcode.

## Application Configuration (`app.toml`)

Add packages such as `@impasto/permissions` and `@impasto/linking` to your dependencies, then configure `[ios]` in `app.toml`:

```toml
[ios]
bundle_id = "com.example.impasto"
development_team = "ABCDE12345"
build_number = 1
device_families = [1, 2]
url_schemes = ["myapp"]
associated_domains = ["applinks:example.com"]
share_window_state = false
present_on_external_display = false

[ios.usage_descriptions]
NSCameraUsageDescription = "Capture photos selected by the user."
NSMicrophoneUsageDescription = "Record audio for user-selected videos."
NSPhotoLibraryUsageDescription = "Select photos from the user's library."
```

- `device_families`: `1` for iPhone, `2` for iPad.
- Optional `launch_storyboard` and `privacy_manifest` point to custom `.storyboard` and `.xcprivacy` files; the CLI merges app privacy declarations into the host's required manifest ([Apple privacy manifests](https://developer.apple.com/documentation/bundleresources/privacy-manifest-files)).
- `associated_domains` requires matching signing entitlements and a hosted AASA file ([Apple associated domains](https://developer.apple.com/documentation/xcode/supporting-associated-domains)).
- Enabling `present_on_external_display` lets the generated host launch an independent session for non-interactive external displays (using Scene Accessory on iOS 27 SDK or the external display window role on older SDKs). `share_window_state` controls whether those sessions share explicit `WindowState` with the main window ([Apple external display docs](https://developer.apple.com/documentation/uikit/presenting-content-on-a-connected-display)).

## Embedding the Static XCFramework SDK

With device and both simulator Rust targets installed, run `impasto build ios-xcframework` in the app directory. The output directory contains the static `ImpastoHost.xcframework` (`arm64` device + `arm64`/`x86_64` simulator slices and Swift module interface), a companion `Package.swift`, `AppResources/`, and `integration.json`:

- **SwiftPM integration**: add the build directory as a local package in Xcode, link the `ImpastoGeneratedPlugins` product, and set `IMPASTO_ROOT` to the absolute build directory path in your Xcode scheme/environment.
- **Manual XCFramework linking**: set `ImpastoHost.xcframework` to **Do Not Embed** and add the system library linker flags listed in `integration.json`.
- Copy `AppResources` as a folder reference into the app bundle and merge `Info.plist` entries per `integration.json`.

```swift
import UIKit
import ImpastoGeneratedPlugins

@MainActor
func installImpasto(in parent: UIViewController, resources: URL) -> (ImpastoRuntime, ImpastoWindow, ImpastoSurface, ImpastoScriptContext)? {
    precondition(GeneratedPluginRegistrant.prepare())
    guard let runtime = ImpastoRuntime(resources: resources),
          let window = runtime.createWindow(),
          let surface = window.createSurface(),
          let script = runtime.createScriptContext()
    else { return nil }
    GeneratedPluginRegistrant.register(with: runtime)
    Task { @MainActor in
        try? await script.prepare()
        _ = surface.attachScript(script)
    }
    let content = ImpastoViewController(surface: surface, scriptContext: script)
    parent.addChild(content)
    content.view.translatesAutoresizingMaskIntoConstraints = false
    parent.view.addSubview(content.view)
    NSLayoutConstraint.activate([
        content.view.leadingAnchor.constraint(equalTo: parent.view.leadingAnchor),
        content.view.trailingAnchor.constraint(equalTo: parent.view.trailingAnchor),
        content.view.topAnchor.constraint(equalTo: parent.view.topAnchor),
        content.view.bottomAnchor.constraint(equalTo: parent.view.bottomAnchor)
    ])
    content.didMove(toParent: parent)
    return (runtime, window, surface, script)
}
```

The `AppResources` layout matches the standalone host (`app.js` or `app.bin`, `assets/`, and optional `app.modules`). The SDK exposes public C headers (`Headers/impasto_ios.h`) and a Swift module interface.

- `try await script.prepare()` waits for the script context to become ready before attaching views (cancelling the Swift task cancels only the wait; `runtime.close()` tears down all windows, surfaces, and scripts in strict reverse order).
- `try surface.captureSnapshot()` (on `@MainActor`) captures an sRGB image of the surface's committed native views and media at drawable pixel dimensions.
- `content.hidesContentInAppSwitcher` masks content when the scene enters the background.
- From the Impasto repository root, run `just ios-sim-test --debug --udid <UDID>` (or `--release`, or `--app <path>`) to verify first-frame rendering in the simulator.

### Writing Swift Plugins

Plugins declare products, frameworks, and resources in `ios/Package.swift` (depending on `crates/embedder/ios/ImpastoHost` when needed). `impasto sync --platform ios` generates `.impasto/darwin/ios/ImpastoGeneratedPlugins`, which `ios/Runner.xcodeproj` links. `Runner/App.swift` invokes `GeneratedPluginRegistrant.prepare()` to install the Rust registry and `GeneratedPluginRegistrant.register(with:)` to bind `ImpastoPlugin` instances on the main thread. JavaScript exports are declared in the plugin's Rust crate.
