# Native Compiler and Test Toolchain

Impasto ships a self-contained Rust compilation, project-sync, and testing toolchain (`rust-version = "1.97"`) requiring no Node.js runtime.

## Components

| Component | Location | Responsibility |
|---|---|---|
| TSX Bundler & Lowering | [`crates/javascript/src/bundler`](../../crates/javascript/src/bundler) | Oxc JSX lowering, Tailwind/inline style & SkSL validation, static asset imports (images, fonts, SVGs), Rolldown linking, and IQJS bytecode + source-map (`app.sym`) emission |
| Native CLI Driver | [`crates/cli`](../../crates/cli) | Project scaffolding (`create`), dependency resolution (`add`/`remove`/`update`/`packages get`), `sync`, `assemble`, `run` (live reload), `build`, `analyze`, `test`, `symbolicate`, `branding`, `sdk`, `daemon`, and `devtools` |
| Headless & GPU Test Runner | [`crates/cli/src/testing`](../../crates/cli/src/testing) | Discovers `*.test.ts(x)` and runs them inside a real QuickJS + Taffy session (`impasto:test`) with optional headless Skia snapshot comparison (`--gpu`) |

## Standalone SDK & Independent Packages

The Framework SDK (`impasto sdk-dist` / `cargo impasto sdk install`) contains **only the 6 core workspace crates** (`embedder`, `engine`, `impasto-macros`, `impasto`, `javascript`, `cli`) plus the bundled TypeScript 7 checker and platform build glue:

- **No bundled official plugins**: packages under `packages/*` are independent packages and are **not** shipped inside the Framework SDK. Applications and plugins declare every dependency explicitly via `{ path = "..." }` or `{ git = "...", tag = "..." }` in `app.toml` / `plugin.toml` (`"builtin"` dependency syntax and implicit `framework/packages/*` fallbacks have been removed).
- **Standalone DevTools app**: `Impasto DevTools.app` (`examples/devtools-desktop`) is distributed or built independently and is not bundled inside the Framework SDK archive.
- **Optional experimental OHOS Skia**: `tools/ohos-skia/` is an optional, experimental dependency for OpenHarmony builds and is excluded from the standard Framework SDK.

## Native Build Integration (`sync` + `assemble`)

Editable native platform projects (`android/`, `ios/`, `macos/`, and experimental `ohos/`) stay under version control while generated glue lives in `.impasto/`:

1. **`impasto sync`** resolves the dependency graph (`app.toml` + `impasto.lock`), extracts native Rust plugin descriptors (`--cfg impasto_metadata`), generates `.impasto/types/impasto/` (7 `.d.ts` files covering the 5 native modules `"impasto"`, `"impasto/motion"`, `"impasto/canvas"`, `"impasto/debug"`, `"impasto:rt"`), writes an immutable `ConfigurationPlan`, and updates generated Gradle / SwiftPM / Cargo workspace glue.
2. **Android Gradle plugins** ([`crates/cli/gradle`](../../crates/cli/gradle)): `dev.impasto.plugin-loader` (settings) and `dev.impasto.android` (project) invoke `impasto assemble` during native Gradle tasks so Android Studio builds produce up-to-date scripts, assets, JNI libraries, and pruned permissions without duplicating framework build logic in app scripts.
3. **Apple Darwin backend**: Xcode `Runner.xcodeproj` targets link the generated `ImpastoGeneratedPlugins` SwiftPM umbrella package and invoke `impasto assemble` from Run Script phases to stage static libraries, assets, and receipts (`ArtifactReceipt`).
4. **HarmonyOS / OpenHarmony (experimental)**: templates reference relative paths under `.impasto/ohos/host` (no machine-local absolute paths); full `ConfigurationPlan` / `assemble` parity and hot-reload watch are not part of v0.1.0 GA.

## Type Checking & Testing

- **`impasto analyze`**: invokes a pinned, SHA-512-verified native TypeScript 7 compiler alongside Impasto's bundler diagnostics (`--all-targets --deny-warnings`).
- **`impasto test`**: executes `*.test.ts` / `*.test.tsx` in isolated QuickJS sessions (`--watch`, `-k`, `--trace`, `--gpu`, `--update-snapshots`).
- **Workspace gates**: see [CONTRIBUTING.md](../../CONTRIBUTING.md) and [`justfile`](../../justfile) for `just check`, `just boundaries`, `just vsync-check`, and cross-compilation recipes (`tools/cross-build.sh`).
