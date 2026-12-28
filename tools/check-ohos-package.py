#!/usr/bin/env python3
"""Check packaged HarmonyOS/OpenHarmony HAP/HAR native libraries, API baseline, and bundle layout."""

import argparse
import json
from pathlib import Path
import struct
import zipfile


MACHINES = {"arm64-v8a": 183}
REQUIRED_LIBS = {"libimpasto.so", "libc++_shared.so"}
FORBIDDEN_NEEDED_PREFIXES = ("libstdc++.so", "libfontconfig.so", "libGL.so")

# Direct DT_NEEDED system libraries guaranteed present on HarmonyOS NEXT API 12 (5.0.0) baseline.
# Higher-API libraries (API 13..=21) must be loaded dynamically via OhosNdkVTable so API 12
# devices never fail dynamic linker resolution at startup.
API12_ALLOWED_NEEDED = {
    "libc.so",
    "libm.so",
    "libdl.so",
    "libc++_shared.so",
    "libz.so",
    "libEGL.so",
    "libGLESv2.so",
    "libGLESv3.so",
    "libvulkan.so",
    "libace_napi.z.so",
    "libace_ndk.z.so",
    "libnative_window.so",
    "libnative_vsync.so",
    "libnative_buffer.so",
    "libnative_image.so",
    "librawfile.z.so",
    "libhilog_ndk.z.so",
    "libhitrace_ndk.z.so",
    "libdeviceinfo_ndk.z.so",
    "libqos.so",
    "libnative_display_manager.so",
    "libnative_display_soloist.so",
    "libpurgeable_memory_ndk.z.so",
    "libimage_source.so",
    "libpixelmap.so",
}

ELF_HEADER = struct.Struct("<16sHHIQQQIHHHHHH")
PROGRAM_HEADER = struct.Struct("<IIQQQQQQ")
DYNAMIC_ENTRY = struct.Struct("<qQ")

ET_DYN = 3
PT_LOAD = 1
PT_DYNAMIC = 2
DT_NULL = 0
DT_NEEDED = 1
DT_STRTAB = 5
DT_STRSZ = 10


def _vaddr_to_offset(loads, vaddr):
    for file_offset, seg_vaddr, filesz in loads:
        if seg_vaddr <= vaddr < seg_vaddr + filesz:
            return file_offset + (vaddr - seg_vaddr)
    return None


def inspect_elf(archive, entry, machine, enforce_api12_needed=False):
    with archive.open(entry) as elf:
        data = elf.read()
    if len(data) < ELF_HEADER.size:
        raise ValueError("file is smaller than an ELF64 header")
    ident, e_type, actual, _, _, phoff, _, _, _, phentsize, phnum, *_ = ELF_HEADER.unpack_from(data, 0)
    if not ident.startswith(b"\x7fELF\x02\x01"):
        raise ValueError("not a 64-bit little-endian ELF binary")
    if e_type != ET_DYN:
        raise ValueError(f"expected shared object (ET_DYN), got e_type={e_type}")
    if actual != machine:
        raise ValueError(f"ELF machine {actual} does not match ABI (expected {machine})")
    if phentsize < PROGRAM_HEADER.size or phoff + phentsize * phnum > len(data):
        raise ValueError("invalid ELF program header table")

    loads = []
    dyn_off = None
    dyn_size = 0
    for index in range(phnum):
        p_type, _, p_offset, p_vaddr, _, p_filesz, _, p_align = PROGRAM_HEADER.unpack_from(
            data, phoff + phentsize * index
        )
        if p_type == PT_LOAD:
            loads.append((p_offset, p_vaddr, p_filesz, p_align))
        elif p_type == PT_DYNAMIC:
            dyn_off = p_offset
            dyn_size = p_filesz

    if not loads:
        raise ValueError("ELF has no PT_LOAD segments")

    needed = []
    if dyn_off is not None and dyn_off + dyn_size <= len(data):
        needed_offsets = []
        strtab_vaddr = None
        strtab_size = 0
        pos = dyn_off
        end = dyn_off + dyn_size
        while pos + DYNAMIC_ENTRY.size <= end:
            tag, val = DYNAMIC_ENTRY.unpack_from(data, pos)
            pos += DYNAMIC_ENTRY.size
            if tag == DT_NULL:
                break
            if tag == DT_NEEDED:
                needed_offsets.append(val)
            elif tag == DT_STRTAB:
                strtab_vaddr = val
            elif tag == DT_STRSZ:
                strtab_size = val
        if strtab_vaddr is not None and needed_offsets:
            load_ranges = [(off, va, sz) for off, va, sz, _ in loads]
            strtab_off = _vaddr_to_offset(load_ranges, strtab_vaddr)
            if strtab_off is not None:
                strtab_end = min(len(data), strtab_off + strtab_size) if strtab_size else len(data)
                for off in needed_offsets:
                    start = strtab_off + off
                    if start < strtab_end:
                        nul = data.find(b"\x00", start, strtab_end)
                        raw = data[start : strtab_end if nul == -1 else nul]
                        needed.append(raw.decode("utf-8", errors="replace"))

    for lib in needed:
        if any(lib.startswith(prefix) for prefix in FORBIDDEN_NEEDED_PREFIXES):
            raise ValueError(f"forbidden dynamic dependency {lib}")
        if enforce_api12_needed and lib not in API12_ALLOWED_NEEDED:
            raise ValueError(
                f"DT_NEEDED {lib} is outside the API 12 baseline whitelist; load dynamically via OhosNdkVTable"
            )

    min_align = min(align for *_, align in loads)
    return min_align, needed


def check_hap(
    package,
    abis,
    max_needed_api=None,
    expect_min_api=None,
    expect_build_mode=None,
    expect_bytecode=False,
):
    found = {abi: set() for abi in abis}
    module_json = None
    has_app_js = False
    has_app_bin = False
    enforce_api12 = max_needed_api == 12
    with zipfile.ZipFile(package) as archive:
        for entry in archive.infolist():
            name = entry.filename
            if name == "module.json":
                module_json = json.loads(archive.read(entry).decode("utf-8"))
            elif name == "resources/rawfile/app.js":
                has_app_js = True
            elif name == "resources/rawfile/app.bin":
                has_app_bin = True
            elif name.startswith("libs/") and name.endswith(".so"):
                parts = name.removeprefix("libs/").split("/", 1)
                if len(parts) != 2:
                    raise ValueError(f"malformed native library path {name}")
                abi, lib_name = parts
                if abi not in found:
                    raise ValueError(f"unexpected native ABI {abi}")
                if lib_name in found[abi]:
                    raise ValueError(f"duplicate library {name}")
                found[abi].add(lib_name)
                try:
                    boundary, needed = inspect_elf(
                        archive,
                        entry,
                        MACHINES[abi],
                        enforce_api12_needed=enforce_api12 and lib_name == "libimpasto.so",
                    )
                except (ValueError, struct.error) as error:
                    raise ValueError(f"{name}: {error}") from error
                print(
                    f"{name}: ELF64 AArch64 DYN, min PT_LOAD align={boundary:,}, DT_NEEDED={needed}"
                )

    if module_json is None:
        raise ValueError("HAP is missing module.json")
    app_info = module_json.get("app", {})
    min_api_raw = app_info.get("minAPIVersion")
    build_mode = app_info.get("buildMode")
    if expect_min_api is not None:
        # HarmonyOS encodes API 12 as 50000012, API 13 as 50001013, etc. (last 3 digits = API level).
        actual_api = (min_api_raw % 1000) if isinstance(min_api_raw, int) else None
        if actual_api != expect_min_api:
            raise ValueError(
                f"module.json minAPIVersion={min_api_raw} (API {actual_api}), expected API {expect_min_api}"
            )
    if expect_build_mode is not None and build_mode != expect_build_mode:
        raise ValueError(f"module.json buildMode={build_mode!r}, expected {expect_build_mode!r}")

    if expect_bytecode:
        if not has_app_bin:
            raise ValueError("HAP is missing resources/rawfile/app.bin for bytecode release")
        if has_app_js:
            raise ValueError("HAP contains stale resources/rawfile/app.js alongside app.bin")
    elif not (has_app_js or has_app_bin):
        raise ValueError("HAP is missing resources/rawfile/app.js (or app.bin)")

    for abi, libraries in found.items():
        if missing := REQUIRED_LIBS - libraries:
            raise ValueError(f"{abi}: missing {', '.join(sorted(missing))}")

    print(
        f"HAP verified: minAPIVersion={min_api_raw}, buildMode={build_mode}, "
        f"script={'app.bin' if has_app_bin else 'app.js'}"
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path)
    parser.add_argument("--abi", action="append", choices=MACHINES)
    parser.add_argument("--max-needed-api", type=int, default=None)
    parser.add_argument("--expect-min-api", type=int, default=None)
    parser.add_argument("--expect-build-mode", choices=("debug", "release"), default=None)
    parser.add_argument("--expect-bytecode", action="store_true")
    args = parser.parse_args()
    if args.package.suffix != ".hap":
        parser.error("expected a .hap package")
    try:
        check_hap(
            args.package,
            args.abi or list(MACHINES),
            max_needed_api=args.max_needed_api,
            expect_min_api=args.expect_min_api,
            expect_build_mode=args.expect_build_mode,
            expect_bytecode=args.expect_bytecode,
        )
    except (ValueError, OSError, zipfile.BadZipFile, json.JSONDecodeError) as error:
        parser.exit(1, f"{error}\n")


if __name__ == "__main__":
    main()
