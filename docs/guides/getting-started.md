# Getting Started

This guide covers setting up the Impasto toolchain, creating an application, running live development sessions, and writing headless tests.

## Prerequisites

- **Rust**: stable toolchain pinned by [`rust-toolchain.toml`](../../rust-toolchain.toml)
- **[just](https://github.com/casey/just)**: task runner used by workspace scripts
- **Python 3**: required for dependency-boundary and package validation scripts
- **Linux**: `libfontconfig-dev` for font discovery and `mesa-vulkan-drivers` for headless GPU tests
- **macOS / iOS**: Xcode and the corresponding Apple Rust targets (`aarch64-apple-ios`, `aarch64-apple-ios-sim`, `x86_64-apple-ios`)
- **Android**: JDK 17, Android SDK 35, NDK `28.2.13676358`, and targets `aarch64-linux-android` and `x86_64-linux-android`

Verify your local toolchain inside an application directory with:

```sh
impasto doctor
impasto devices
```

## Creating an Application

Build the CLI from the repository (`cargo build -p cli`, or `just cli-dist` to assemble a standalone SDK under `target/cli-dist`), then scaffold a project:

```sh
cargo run -p cli -- create my-app
cd my-app
```

Pass `--with-rust` to scaffold an application-local Rust crate under `rust/`, or add one later with `impasto init-rust`.

### Project Layout

| Path | Purpose |
|---|---|
| `app.toml` | Application manifest, target platforms, `[dependencies]`, `[theme]`, `[i18n]`, and platform config |
| `impasto.lock` | Locked Git revisions and dependency resolution edges |
| `src/` | TypeScript and Solid 2.0 TSX source (`src/main.tsx`, or `src/main.<platform>.tsx` per target) |
| `assets/` | Images, fonts (`.ttf`/`.otf`), SVGs, and WGSL shaders |
| `rust/` | Optional application-local Rust crate exposing `@app/*` modules |
| `android/` | Editable Android Studio Gradle project |
| `ios/`, `macos/` | Editable Xcode `Runner.xcodeproj` shells |
| `.impasto/` | CLI-generated Cargo workspace, platform manifests, TypeScript declarations, Gradle/SwiftPM glue (gitignored) |
| `build/` | Compiled bundles, bytecode, symbols, and platform artifacts (gitignored) |

Keep `src/`, `assets/`, `rust/`, `app.toml`, `impasto.lock`, and the platform shells (`android/`, `ios/`, `macos/`) in version control. Ignore `.impasto/`, `build/`, and generated `.cargo/config.toml`.

## Development Workflow

```sh
# Launch on macOS in debug ESM mode with live reload (default)
impasto run

# Target Android or iOS (simulator or paired device)
impasto run -d android
impasto run -d ios
impasto run -d ios:<UDID>

# Launch with the standalone DevTools workbench attached
impasto run --devtools

# Single launch without file watching, or release bytecode mode
impasto run --no-watch
impasto run --release

# Print frame script timings and property setter counts
impasto run --trace
```

During a watched `impasto run` session, compatible component and module edits are patched in memory over the session update protocol while preserving existing signals, context, routes, and native node state. Changes that alter top-level startup effects trigger a candidate session reload (falling back to the previous frame if initialization fails), while native Rust, asset, or platform project edits trigger a rebuild and redeploy.

## Dependencies, Sync, and Type Checking

Declare built-in packages, local paths, or Git tags in `app.toml` under `[dependencies]`, or manage them via the CLI:

```sh
impasto add @impasto/http          # Add a built-in package
impasto add @impasto/http --rust   # Also wire its Rust crate into rust/Cargo.toml
impasto remove <package>           # Remove a dependency and refresh generated glue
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
  assert.ok(screen.rect(button).w > 0);
});
```

From the Impasto repository root, `just solid` runs the framework package suite and `just solid-app` runs the Gallery test suite.
