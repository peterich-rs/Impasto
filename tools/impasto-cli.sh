#!/usr/bin/env bash
# Invoke impasto-cli via a prebuilt IMPASTO_CLI binary when set (e.g. in CI),
# falling back to `cargo run` from the workspace checkout.
set -euo pipefail

if [[ -n "${IMPASTO_CLI:-}" ]]; then
    exec "$IMPASTO_CLI" "$@"
fi

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
exec cargo run --locked --manifest-path "$root/Cargo.toml" -p impasto-cli -- "$@"
