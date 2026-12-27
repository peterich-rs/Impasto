#!/usr/bin/env bash
# Invoke impasto-dev (workspace CLI with bundled first-party plugins) via prebuilt
# IMPASTO_DEV_CLI when set, falling back to `cargo run` from the workspace checkout.
set -euo pipefail

if [[ -n "${IMPASTO_DEV_CLI:-}" ]]; then
    exec "$IMPASTO_DEV_CLI" "$@"
fi

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
exec cargo run --locked --manifest-path "$root/Cargo.toml" -p impasto-dev-host --bin impasto-dev -- "$@"
