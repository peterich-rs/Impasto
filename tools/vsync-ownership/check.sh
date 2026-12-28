#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"
SKILL_FILE="${REPO_ROOT}/.agents/skills/verify-vsync-ownership/SKILL.md"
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
  "crates/embedder/src/android/vsync.rs"
  "crates/embedder/src/macos/vsync.rs"
  "crates/embedder/src/ios/vsync.rs"
  "crates/embedder/src/ohos/vsync.rs"
)

read_sync_commit() {
  if [ ! -r "$SKILL_FILE" ]; then
    echo "error: verify-vsync-ownership SKILL.md not found: $SKILL_FILE" >&2
    return 2
  fi
  local sha=""
  sha="$(sed -nE 's/^- \*\*`sync_commit`\*\*: `([0-9a-fA-F]{7,40})`.*$/\1/p' "$SKILL_FILE" | head -n 1)"
  if [ -z "$sha" ]; then
    echo "error: could not parse sync_commit from $SKILL_FILE" >&2
    return 2
  fi
  printf '%s\n' "$sha"
}

check_sync_commit() {
  local sha=""
  sha="$(read_sync_commit)"
  if ! git -C "$REPO_ROOT" rev-parse --verify "${sha}^{commit}" >/dev/null 2>&1; then
    echo "error: sync_commit ${sha} in ${SKILL_FILE} is not a valid commit in this repository" >&2
    return 1
  fi
  if ! git -C "$REPO_ROOT" merge-base --is-ancestor "$sha" HEAD; then
    echo "error: sync_commit ${sha} in ${SKILL_FILE} is not an ancestor of HEAD (likely an un-squashed branch SHA)" >&2
    return 1
  fi
  echo "ok: sync_commit ${sha} is a reachable ancestor of HEAD"
}

check_drift() {
  local sha=""
  sha="$(read_sync_commit)"
  check_sync_commit >/dev/null
  if ! git -C "$REPO_ROOT" diff --quiet "${sha}..HEAD" -- "${COVERED_FILES[@]}"; then
    echo "drift detected across covered vsync-ownership files since ${sha}:" >&2
    git -C "$REPO_ROOT" diff --stat "${sha}..HEAD" -- "${COVERED_FILES[@]}" >&2
    echo "Audit VsyncOwnership.tla against these changes, run 'just vsync-check', and update sync_commit." >&2
    return 1
  fi
  echo "ok: no drift across ${#COVERED_FILES[@]} covered files since ${sha}"
}

if [ "${1:-}" = "-h" ] || [ "${1:-}" = "--help" ]; then
  cat <<'EOF'
Usage:
  check.sh [SPEC] [CFG]                    Run TLC model checking on VsyncOwnership.tla
  check.sh --check-sync-commit             Verify SKILL.md sync_commit is an ancestor of HEAD
  check.sh --check-drift                   Verify no unaudited diff in the 14 covered files since sync_commit
  check.sh --check-sync-commit --check-drift
EOF
  exit 0
fi

RAN_CHECK_FLAG=0
while [ $# -gt 0 ]; do
  case "$1" in
    --check-sync-commit)
      check_sync_commit
      RAN_CHECK_FLAG=1
      shift
      ;;
    --check-drift)
      check_drift
      RAN_CHECK_FLAG=1
      shift
      ;;
    *)
      break
      ;;
  esac
done

if [ "$RAN_CHECK_FLAG" -eq 1 ]; then
  if [ $# -gt 0 ]; then
    echo "error: unexpected trailing arguments after check flag(s): $*" >&2
    exit 2
  fi
  exit 0
fi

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

sha256_file() {
  local target="$1"
  if command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$target" | awk '{print $1}'
  elif command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$target" | awk '{print $1}'
  else
    echo "error: neither shasum nor sha256sum is available to verify tla2tools.jar" >&2
    return 2
  fi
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
