#!/usr/bin/env bash
# Unified cross-compilation, verification, and release packaging helper for Impasto.
# Uses zig + cargo-zigbuild for Linux GNU (pinned glibc) & Linux musl (static),
# native Apple SDK for macOS cross-arch, and cargo-xwin (or native MSVC) for Windows.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DEFAULT_GLIBC="${IMPASTO_GLIBC_VERSION:-2.28}"
DEFAULT_MACOS_MIN="${MACOSX_DEPLOYMENT_TARGET:-13.0}"

python_bin() {
    if command -v python3 >/dev/null 2>&1; then
        echo "python3"
    elif command -v python >/dev/null 2>&1; then
        echo "python"
    else
        echo "Missing required tool 'python3' (or 'python')." >&2
        exit 1
    fi
}

usage() {
    cat <<'EOF'
Usage:
  tools/cross-build.sh doctor
  tools/cross-build.sh setup [--all | <target>...]
  tools/cross-build.sh check <target> [--glibc <ver>] [--package <pkg>]
  tools/cross-build.sh build <target> [options]

Build options:
  --release                  Build with --release profile (default: dev)
  --glibc <ver>              Target glibc ceiling for *-linux-gnu (default: 2.28)
  --package <pkg>            Cargo package to build (default: impasto-cli)
  --verify                   Verify ELF/Mach-O/PE arch and glibc/static ABI contract
  --package-archive <ver>    Create release archive (.tar.gz/.zip) + .sha256 for version
  --output-dir <dir>         Directory for packaged archives (default: current directory)
  --target-dir <dir>         Override CARGO_TARGET_DIR

Supported CLI targets:
  x86_64-unknown-linux-gnu      (cargo-zigbuild, glibc 2.28+)
  aarch64-unknown-linux-gnu     (cargo-zigbuild, glibc 2.28+)
  x86_64-unknown-linux-musl     (cargo-zigbuild, static)
  aarch64-unknown-linux-musl    (cargo-zigbuild, static)
  aarch64-apple-darwin          (macOS host, native/cross-arch)
  x86_64-apple-darwin           (macOS host, native/cross-arch)
  x86_64-pc-windows-msvc        (Windows native or Unix cargo-xwin)
  aarch64-pc-windows-msvc       (Windows native or Unix cargo-xwin)
EOF
}

host_os() {
    case "$(uname -s)" in
        Darwin) echo "macos" ;;
        Linux) echo "linux" ;;
        MINGW*|MSYS*|CYGWIN*) echo "windows" ;;
        *) uname -s ;;
    esac
}

require_cmd() {
    local cmd="$1"
    local hint="$2"
    if ! command -v "$cmd" >/dev/null 2>&1; then
        echo "Missing required tool '$cmd'. $hint" >&2
        exit 1
    fi
}

ensure_rust_target() {
    local triple="$1"
    if command -v rustup >/dev/null 2>&1; then
        if ! rustup target list --installed | grep -Fxq "$triple"; then
            echo "Rust target '$triple' is not installed. Run: rustup target add $triple" >&2
            exit 1
        fi
    fi
}

cmd_doctor() {
    local os arch
    os="$(host_os)"
    arch="$(uname -m)"
    echo "Host: ${os} (${arch})"
    echo ""
    echo "Tooling:"
    for tool in rustc cargo rustup zig cargo-zigbuild cargo-xwin cargo-nextest mold lld clang; do
        if command -v "$tool" >/dev/null 2>&1; then
            local ver
            case "$tool" in
                zig) ver="$(zig version 2>/dev/null || echo ok)" ;;
                *) ver="$("$tool" --version 2>/dev/null | head -n 1 || echo ok)" ;;
            esac
            printf "  [ok]      %-16s %s\n" "$tool" "$ver"
        else
            printf "  [missing] %-16s\n" "$tool"
        fi
    done

    echo ""
    echo "Recommended install commands (for missing tools):"
    if [[ "$os" == "macos" ]]; then
        echo "  brew install zig"
    elif [[ "$os" == "linux" ]]; then
        echo "  sudo apt-get install -y mold clang   # fast host linker"
        echo "  # Install zig from https://ziglang.org/download/ or mise/asdf/nix"
    fi
    echo "  cargo install --locked cargo-zigbuild"
    echo "  cargo install --locked cargo-xwin     # optional: cross-compile Windows MSVC from Unix"
    echo "  cargo install --locked cargo-nextest  # optional: faster parallel Rust tests"

    echo ""
    echo "CLI Cross-Compilation Rust Targets:"
    local installed=""
    if command -v rustup >/dev/null 2>&1; then
        installed="$(rustup target list --installed)"
    fi
    for triple in \
        x86_64-unknown-linux-gnu \
        aarch64-unknown-linux-gnu \
        x86_64-unknown-linux-musl \
        aarch64-unknown-linux-musl \
        aarch64-apple-darwin \
        x86_64-apple-darwin \
        x86_64-pc-windows-msvc \
        aarch64-pc-windows-msvc \
        wasm32-unknown-unknown; do
        if grep -Fxq "$triple" <<<"$installed"; then
            printf "  [ok]      %s\n" "$triple"
        else
            printf "  [missing] %s\n" "$triple"
        fi
    done
}

cmd_setup() {
    require_cmd rustup "Install rustup from https://rustup.rs"
    local targets=()
    if [[ $# -eq 0 || "${1:-}" == "--all" ]]; then
        targets=(
            x86_64-unknown-linux-gnu
            aarch64-unknown-linux-gnu
            x86_64-unknown-linux-musl
            aarch64-unknown-linux-musl
            wasm32-unknown-unknown
        )
        if [[ "$(host_os)" == "macos" ]]; then
            targets+=(aarch64-apple-darwin x86_64-apple-darwin)
        fi
    else
        targets=("$@")
    fi
    echo "Installing Rust targets: ${targets[*]}"
    rustup target add "${targets[@]}"
}

run_cargo_for_target() {
    local action="$1"
    local target="$2"
    local glibc="$3"
    local release="$4"
    local package="$5"
    local target_dir="$6"

    local base_target="${target%%.*}"
    ensure_rust_target "$base_target"

    local args=(--locked --manifest-path "$ROOT/Cargo.toml" -p "$package")
    if [[ "$package" == "impasto-cli" ]]; then
        args+=(--bins)
    fi
    if [[ "$release" == "true" ]]; then
        args+=(--release)
    fi
    if [[ -n "$target_dir" ]]; then
        args+=(--target-dir "$target_dir")
    fi

    case "$base_target" in
        *-unknown-linux-gnu)
            require_cmd zig "Install Zig (e.g. brew install zig or https://ziglang.org/download/)."
            require_cmd cargo-zigbuild "Run: cargo install --locked cargo-zigbuild"
            local zig_target="${base_target}.${glibc}"
            if [[ "$action" == "check" ]]; then
                cargo zigbuild --check "${args[@]}" --target "$zig_target"
            else
                cargo zigbuild "${args[@]}" --target "$zig_target"
            fi
            ;;
        *-unknown-linux-musl|*-pc-windows-gnu)
            require_cmd zig "Install Zig (e.g. brew install zig or https://ziglang.org/download/)."
            require_cmd cargo-zigbuild "Run: cargo install --locked cargo-zigbuild"
            if [[ "$action" == "check" ]]; then
                cargo zigbuild --check "${args[@]}" --target "$base_target"
            else
                cargo zigbuild "${args[@]}" --target "$base_target"
            fi
            ;;
        *-apple-darwin)
            if [[ "$(host_os)" != "macos" ]]; then
                echo "Building $base_target requires a macOS host with Xcode Command Line Tools." >&2
                exit 1
            fi
            MACOSX_DEPLOYMENT_TARGET="$DEFAULT_MACOS_MIN" \
                cargo "$action" "${args[@]}" --target "$base_target"
            ;;
        *-pc-windows-msvc)
            if [[ "$(host_os)" == "windows" ]]; then
                cargo "$action" "${args[@]}" --target "$base_target"
            else
                require_cmd cargo-xwin "Run: cargo install --locked cargo-xwin"
                cargo xwin "$action" "${args[@]}" --target "$base_target"
            fi
            ;;
        wasm32-unknown-unknown)
            cargo "$action" "${args[@]}" --target "$base_target"
            ;;
        *)
            echo "Unsupported cross-build target: $target" >&2
            exit 2
            ;;
    esac
}

package_cli_archive() {
    local target="$1"
    local version="$2"
    local bin_dir="$3"
    local output_dir="$4"

    "$(python_bin)" - "$ROOT" "$target" "$version" "$bin_dir" "$output_dir" <<'PY'
import hashlib
import shutil
import sys
import tarfile
import tempfile
import zipfile
from pathlib import Path

root = Path(sys.argv[1])
target = sys.argv[2]
version = sys.argv[3].lstrip("v")
bin_dir = Path(sys.argv[4])
out_dir = Path(sys.argv[5])
out_dir.mkdir(parents=True, exist_ok=True)

is_windows = "windows" in target
ext = ".exe" if is_windows else ""
pkg = f"impasto-cli-{target}-v{version}"
bins = [bin_dir / f"impasto{ext}", bin_dir / f"cargo-impasto{ext}"]
for b in bins:
    if not b.is_file():
        raise SystemExit(f"Missing expected binary: {b}")

with tempfile.TemporaryDirectory() as tmp:
    stage = Path(tmp) / pkg
    stage.mkdir(parents=True)
    for b in bins:
        shutil.copy2(b, stage / b.name)
    for meta in ("LICENSE", "NOTICE"):
        shutil.copy2(root / meta, stage / meta)

    if is_windows:
        archive = out_dir / f"{pkg}.zip"
        with zipfile.ZipFile(archive, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=9) as zf:
            for item in sorted(stage.rglob("*")):
                zf.write(item, item.relative_to(stage.parent))
    else:
        archive = out_dir / f"{pkg}.tar.gz"
        with tarfile.open(archive, "w:gz", compresslevel=9) as tf:
            for item in sorted(stage.rglob("*")):
                tf.add(item, arcname=str(item.relative_to(stage.parent)))

digest = hashlib.sha256(archive.read_bytes()).hexdigest()
checksum = out_dir / f"{archive.name}.sha256"
checksum.write_text(f"{digest}  {archive.name}\n", encoding="utf-8")
print(f"Packaged {archive} ({archive.stat().st_size / (1024 * 1024):.1f} MiB)")
print(f"Checksum {checksum} ({digest[:16]}...)")
PY
}

cmd_build_or_check() {
    local action="$1"
    shift
    if [[ $# -lt 1 ]]; then
        usage >&2
        exit 2
    fi
    local target="$1"
    shift

    local release="false"
    local glibc="$DEFAULT_GLIBC"
    local package="impasto-cli"
    local verify="false"
    local archive_version=""
    local output_dir="."
    local target_dir="${CARGO_TARGET_DIR:-}"

    while [[ $# -gt 0 ]]; do
        case "$1" in
            --release) release="true"; shift ;;
            --glibc) glibc="$2"; shift 2 ;;
            --package) package="$2"; shift 2 ;;
            --verify) verify="true"; shift ;;
            --package-archive) archive_version="$2"; shift 2 ;;
            --output-dir) output_dir="$2"; shift 2 ;;
            --target-dir) target_dir="$2"; shift 2 ;;
            -h|--help) usage; exit 0 ;;
            *) echo "Unknown option: $1" >&2; usage >&2; exit 2 ;;
        esac
    done

    local base_target="${target%%.*}"
    run_cargo_for_target "$action" "$target" "$glibc" "$release" "$package" "$target_dir"

    if [[ "$action" != "build" ]]; then
        return 0
    fi

    local resolved_target_dir="${target_dir:-$ROOT/target}"
    local profile_dir="debug"
    if [[ "$release" == "true" ]]; then
        profile_dir="release"
    fi
    local bin_dir="${resolved_target_dir}/${base_target}/${profile_dir}"
    local ext=""
    if [[ "$base_target" == *windows* ]]; then
        ext=".exe"
    fi

    if [[ "$verify" == "true" && "$package" == "impasto-cli" ]]; then
        local verify_args=(--target "$base_target")
        if [[ "$base_target" == *-unknown-linux-gnu ]]; then
            verify_args+=(--max-glibc "$glibc")
        fi
        "$(python_bin)" "$ROOT/tools/verify-cross-artifact.py" \
            "${verify_args[@]}" \
            "${bin_dir}/impasto${ext}" \
            "${bin_dir}/cargo-impasto${ext}"
    fi

    if [[ -n "$archive_version" && "$package" == "impasto-cli" ]]; then
        package_cli_archive "$base_target" "$archive_version" "$bin_dir" "$output_dir"
    fi
}

main() {
    if [[ $# -lt 1 ]]; then
        usage >&2
        exit 2
    fi
    local subcommand="$1"
    shift
    case "$subcommand" in
        doctor) cmd_doctor "$@" ;;
        setup) cmd_setup "$@" ;;
        check) cmd_build_or_check check "$@" ;;
        build) cmd_build_or_check build "$@" ;;
        -h|--help) usage ;;
        *) echo "Unknown subcommand: $subcommand" >&2; usage >&2; exit 2 ;;
    esac
}

main "$@"
