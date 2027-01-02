# Contributing to Impasto

## Prerequisites & Local Verification

- **Rust**: `1.97+` (`rust-version = "1.97"`, see [`Cargo.toml`](Cargo.toml) and [`rust-toolchain.toml`](rust-toolchain.toml)).
- **Required gate**: run `just check` (defined in [`justfile`](justfile)) before opening a pull request against `main` using [`.github/PULL_REQUEST_TEMPLATE.md`](.github/PULL_REQUEST_TEMPLATE.md).
- **Vsync / scheduler changes**: whenever modifying any of the 10 files listed in [`tools/vsync-ownership/covered.sha256`](tools/vsync-ownership/covered.sha256), also run `just vsync-check` and update the TLA+ model/baseline if the protocol intentionally changed.
- **Platform checks**: run `just ios-build-check`, `just android-build-check`, or experimental `just ohos-engine` / `just ohos-skia-check` when touching platform shells or plugins.

## Workspace & Package Boundaries

- **Standalone 6-crate Framework SDK**: `crates/{embedder,engine,impasto-macros,impasto,javascript,cli}` form the core SDK. `crates/dev-host` is workspace-only (`publish = false`).
- **Independent packages**: `packages/*` are independent packages not bundled into the Framework SDK. Examples and apps declare them explicitly via `{ path = "..." }` or `{ git = "...", tag = "..." }` (legacy `"builtin"` dependencies are removed).
- **Standalone DevTools**: `examples/devtools-desktop` (`Impasto DevTools.app`) is built and distributed independently from the Framework SDK.

## Coding Standards & Guardrails

- Workspace lints live in [`Cargo.toml`](Cargo.toml) (`unsafe_code = "deny"`, `clippy::unwrap_used = "deny"`, `clippy::expect_used = "deny"`).
- Architectural boundary checks live in [`tools/check-javascript-boundaries.py`](tools/check-javascript-boundaries.py) (`just boundaries`), and commit message conventions are checked by [`tools/check-commit-msg.py`](tools/check-commit-msg.py).
- Follow [Maintaining core module boundaries](docs/architecture/entropy-reduction.md) when splitting core code or replacing an implementation. Keep `docs/` evergreen—avoid committing one-off implementation plans.
- For user setup and CLI usage, see [Getting Started](docs/guides/getting-started.md).
