# Contributing to Impasto

Run `just check` (defined in [`justfile`](justfile)) before opening a pull request against `main` using [`.github/PULL_REQUEST_TEMPLATE.md`](.github/PULL_REQUEST_TEMPLATE.md). Workspace lints live in [`Cargo.toml`](Cargo.toml), boundary checks in [`tools/check-javascript-boundaries.py`](tools/check-javascript-boundaries.py), and user setup in [Getting Started](docs/guides/getting-started.md).

Follow the [core module and migration guidelines](docs/architecture/entropy-reduction.md) when splitting core code or replacing an implementation.
