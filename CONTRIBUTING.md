# Contributing to Impasto

Thanks for your interest in contributing to Impasto.

## Prerequisites

- **Rust**: stable toolchain (pinned in [`rust-toolchain.toml`](rust-toolchain.toml)) with `rustfmt` and `clippy`
- **[just](https://github.com/casey/just)**: task runner used across local and CI checks
- **Python 3**: required for dependency boundary and package checks
- **Linux**: Fontconfig development headers (`libfontconfig-dev`) and a Vulkan ICD (`mesa-vulkan-drivers`) for headless GPU tests
- **macOS / iOS**: Xcode and the corresponding Apple Rust targets (`aarch64-apple-ios`, `aarch64-apple-ios-sim`, `x86_64-apple-ios`)
- **Android**: JDK 17, Android SDK 35, NDK `28.2.13676358`, and targets `aarch64-linux-android`, `x86_64-linux-android`

## Verification Commands

Run the core checks before opening a pull request:

```sh
just check
```

`just check` runs formatting (`fmt-check`), native declaration verification (`declarations-check`), crate dependency boundary verification (`boundaries`), `clippy` (excluding `embedder-macos`), workspace tests, headless framework tests, framework TypeScript analysis, and JavaScript standard library contract tests.

Run headless example checks on Linux or macOS.

```sh
just solid-app gallery-tests showcase-test bench-test devtools-desktop
```

Run these platform and GPU checks on a supported host.

```sh
# Raster GPU tests (requires Metal or Vulkan/GLES)
cargo test --locked -p raster
just raster-golden

# macOS host (macOS only)
cargo clippy --locked -p embedder-macos --all-targets -- -D warnings
cargo test --locked -p embedder-macos

# iOS simulator build (macOS only)
just ios-build-check

# Android APK build & lint
just android-build-check
```

## Architecture & Coding Rules

### Dependency Boundaries

Crate isolation is enforced by `just boundaries` ([`tools/check-javascript-boundaries.py`](tools/check-javascript-boundaries.py)). When modifying `Cargo.toml` or cross-crate imports:

- `javascript --no-default-features` must remain pure `std` with zero external crate dependencies.
- `javascript --features runtime` must not depend on `engine`, `raster`, `embedder*`, or graphics/text libraries.
- Default `engine` builds must not depend on `rquickjs` / `quickjs-jit`, `raster`, `wgpu`, or platform libraries.
- `raster` must not depend on `rquickjs` / `quickjs-jit`.
- `packages/*/rust` crates may depend on `impasto`, other plugin crates, and their own dependencies, remaining isolated from `engine`, `raster`, `embedder*`, and QuickJS internals.

### Rust Lints & Safety

Workspace lints are configured in [`Cargo.toml`](Cargo.toml) and [`clippy.toml`](clippy.toml):

- `unsafe_code = "deny"`, `unwrap_used = "deny"`, `expect_used = "deny"` (allowed only in tests), and `unused_qualifications = "deny"` in production code.
- Any local lint suppression must include a `reason`. Any justified `unsafe` block must document its safety invariants.
- Keep `RUSTFLAGS="-D warnings"` and `cargo fmt --all -- --check` clean.

### Generated Files

Do not edit generated outputs directly. Modify the source of truth and regenerate:

- Native application declarations come from `crates/engine/src/js/declarations.rs` and `crates/style`. Regenerate with `impasto sync` and run `just declarations-check typecheck`.
- `.impasto/types/` and `.impasto/plugins-manifest.<platform>.json` → generated via `impasto sync` / `impasto analyze`.
- JavaScript standard library declarations → verified against `crates/javascript/src/standard/` via `just standard-check`.

## Documentation Standards

- Write evergreen documentation in **English** under `docs/guides/` (for app developers) and `docs/architecture/` (for contributors).
- Keep documentation grounded in the current code and tests. Do not commit one-off implementation plans, PR scratchpads, or unverified benchmark claims to `docs/`.
- When changing behavior, update or remove stale documentation in the same PR.

## Pull Request Process

1. Fork the repository and create a branch from `main`.
2. Keep changes focused and include tests for new behavior or bug fixes.
3. Run `just check` (and affected platform checks) locally.
4. Open a pull request against `main` using the PR template and link any relevant issue.
