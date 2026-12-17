#!/usr/bin/env python3
"""Verify cross-compiled Impasto CLI artifacts match target architecture and ABI contracts."""

from __future__ import annotations

import argparse
import re
import struct
import sys
from pathlib import Path

ELF_MAGIC = b"\x7fELF"
ELF_CLASS_64 = 2
ELF_DATA_LE = 1
ELF_PT_INTERP = 3
ELF_SHT_DYNAMIC = 6
ELF_SHT_GNU_VERNEED = 0x6FFFFFFE
ELF_DT_NULL = 0
ELF_DT_NEEDED = 1
ELF_MACHINES = {
    "x86_64": 62,
    "aarch64": 183,
}

MACHO_MAGIC_64_LE = 0xFEEDFACF
MACHO_CPU_TYPES = {
    "x86_64": 0x01000007,
    "aarch64": 0x0100000C,
}

PE_MACHINES = {
    "x86_64": 0x8664,
    "aarch64": 0xAA64,
}

FORBIDDEN_LINUX_LIBS = (
    "libfontconfig.so",
    "libstdc++.so",
    "libgcc_s.so",
)

GLIBC_VERSION_RE = re.compile(r"^GLIBC_(\d+)\.(\d+)(?:\.(\d+))?$")


def parse_version_tuple(raw: str) -> tuple[int, ...]:
    parts = tuple(int(part) for part in raw.strip().split("."))
    if len(parts) < 2:
        raise ValueError(f"Expected MAJOR.MINOR version, got {raw!r}")
    return parts


def _read_cstr(buf: bytes, offset: int) -> str:
    if offset < 0 or offset >= len(buf):
        return ""
    end = buf.find(b"\x00", offset)
    if end == -1:
        end = len(buf)
    return buf[offset:end].decode("utf-8", errors="replace")


def _read_slice(fp, offset: int, size: int) -> bytes:
    fp.seek(offset)
    return fp.read(size)


def parse_elf(path: Path) -> dict:
    with path.open("rb") as fp:
        ehdr = fp.read(64)
        if len(ehdr) < 64 or ehdr[:4] != ELF_MAGIC:
            raise ValueError("Not a valid 64-bit ELF binary")
        if ehdr[4] != ELF_CLASS_64 or ehdr[5] != ELF_DATA_LE:
            raise ValueError("Expected 64-bit little-endian ELF binary")

        e_machine = struct.unpack_from("<H", ehdr, 18)[0]
        e_phoff = struct.unpack_from("<Q", ehdr, 32)[0]
        e_shoff = struct.unpack_from("<Q", ehdr, 40)[0]
        e_phentsize, e_phnum, e_shentsize, e_shnum = struct.unpack_from("<HHHH", ehdr, 54)

        has_interp = False
        if e_phoff and e_phnum and e_phentsize >= 4:
            phdrs = _read_slice(fp, e_phoff, e_phentsize * e_phnum)
            for idx in range(e_phnum):
                off = idx * e_phentsize
                if off + 4 > len(phdrs):
                    break
                if struct.unpack_from("<I", phdrs, off)[0] == ELF_PT_INTERP:
                    has_interp = True
                    break

        needed_libs: list[str] = []
        glibc_versions: set[tuple[int, ...]] = set()

        if e_shoff and e_shnum and e_shentsize >= 64:
            shdrs_raw = _read_slice(fp, e_shoff, e_shentsize * e_shnum)
            sections: list[tuple[int, int, int, int]] = []
            for idx in range(e_shnum):
                off = idx * e_shentsize
                if off + 64 > len(shdrs_raw):
                    break
                sh_type = struct.unpack_from("<I", shdrs_raw, off + 4)[0]
                sh_offset = struct.unpack_from("<Q", shdrs_raw, off + 24)[0]
                sh_size = struct.unpack_from("<Q", shdrs_raw, off + 32)[0]
                sh_link = struct.unpack_from("<I", shdrs_raw, off + 40)[0]
                sections.append((sh_type, sh_offset, sh_size, sh_link))

            strtab_cache: dict[int, bytes] = {}

            def load_strtab(link_idx: int) -> bytes:
                if link_idx not in strtab_cache:
                    if 0 <= link_idx < len(sections):
                        _, s_off, s_size, _ = sections[link_idx]
                        strtab_cache[link_idx] = _read_slice(fp, s_off, s_size)
                    else:
                        strtab_cache[link_idx] = b""
                return strtab_cache[link_idx]

            for sh_type, sh_offset, sh_size, sh_link in sections:
                if sh_type == ELF_SHT_DYNAMIC and sh_size >= 16:
                    dyn = _read_slice(fp, sh_offset, sh_size)
                    dynstr = load_strtab(sh_link)
                    for pos in range(0, len(dyn) - 15, 16):
                        d_tag, d_val = struct.unpack_from("<qQ", dyn, pos)
                        if d_tag == ELF_DT_NULL:
                            break
                        if d_tag == ELF_DT_NEEDED:
                            lib = _read_cstr(dynstr, d_val)
                            if lib:
                                needed_libs.append(lib)
                elif sh_type == ELF_SHT_GNU_VERNEED and sh_size >= 16:
                    verneed = _read_slice(fp, sh_offset, sh_size)
                    dynstr = load_strtab(sh_link)
                    vn_off = 0
                    while vn_off + 16 <= len(verneed):
                        _, vn_cnt, _, vn_aux, vn_next = struct.unpack_from("<HHIII", verneed, vn_off)
                        aux_off = vn_off + vn_aux
                        for _ in range(vn_cnt):
                            if aux_off + 16 > len(verneed):
                                break
                            _, _, _, vna_name, vna_next = struct.unpack_from("<IHHII", verneed, aux_off)
                            name = _read_cstr(dynstr, vna_name)
                            if match := GLIBC_VERSION_RE.match(name):
                                nums = [int(match.group(1)), int(match.group(2))]
                                if match.group(3) is not None:
                                    nums.append(int(match.group(3)))
                                glibc_versions.add(tuple(nums))
                            if vna_next == 0:
                                break
                            aux_off += vna_next
                        if vn_next == 0:
                            break
                        vn_off += vn_next

    return {
        "machine": e_machine,
        "has_interp": has_interp,
        "glibc_versions": sorted(glibc_versions),
        "needed_libs": sorted(set(needed_libs)),
    }


def parse_macho(path: Path) -> dict:
    with path.open("rb") as fp:
        header = fp.read(8)
    if len(header) < 8:
        raise ValueError("File too short to be a Mach-O binary")
    magic, cputype = struct.unpack_from("<II", header, 0)
    if magic != MACHO_MAGIC_64_LE:
        raise ValueError(f"Expected 64-bit little-endian Mach-O magic, got 0x{magic:08x}")
    return {"cputype": cputype}


def parse_pe(path: Path) -> dict:
    with path.open("rb") as fp:
        dos = fp.read(64)
        if len(dos) < 64 or dos[:2] != b"MZ":
            raise ValueError("Not a valid PE/COFF executable (missing MZ header)")
        pe_offset = struct.unpack_from("<I", dos, 60)[0]
        fp.seek(pe_offset)
        pe = fp.read(6)
    if len(pe) < 6 or pe[:4] != b"PE\x00\x00":
        raise ValueError("Not a valid PE/COFF executable (missing PE signature)")
    machine = struct.unpack_from("<H", pe, 4)[0]
    return {"machine": machine}


def verify_binary(path: Path, target: str, max_glibc: str | None = None) -> str:
    if not path.is_file():
        raise ValueError(f"Binary not found: {path}")
    if path.stat().st_size == 0:
        raise ValueError(f"Binary is empty: {path}")

    parts = target.split("-")
    if len(parts) < 3:
        raise ValueError(f"Unsupported target triple: {target}")
    arch = parts[0]

    if "linux" in target:
        info = parse_elf(path)
        expected_machine = ELF_MACHINES.get(arch)
        if expected_machine is None:
            raise ValueError(f"Unsupported Linux architecture in {target}")
        if info["machine"] != expected_machine:
            raise ValueError(
                f"{path.name}: ELF machine {info['machine']} does not match {target} ({expected_machine})"
            )

        if target.endswith("-musl"):
            if info["has_interp"]:
                raise ValueError(f"{path.name}: musl build must be statically linked (found PT_INTERP)")
            if info["needed_libs"]:
                raise ValueError(
                    f"{path.name}: musl build unexpectedly requires shared libraries {info['needed_libs']}"
                )
            if info["glibc_versions"]:
                raise ValueError(f"{path.name}: musl build unexpectedly references GLIBC symbols")
            return f"{path.name}: ELF {arch} static (musl) OK"

        if not info["has_interp"]:
            raise ValueError(f"{path.name}: expected dynamically linked GNU binary (missing PT_INTERP)")

        for forbidden in FORBIDDEN_LINUX_LIBS:
            matches = [lib for lib in info["needed_libs"] if lib.startswith(forbidden)]
            if matches:
                raise ValueError(
                    f"{path.name}: references forbidden runtime shared library {matches}"
                )

        if max_glibc is not None and info["glibc_versions"]:
            limit = parse_version_tuple(max_glibc)
            highest = max(info["glibc_versions"])
            if highest > limit:
                highest_str = ".".join(str(n) for n in highest)
                raise ValueError(
                    f"{path.name}: requires GLIBC_{highest_str}, exceeding ceiling GLIBC_{max_glibc}"
                )

        max_seen = (
            ".".join(str(n) for n in max(info["glibc_versions"]))
            if info["glibc_versions"]
            else "none"
        )
        libs_str = ", ".join(info["needed_libs"]) if info["needed_libs"] else "none"
        return f"{path.name}: ELF {arch} glibc<={max_seen} (DT_NEEDED: {libs_str}) OK"

    if "apple-darwin" in target:
        info = parse_macho(path)
        expected_cpu = MACHO_CPU_TYPES.get(arch)
        if expected_cpu is None:
            raise ValueError(f"Unsupported Darwin architecture in {target}")
        if info["cputype"] != expected_cpu:
            raise ValueError(
                f"{path.name}: Mach-O cputype 0x{info['cputype']:x} does not match {target} (0x{expected_cpu:x})"
            )
        return f"{path.name}: Mach-O {arch} OK"

    if "windows" in target:
        info = parse_pe(path)
        expected_machine = PE_MACHINES.get(arch)
        if expected_machine is None:
            raise ValueError(f"Unsupported Windows architecture in {target}")
        if info["machine"] != expected_machine:
            raise ValueError(
                f"{path.name}: PE machine 0x{info['machine']:x} does not match {target} (0x{expected_machine:x})"
            )
        return f"{path.name}: PE {arch} OK"

    raise ValueError(f"Unsupported target triple for verification: {target}")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target", required=True, help="Rust target triple (without .glibc suffix)")
    parser.add_argument("--max-glibc", default=None, help="Maximum allowed GLIBC version (e.g. 2.28)")
    parser.add_argument("binaries", nargs="+", type=Path, help="Compiled binary paths to inspect")
    args = parser.parse_args()

    for binary in args.binaries:
        try:
            summary = verify_binary(binary, args.target, max_glibc=args.max_glibc)
            print(summary)
        except ValueError as error:
            print(f"ERROR: {error}", file=sys.stderr)
            return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
