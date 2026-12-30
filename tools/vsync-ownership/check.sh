#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"
MANIFEST_FILE="${SCRIPT_DIR}/covered.sha256"
DEFAULT_SPEC="${SCRIPT_DIR}/VsyncOwnership.tla"
DEFAULT_CFG="${SCRIPT_DIR}/VsyncOwnership.cfg"

COVERED_FILES=(
  "crates/engine/src/host/scheduler.rs"
  "crates/engine/src/host/runtime/compositor_animation.rs"
  "crates/engine/src/host/runtime.rs"
  "crates/engine/src/host/runtime/boot.rs"
  "crates/engine/src/host/runtime/raster_engine.rs"
  "crates/engine/src/host/runtime/frame_cmds.rs"
  "crates/engine/src/host/runtime/ui_frame.rs"
  "crates/engine/src/host/runtime/session_cmds.rs"
  "crates/engine/src/host/runtime/surface_cmds.rs"
  "crates/engine/src/host/queue.rs"
  "crates/engine/src/host/multi_window/surface_core.rs"
  "crates/engine/src/host/multi_window/script_core.rs"
  "crates/embedder/src/display_clock.rs"
  "crates/embedder/src/android/vsync.rs"
  "crates/embedder/src/macos/vsync.rs"
  "crates/embedder/src/ios/vsync.rs"
  "crates/embedder/src/ohos/vsync.rs"
)

sha256_file() {
  local target="$1"
  if command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$target" | awk '{print $1}'
  elif command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$target" | awk '{print $1}'
  else
    echo "error: neither shasum nor sha256sum is available" >&2
    return 2
  fi
}

is_covered_file() {
  local needle="$1"
  local f=""
  for f in "${COVERED_FILES[@]}"; do
    if [ "$f" = "$needle" ]; then
      return 0
    fi
  done
  return 1
}

manifest_hash_for() {
  local target="$1"
  awk -v path="$target" '
    length($0) > 66 && substr($0, 65, 2) == "  " && substr($0, 67) == path {
      print substr($0, 1, 64)
    }
  ' "$MANIFEST_FILE"
}

check_drift() {
  if [ ! -r "$MANIFEST_FILE" ]; then
    echo "error: baseline manifest not found: $MANIFEST_FILE" >&2
    echo "Run 'tools/vsync-ownership/check.sh --update-baseline' after verifying 'just vsync-check'." >&2
    return 2
  fi

  local failed=0
  local seen_paths=""
  local line=""
  local line_no=0
  while IFS= read -r line || [ -n "$line" ]; do
    line_no=$((line_no + 1))
    [ -z "$line" ] && continue
    case "$line" in
      \#*) continue ;;
    esac
    if ! printf '%s\n' "$line" | grep -Eq '^[0-9a-f]{64}  .+'; then
      echo "error: malformed line ${line_no} in ${MANIFEST_FILE}: ${line}" >&2
      failed=1
      continue
    fi
    local rec_path="${line#*  }"
    if ! is_covered_file "$rec_path"; then
      echo "unexpected entry in ${MANIFEST_FILE}: ${rec_path}" >&2
      failed=1
      continue
    fi
    case "$seen_paths" in
      *"|${rec_path}|"*)
        echo "duplicate entry in ${MANIFEST_FILE}: ${rec_path}" >&2
        failed=1
        ;;
      *)
        seen_paths="${seen_paths}|${rec_path}|"
        ;;
    esac
  done < "$MANIFEST_FILE"

  local drifted=0
  local rel=""
  for rel in "${COVERED_FILES[@]}"; do
    local abs="${REPO_ROOT}/${rel}"
    if [ ! -r "$abs" ]; then
      echo "missing covered file: ${rel}" >&2
      failed=1
      continue
    fi
    local expected=""
    expected="$(manifest_hash_for "$rel" | head -n 1)"
    if [ -z "$expected" ]; then
      echo "missing baseline hash for: ${rel}" >&2
      failed=1
      continue
    fi
    local actual=""
    actual="$(sha256_file "$abs")"
    if [ "$actual" != "$expected" ]; then
      echo "drift detected: ${rel} (expected ${expected}, got ${actual})" >&2
      drifted=1
      failed=1
    fi
  done

  if [ "$failed" -ne 0 ]; then
    if [ "$drifted" -ne 0 ]; then
      echo "Audit VsyncOwnership.tla against these changes, run 'just vsync-check', and update the baseline with 'tools/vsync-ownership/check.sh --update-baseline'." >&2
    fi
    return 1
  fi

  echo "ok: no drift across ${#COVERED_FILES[@]} covered files (SHA-256 manifest matches)"
}

update_baseline() {
  local tmp_file=""
  tmp_file="$(mktemp "${MANIFEST_FILE}.XXXXXX")"
  local rel=""
  for rel in "${COVERED_FILES[@]}"; do
    local abs="${REPO_ROOT}/${rel}"
    if [ ! -r "$abs" ]; then
      rm -f "$tmp_file"
      echo "error: missing covered file: ${rel}" >&2
      return 2
    fi
    printf '%s  %s\n' "$(sha256_file "$abs")" "$rel" >> "$tmp_file"
  done
  LC_ALL=C sort -k2 "$tmp_file" -o "$tmp_file"
  mv "$tmp_file" "$MANIFEST_FILE"
  echo "ok: updated ${MANIFEST_FILE} (${#COVERED_FILES[@]} covered files)"
}

usage() {
  cat <<'EOF'
Usage:
  check.sh [SPEC] [CFG]      Run TLC model checking on VsyncOwnership.tla
  check.sh --check-drift     Verify the 17 covered files match tools/vsync-ownership/covered.sha256
  check.sh --update-baseline Recompute tools/vsync-ownership/covered.sha256 from the current working tree
EOF
}

if [ "${1:-}" = "-h" ] || [ "${1:-}" = "--help" ]; then
  usage
  exit 0
fi

case "${1:-}" in
  --check-drift)
    if [ $# -gt 1 ]; then
      echo "error: unexpected trailing arguments after --check-drift: ${*:2}" >&2
      exit 2
    fi
    check_drift
    exit 0
    ;;
  --update-baseline)
    if [ $# -gt 1 ]; then
      echo "error: unexpected trailing arguments after --update-baseline: ${*:2}" >&2
      exit 2
    fi
    update_baseline
    exit 0
    ;;
  --*)
    echo "error: unknown flag: $1" >&2
    usage >&2
    exit 2
    ;;
esac

SPEC="${1:-$DEFAULT_SPEC}"
CFG="${2:-$DEFAULT_CFG}"

if [ ! -r "$SPEC" ]; then
  echo "error: TLA+ spec not found or unreadable: $SPEC" >&2
  exit 2
fi
if [ ! -r "$CFG" ]; then
  echo "error: TLC config not found or unreadable: $CFG" >&2
  exit 2
fi

resolve_java() {
  if [ -n "${JAVA:-}" ] && "$JAVA" -version >/dev/null 2>&1; then
    printf '%s\n' "$JAVA"
    return 0
  fi

  if [ "$(uname -s)" = "Darwin" ] && [ -x /usr/libexec/java_home ]; then
    local home=""
    home="$(/usr/libexec/java_home -v 17+ 2>/dev/null || /usr/libexec/java_home -v 11+ 2>/dev/null || true)"
    if [ -n "$home" ] && [ -x "$home/bin/java" ] && "$home/bin/java" -version >/dev/null 2>&1; then
      printf '%s\n' "$home/bin/java"
      return 0
    fi
  fi

  local candidates=(
    "/opt/homebrew/opt/openjdk/bin/java"
    "/usr/local/opt/openjdk/bin/java"
  )
  local cmd_java=""
  cmd_java="$(command -v java 2>/dev/null || true)"
  if [ -n "$cmd_java" ]; then
    candidates+=("$cmd_java")
  fi

  for candidate in "${candidates[@]}"; do
    if [ -x "$candidate" ] && "$candidate" -version >/dev/null 2>&1; then
      printf '%s\n' "$candidate"
      return 0
    fi
  done

  echo "error: could not find a working Java 11+ runtime. Install OpenJDK 17+ or set JAVA=/path/to/java." >&2
  return 2
}

EXPECTED_SHA256="936a262061c914694dfd669a543be24573c45d5aa0ff20a8b96b23d01e050e88"
TLA_URL="https://github.com/tlaplus/tlaplus/releases/download/v1.7.4/tla2tools.jar"

resolve_tla_jar() {
  if [ -n "${TLA2TOOLS:-}" ]; then
    if [ ! -r "$TLA2TOOLS" ]; then
      echo "error: TLA2TOOLS is set to an unreadable path: $TLA2TOOLS" >&2
      return 2
    fi
    printf '%s\n' "$TLA2TOOLS"
    return 0
  fi

  local cache_dir="${XDG_CACHE_HOME:-$HOME/.cache}/impasto-tla"
  local jar_path="${cache_dir}/tla2tools-1.7.4.jar"
  mkdir -p "$cache_dir"

  if [ ! -f "$jar_path" ]; then
    local tmp_jar=""
    tmp_jar="$(mktemp "${cache_dir}/tla2tools-1.7.4.jar.XXXXXX")"
    if ! curl -fsSL "$TLA_URL" -o "$tmp_jar"; then
      rm -f "$tmp_jar"
      echo "error: failed to download tla2tools.jar from $TLA_URL" >&2
      return 2
    fi
    mv "$tmp_jar" "$jar_path"
  fi

  local actual_sha=""
  actual_sha="$(sha256_file "$jar_path")"
  if [ "$actual_sha" != "$EXPECTED_SHA256" ]; then
    echo "error: SHA-256 mismatch for $jar_path (expected $EXPECTED_SHA256, got $actual_sha)" >&2
    return 2
  fi

  printf '%s\n' "$jar_path"
}

JAVA_BIN="$(resolve_java)"
TLA_JAR="$(resolve_tla_jar)"
META_DIR="$(mktemp -d)"
trap 'rm -rf "$META_DIR"' EXIT

set +e
"$JAVA_BIN" -XX:+UseParallelGC -cp "$TLA_JAR" tlc2.TLC \
  -workers 1 -fp 0 -metadir "$META_DIR" -config "$CFG" "$SPEC"
rc=$?
set -e
exit "$rc"
