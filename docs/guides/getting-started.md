# Getting Started

This guide covers setting up the Impasto toolchain, creating an application, managing independent plugin packages, running live development sessions, and writing headless tests.

> **v0.1.0 Scope:** Android (API 26+), iOS (`ImpastoViewController` on iOS 15+), and macOS (single-window default template on macOS 13+) are the supported initial release targets. HarmonyOS / OpenHarmony 6.1.1 (`ohos`), cross-window script migration, standalone embedded views, and unverified GPU/plugin paths are **experimental**.

## Prerequisites

- **Rust**: stable toolchain **1.97+** (`rust-version = "1.97"`, pinned by [`rust-toolchain.toml`](../../rust-toolchain.toml))
- **[just](https://github.com/casey/just)**: task runner used by workspace scripts
- **Python 3**: required for dependency-boundary and package validation scripts
- **Linux**: `libfontconfig-dev` for font discovery and `mesa-vulkan-drivers` for headless GPU tests
- **macOS / iOS**: Xcode and Apple Rust targets (`aarch64-apple-ios`, `aarch64-apple-ios-sim`, `x86_64-apple-ios`)
- **Android**: JDK 17, Android SDK 35, NDK `28.2.13676358`, and targets `aarch64-linux-android`, `x86_64-linux-android`
- **HarmonyOS / OpenHarmony (experimental)**: OpenHarmony 6.1.1-LTS SDK / DevEco Studio and target `aarch64-unknown-linux-ohos` (see [Platform Targets](platforms.md#harmonyos-next--openharmony-ohos--experimental))

Verify your local toolchain inside an application directory with:

```sh
impasto doctor
impasto devices
```

## Installing the CLI & Framework SDK

Install both `impasto` and the `cargo impasto` Cargo subcommand:

```sh
# Prebuilt binary via cargo-binstall (recommended)
cargo binstall impasto-cli

# Or build from crates.io
cargo install impasto-cli

# Or install from a local checkout
cargo install --path crates/cli --locked
```

On first use outside a repository checkout, `cargo impasto` downloads and verifies the matching Framework SDK into `~/.impasto/sdk/v<version>/`. The Framework SDK contains **only the 6 core crates** (`embedder`, `engine`, `impasto-macros`, `impasto`, `javascript`, `cli`) plus the native compiler tools. Official packages under `packages/*` and `Impasto DevTools.app` are independent distributions and are **not** bundled inside the Framework SDK.

Manage the local SDK with `cargo impasto sdk path`, `cargo impasto sdk install [--archive <path>]`, or point `IMPASTO_SDK` to a local checkout.

## Creating an Application

Create a project with the installed CLI (or from a checkout via `cargo run -p impasto-cli -- create my-app`; `just cli-dist` assembles a portable SDK under `target/cli-dist`):

```sh
cargo impasto create my-app
cargo impasto create my-app --org com.example --platforms android,ios,macos
cd my-app
```

Pass `--with-rust` to scaffold an application-local Rust crate under `rust/`, or add one later with `impasto init-rust`. Use `--org` to set the reverse-domain Android application ID / Kotlin package and Apple bundle identifier, and `--platforms` to choose a subset of `macos`, `android`, `ios` (and experimental `ohos`).

The starter imports `mount`, `View`, and `Text` from `"impasto"`. Edit `src/App.tsx` to change the first screen. Import `signal` for local state and update it with `state.set(value)` or `state.update(fn)`. Use `<If when={…}>` and `<Each of={…}>` for conditional content and collections. Native APIs are split across five modules: `"impasto"`, `"impasto/motion"`, `"impasto/canvas"`, `"impasto/debug"`, and internal `"impasto:rt"`.

### Project Layout

| Path | Purpose |
|---|---|
| `app.toml` | Application manifest, target platforms, `[dependencies]`, and platform config |
| `impasto.lock` | Locked Git revisions and dependency resolution edges |
| `src/` | TypeScript and Impasto TSX source (`src/main.tsx`, or `src/main.<platform>.tsx` per target) |
| `assets/` | Images, fonts (`.ttf`/`.otf`), SVGs, and SkSL shaders |
| `rust/` | Optional application-local Rust crate exposing `@app/*` modules |
| `android/` | Editable Android Studio Gradle project |
| `ios/`, `macos/` | Editable Xcode `Runner.xcodeproj` shells |
| `ohos/` | Optional editable HarmonyOS / OpenHarmony Hvigor shell (experimental) |
| `.impasto/` | CLI-generated Cargo workspace, platform manifests, TypeScript declarations, Gradle/SwiftPM/OHOS glue (gitignored) |
| `build/` | Compiled bundles, bytecode, symbols, and platform artifacts (gitignored) |

Keep `src/`, `assets/`, `rust/`, `app.toml`, and the platform shells (`android/`, `ios/`, `macos/`, optional `ohos/`) in version control. Commit `impasto.lock` when dependency resolution creates it. Ignore `.impasto/`, `build/`, and generated `.cargo/config.toml`.

## Development Workflow

```sh
# Launch on macOS in debug ESM mode with live reload (default)
impasto run

# Target Android or iOS (simulator or paired device)
impasto run -d android
impasto run -d ios
impasto run -d ios:<UDID>

# Launch with the standalone Impasto DevTools.app workbench attached
impasto run --devtools

# Single launch without file watching, or release bytecode mode
impasto run --no-watch
impasto run --release

# Print frame script timings and property setter counts
impasto run --trace
```

During a watched `impasto run` session, compatible component and module edits are patched in memory over the session update protocol while preserving existing signals, context, routes, and native node state. Changes that alter top-level startup effects trigger a candidate session reload (falling back to the previous frame if initialization fails), while native Rust, asset, or platform project edits trigger a rebuild and redeploy.

## Dependencies, Sync, and Type Checking

Official capability packages (`packages/*`) and third-party plugins are standalone packages—**not** shipped in the Framework SDK. Declare every package explicitly in `app.toml` under `[dependencies]` using `{ path = "..." }` or `{ git = "...", tag = "..." }` (the legacy `"builtin"` shorthand and implicit `framework/packages/*` fallback have been removed):

```toml
[dependencies]
"@impasto/http" = { git = "https://github.com/peterich-rs/Impasto.git", tag = "v0.1.0", subdir = "packages/http" }
# Or against a local checkout:
"@impasto/storage" = { path = "../Impasto/packages/storage" }
```

Or manage dependencies via the CLI:

```sh
impasto add @impasto/http --path ../Impasto/packages/http
impasto add @impasto/http --git https://github.com/peterich-rs/Impasto.git --tag v0.1.0 --rust
impasto remove @impasto/http       # Remove a dependency and refresh generated glue
impasto update [package] [--tag v] # Refresh Git revisions in impasto.lock
impasto packages get               # Resolve dependencies and sync platforms
```

Keep IDE types and platform projects synchronized after manifest or Rust changes:

```sh
impasto sync --platform macos
impasto analyze --platform macos
impasto analyze --all-targets --deny-warnings
```

`impasto analyze` uses a pinned native TypeScript 7 compiler (downloaded and SHA-512 verified on first use, or specified via `--tsc` / `IMPASTO_TSC`).

Declare each directly imported `@impasto/*` package in `[dependencies]`, including imports in tests. The five native modules (`"impasto"`, `"impasto/motion"`, `"impasto/canvas"`, `"impasto/debug"`, `"impasto:rt"`) are provided by the runtime, and `impasto sync` generates their TypeScript declarations under `.impasto/types/impasto/`.

## Building Artifacts

`impasto build` defaults to release mode (QuickJS `app.bin` bytecode + `app.sym` symbol sidecar); pass `--debug` for debug ESM output:

```sh
impasto build bundle --platform macos --analyze-size --size-json build/bundle-size.json
impasto build macos                 # macOS .app bundle
impasto build apk --debug           # Android APK (also supports appbundle and aar)
impasto build ios --ios-simulator   # iOS Simulator .app
impasto build ios                   # iOS device build
impasto build ios-archive           # Signed .xcarchive with app.js.map and build.json
impasto build ipa --export-options ExportOptions.plist
impasto build ios-xcframework       # Static ImpastoHost.xcframework + SwiftPM wrapper
impasto clean                       # Remove .impasto/ and build/
```

### Build flavors and native branding

New apps generate standard native launcher icons, adaptive icons, and launch screens directly into each editable platform project:

- **Android**: `android/app/src/main/res/` (`mipmap-*/ic_launcher.png`, `drawable-*/ic_launcher_foreground.png`, `mipmap-anydpi-v26/ic_launcher.xml`, `values/styles.xml`, `values-night/styles.xml`, `values-v31/styles.xml`, `drawable/launch_background.xml`)
- **iOS**: `ios/Runner/Assets.xcassets/` (`AppIcon.appiconset`, `LaunchImage.imageset`, `LaunchBackground.colorset`) and `ios/Runner/Base.lproj/LaunchScreen.storyboard`
- **macOS**: `macos/Runner/Assets.xcassets/` (`AppIcon.appiconset`)

Edit those platform assets directly in Android Studio or Xcode, or regenerate every platform's icons and launch colors from a single square 1024–4096 px PNG with:

```sh
impasto branding sync --icon assets/logo.png \
  --icon-background "#ffffff" \
  --launch-background "#f3f1ec" \
  --launch-background-dark "#171a20"
```

Put build-time expressions and per-flavor overrides in `app.toml`. Select a flavor with `--flavor` in `run`, `build`, `pack`, `sync`, or `analyze`.

```toml
[defines]
APP_ENV = '"production"'

[branding]
icon = "assets/logo.png"
icon_background = "#f3f1ec"
launch_background = "#f3f1ec"
launch_background_dark = "#171a20"

[flavors.dev]
application_id = "com.example.myapp.dev"
bundle_id = "com.example.myapp.dev"
display_name = "My App Dev"

[flavors.dev.defines]
APP_ENV = '"development"'
```

```sh
impasto run --flavor dev -d android
impasto build bundle --flavor dev --platform android --define 'APP_ENV="qa"'
impasto build ios --flavor dev --ios-simulator
```

Set a base identifier in `[android]`, `[ios]`, or `[macos]`. A flavor can override the Android application ID and the Apple bundle identifier. Define expressions resolve from the base table through the flavor table to command-line overrides. Expressions appear in compiled code. A TypeScript project can declare the corresponding contract in `src/env.d.ts`, for example `declare const APP_ENV: string`. Use a separate ID for each flavor you plan to install side by side, and configure signing for each release ID. Flavor artifacts go under `build/flavors/<name>/`. An OTA bundle must match the installed shell's platform and flavor identity.

The icon is a square 1024–4096 px PNG relative to `app.toml`. All branding colors require exact `#RRGGBB` 6-digit hex format; `icon_background` defaults to `#ffffff` and applies to both the Android adaptive icon background (`impasto_brand_icon_background`) and iOS icon transparency compositing. When only `launch_background_dark` is configured, the light `launch_background` defaults to `#ffffff`.

Android generates density-specific and adaptive icons, and—when `launch_background` or `launch_background_dark` is configured—emits `values/impasto_brand_launch.xml` plus Android 12+ (API 31+) `values-v31/impasto_brand_launch.xml` (`android:windowSplashScreenBackground`, and `android:windowSplashScreenAnimatedIcon` when `icon` is also configured). iOS composites transparency over `icon_background`, compiles the icon and launch colors into an asset catalog (`Assets.car`), and writes `UILaunchScreen` referencing `ImpastoBrandLaunchColor` (replacing the default template's `LaunchScreen` storyboard; configuring a custom `.xcassets`, `ios.launch_storyboard`, custom `UILaunchStoryboardName`, or `UILaunchScreens` causes branding generation to fail so the native shell owns branding directly). macOS packages an ICNS icon only and ignores launch colors. Override individual branding fields under `[flavors.<name>.branding]`.

For an existing Android shell, set `manifestPlaceholders["impastoLaunchTheme"]` in the app module from `config.getProperty("launchTheme", "@android:style/Theme.DeviceDefault.NoActionBar")` and reference `${impastoLaunchTheme}` in the main activity's `android:theme` to consume generated launch colors. The generated Android library contributes app permissions, deep links and icon references through Manifest Merger. Keep any manually managed declarations in the editable shell and remove duplicates of keys previously copied from `app.toml`. If the iOS project owns a custom asset catalog or launch storyboard, set that platform's branding in its native shell.

To symbolicate a release QuickJS stack trace or annotate a Perfetto trace:

```sh
impasto symbolicate build/app.sym 12 4
impasto symbolicate build/app.sym --stack crash.log
impasto symbolicate build/app.sym --trace raw.pftrace --output mapped.pftrace
```

## Headless Testing

`impasto test` discovers `*.test.ts` and `*.test.tsx` files in `src/` and `tests/` and runs them inside a real QuickJS + Taffy session with isolated temporary storage and optional linked app Rust plugins:

```sh
impasto test
impasto test --watch -k "checkout"
impasto test --trace
impasto test --gpu
impasto test --gpu --update-snapshots
```

Example test using `impasto:test`:

```tsx
import { assert, clock, fire, screen, test } from "impasto:test";
import { Counter } from "../src/counter.tsx";

test("increments on click and advances timers", async () => {
  await clock.install();
  await screen.mount(() => <Counter />);

  const button = await screen.byRole("button", { name: "+1" });
  await fire.click(button);
  await clock.advance(16);

  await screen.byText("Count: 1");
  assert.ok(screen.rect(button)?.width);
});
```

From the Impasto repository root, `just test-ts` runs the framework package suite and `just gallery-test` runs the Gallery test suite.
