#!/usr/bin/env python3
"""Build the raster engine or link its tests with the pinned OpenHarmony Skia build."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess


ROOT = Path(__file__).resolve().parents[1]
TARGET = "aarch64-unknown-linux-ohos"
FEATURES = "ganesh-gl-graphite-jpegd-jpege-pdf-textlayout-vulkan"
ARCHIVE = f"skia-binaries-3efd44b091e3bab76a56-{TARGET}-{FEATURES}.tar.gz"
SHA256 = "b549f2970540c3ff41273716da88813eb3eb68222e62a5575c0a821f85366a52"
GPU_SYMBOLS = (
    "C_GrGLInterface_MakeNativeInterface",
    "C_GrDirectContext_MakeGL",
    "C_GrDirectContexts_MakeVulkan",
    "C_ContextFactory_MakeVulkan",
    "C_Context_makeRecorder",
    "C_Context_submit",
)


def skia_binaries_url():
    directory = ROOT / "tools/ohos-skia"
    archive = directory / "0.159.0" / ARCHIVE
    if not archive.is_file():
        raise SystemExit(f"Missing vendored Skia archive: {archive}")
    with archive.open("rb") as data:
        if hashlib.file_digest(data, "sha256").hexdigest() != SHA256:
            raise SystemExit(f"Unexpected SHA-256 for {archive}. Expected {SHA256}.")
    # rust-skia expands both placeholders, rejecting a mismatched target or feature set.
    return f"file://{directory}/{{tag}}/skia-binaries-{{key}}.tar.gz"


def sdk_home():
    candidates = []
    for env_name in ("OHOS_NDK_HOME", "DEVECO_SDK_HOME"):
        configured = os.environ.get(env_name)
        if configured:
            base = Path(configured)
            candidates.extend((base, base / "default/openharmony", base / "openharmony"))
    candidates.extend(
        (
            Path("/Applications/DevEco-Studio.app/Contents/sdk/default/openharmony"),
            Path.home() / "Library/OpenHarmony/Sdk/6.1.1-LTS",
            Path.home() / "Library/OpenHarmony/Sdk/5.0.0-Release",
        )
    )
    for home in candidates:
        if (home / "native/llvm/bin" / f"{TARGET}-clang").is_file():
            return home.resolve()
    raise SystemExit(
        "Set OHOS_NDK_HOME (or install DevEco Studio) to the OpenHarmony SDK directory containing native/."
    )


def build_env(sdk):
    tools = sdk / "native/llvm/bin"
    clang = tools / f"{TARGET}-clang"
    env = os.environ.copy()
    for name in ("SKIA_SOURCE_DIR", "SKIA_DEBUG", "FORCE_SKIA_BUILD", "FORCE_SKIA_BINARIES_DOWNLOAD"):
        env.pop(name, None)
    env.update(
        OHOS_NDK_HOME=str(sdk),
        CC_aarch64_unknown_linux_ohos=str(clang),
        CXX_aarch64_unknown_linux_ohos=f"{clang}++",
        AR_aarch64_unknown_linux_ohos=str(tools / "llvm-ar"),
        CARGO_TARGET_AARCH64_UNKNOWN_LINUX_OHOS_LINKER=str(clang),
        BINDGEN_EXTRA_CLANG_ARGS_aarch64_unknown_linux_ohos=f"--sysroot={sdk / 'native/sysroot'}",
        SKIA_BINARIES_URL=skia_binaries_url(),
    )
    return env


def link_raster_tests(args, env):
    # Keep the Ganesh and Graphite entry points even though headless tests need no GPU.
    command = [
        "cargo", "rustc", *args, "--test", "raster_golden_suite",
        "--message-format=json-render-diagnostics", "--",
        *(f"-Clink-arg=-Wl,-u,{symbol}" for symbol in GPU_SYMBOLS),
    ]
    result = subprocess.run(command, cwd=ROOT, env=env, stdout=subprocess.PIPE, text=True)
    if result.returncode:
        raise SystemExit(result.returncode)
    for line in result.stdout.splitlines():
        item = json.loads(line)
        if item.get("executable") and item["target"]["name"] == "raster_golden_suite":
            return item["executable"]
    raise SystemExit("Cargo did not produce the raster test executable.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("build", "check", "dev-host"))
    parser.add_argument(
        "--profile",
        choices=("debug", "release", "release-profile"),
        default="debug",
        help="Cargo build profile (default: debug)",
    )
    options = parser.parse_args()
    sdk = sdk_home()
    print(f"OpenHarmony SDK: {sdk}", flush=True)
    env = build_env(sdk)
    profile_args = []
    if options.profile == "release":
        profile_args = ["--release"]
    elif options.profile == "release-profile":
        profile_args = ["--profile", "release-profile"]
    if options.action == "dev-host":
        raise SystemExit(
            subprocess.call(
                [
                    "cargo",
                    "build",
                    "--locked",
                    "--target",
                    TARGET,
                    *profile_args,
                    "-p",
                    "impasto-dev-host",
                    "--lib",
                ],
                cwd=ROOT,
                env=env,
            )
        )
    args = [
        "--locked",
        "--target",
        TARGET,
        *profile_args,
        "-p",
        "impasto-engine",
        "--features",
        "raster",
    ]
    if options.action == "build":
        raise SystemExit(subprocess.call(["cargo", "build", *args], cwd=ROOT, env=env))

    binary = link_raster_tests(args, env)
    nm = sdk / "native/llvm/bin/llvm-nm"
    symbols = subprocess.check_output(
        [nm, "--extern-only", "--defined-only", "--format=just-symbols", binary], text=True
    )
    required = {"C_SkSurfaces_Raster", "C_Paragraph_layout", *GPU_SYMBOLS}
    missing = required.difference(symbols.splitlines())
    if missing:
        raise SystemExit(f"Missing Skia symbols: {sorted(missing)}")
    print(f"Linked OHOS raster tests with SkParagraph, GL, Ganesh Vulkan and Graphite Vulkan: {binary}")


if __name__ == "__main__":
    main()
