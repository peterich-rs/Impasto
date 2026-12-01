#!/usr/bin/env bash
set -euo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
scratch="$(mktemp -d "${TMPDIR:-/tmp}/impasto-macos-composition.XXXXXX")"
trap 'rm -rf "$scratch"' EXIT
xcrun swiftc "$root/crates/embedder/macos/host/ImpastoPlatformViews.swift" \
    "$root/tools/macos-composition-fixture/Composition.swift" -o "$scratch/composition"
"$scratch/composition"
