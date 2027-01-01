#!/usr/bin/env python3
"""Compute, validate, and publish Impasto's crates.io closure in topological order."""

import argparse
import json
import os
import shutil
import subprocess
import sys
import tarfile
import tempfile
import time
import tomllib
import urllib.error
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
CRATES_IO_MAX_BYTES = 10 * 1024 * 1024
USER_AGENT = "impasto-publish-tool (https://github.com/peterich-rs/Impasto)"
FORBIDDEN_TARBALL_PARTS = (
    "/packages/",
    "/crates/dev-host/",
    "/examples/devtools-desktop/",
    "/gradle/.gradle/",
    "/gradle/build/",
    "/gradle/.kotlin/",
    "/.DS_Store",
)


def load_metadata() -> dict:
    raw = subprocess.check_output(
        ["cargo", "metadata", "--locked", "--format-version", "1"],
        cwd=ROOT,
        text=True,
    )
    return json.loads(raw)


def publish_closure(metadata: dict, root_pkg: str = "impasto-cli") -> list[dict]:
    """Return publishable workspace packages in topological order for `root_pkg`.

    Includes normal, build, and optional dependencies (all of which crates.io
    requires to be published) and excludes dev-only dependencies and packages
    with `publish = false` (`publish == []` in cargo metadata).
    """
    ws_ids = set(metadata["workspace_members"])
    pkgs = {p["id"]: p for p in metadata["packages"]}
    by_name = {pkgs[pid]["name"]: pid for pid in ws_ids}
    if root_pkg not in by_name:
        raise SystemExit(f"Root package `{root_pkg}` not found in workspace")

    # Use manifest dependencies (not only resolved active features) so optional
    # workspace dependencies across the closure (e.g. feature-gated deps) are included.
    visited: set[str] = set()
    order: list[dict] = []

    def dfs(pid: str) -> None:
        if pid in visited:
            return
        visited.add(pid)
        pkg = pkgs[pid]
        for dep in pkg["dependencies"]:
            if dep.get("kind") == "dev":
                continue
            dep_name = dep["name"]
            if dep_name in by_name:
                dfs(by_name[dep_name])
        if pkg.get("publish") == []:
            raise SystemExit(
                f"Package `{pkg['name']}` is required by `{root_pkg}` but has `publish = false`"
            )
        order.append(pkg)

    dfs(by_name[root_pkg])
    return order


def query_crates_io(crate_name: str) -> tuple[bool, set[str]]:
    url = f"https://crates.io/api/v1/crates/{crate_name}"
    req = urllib.request.Request(url, headers={"User-Agent": USER_AGENT})
    try:
        with urllib.request.urlopen(req, timeout=20) as resp:
            data = json.loads(resp.read().decode("utf-8"))
            versions = {v["num"] for v in data.get("versions", []) if not v.get("yanked")}
            return True, versions
    except urllib.error.HTTPError as err:
        if err.code == 404:
            return False, set()
        raise


def verify_crate_tarball(crate_path: Path, pkg_name: str) -> None:
    size = crate_path.stat().st_size
    if size > CRATES_IO_MAX_BYTES:
        raise SystemExit(
            f"{pkg_name}: {crate_path.name} is {size / (1024 * 1024):.2f} MiB (> 10 MiB crates.io limit)"
        )
    with tarfile.open(crate_path, "r:gz") as tf:
        members = tf.getmembers()
        for member in members:
            for forbidden in FORBIDDEN_TARBALL_PARTS:
                if forbidden in f"/{member.name}":
                    raise SystemExit(
                        f"{pkg_name}: packaged archive contains forbidden path `{member.name}`"
                    )
        manifest_members = [m for m in members if m.name == f"{crate_path.stem}/Cargo.toml"]
        if not manifest_members:
            manifest_members = [m for m in members if m.name.endswith("/Cargo.toml")]
        if not manifest_members:
            raise SystemExit(f"{pkg_name}: packaged archive is missing Cargo.toml")
        manifest_text = tf.extractfile(manifest_members[0]).read().decode("utf-8")
        if 'registry = "impasto"' in manifest_text:
            raise SystemExit(
                f"{pkg_name}: packaged Cargo.toml still references non-crates.io registry `impasto`"
            )


def find_leaf_crates(packages: list[dict]) -> list[dict]:
    closure_names = {pkg["name"] for pkg in packages}
    leaves = []
    for pkg in packages:
        has_internal_dep = any(
            dep.get("kind") != "dev" and dep["name"] in closure_names
            for dep in pkg["dependencies"]
        )
        if not has_internal_dep:
            leaves.append(pkg)
    return leaves


def verify_unpacked_closure(
    packages: list[dict],
    package_dir: Path,
    target_dir: Path,
) -> None:
    """Unpack every `.crate` tarball into an isolated dir and run `cargo check --locked`."""
    import re

    closure_map = {pkg["name"]: f"{pkg['name']}-{pkg['version']}" for pkg in packages}
    with tempfile.TemporaryDirectory(prefix="impasto-crate-verify-") as tmp:
        unpack_root = Path(tmp)
        member_dirs = []
        for pkg in packages:
            name = pkg["name"]
            version = pkg["version"]
            crate_file = package_dir / f"{name}-{version}.crate"
            with tarfile.open(crate_file, "r:gz") as tf:
                tf.extractall(unpack_root, filter="data")
            extracted = unpack_root / f"{name}-{version}"
            if not extracted.is_dir():
                raise SystemExit(f"Expected unpacked crate directory {extracted}")
            member_dirs.append(extracted.name)

            # In the isolated temp copy only, wire sibling unpublished crates by
            # relative path so we compile the exact packaged sources and build.rs.
            manifest_path = extracted / "Cargo.toml"
            text = manifest_path.read_text(encoding="utf-8")
            parsed = tomllib.loads(text)
            for table_name in ("dependencies", "build-dependencies", "dev-dependencies"):
                table = parsed.get(table_name)
                if not isinstance(table, dict):
                    continue
                for dep_alias, dep_spec in table.items():
                    if not isinstance(dep_spec, dict):
                        continue
                    real_name = dep_spec.get("package", dep_alias)
                    if real_name not in closure_map:
                        continue
                    rel_path = f"../{closure_map[real_name]}"
                    if "path" in dep_spec:
                        continue
                    header_pattern = re.compile(
                        rf"^(\[{re.escape(table_name)}\.(?:{re.escape(dep_alias)}|\"{re.escape(dep_alias)}\")\][ \t]*\n)",
                        re.MULTILINE,
                    )
                    text, count = header_pattern.subn(
                        rf'\1path = "{rel_path}"\n',
                        text,
                        count=1,
                    )
                    if count == 0:
                        inline_pattern = re.compile(
                            rf"^({re.escape(dep_alias)}\s*=\s*\{{[^}}]*)\}}",
                            re.MULTILINE,
                        )
                        text, count = inline_pattern.subn(
                            rf'\1, path = "{rel_path}" }}',
                            text,
                            count=1,
                        )
                    if count == 0:
                        raise SystemExit(
                            f"Could not patch sibling dependency `{dep_alias}` in unpacked {name}/Cargo.toml"
                        )
            manifest_path.write_text(text, encoding="utf-8")

        ws_manifest = unpack_root / "Cargo.toml"
        members_toml = ", ".join(f'"{m}"' for m in member_dirs)
        ws_manifest.write_text(
            f'[workspace]\nresolver = "3"\nmembers = [{members_toml}]\n',
            encoding="utf-8",
        )
        source_lock = ROOT / "Cargo.lock"
        if source_lock.is_file():
            shutil.copy2(source_lock, unpack_root / "Cargo.lock")
        subprocess.run(
            ["cargo", "metadata", "--format-version", "1"],
            cwd=unpack_root,
            check=True,
            stdout=subprocess.DEVNULL,
        )
        print(
            f"Running isolated unpacked `cargo check --locked --workspace` on all {len(packages)} crates..."
        )
        subprocess.run(
            [
                "cargo",
                "check",
                "--locked",
                "--workspace",
                "--target-dir",
                str(target_dir / "crate-verify"),
            ],
            cwd=unpack_root,
            check=True,
        )


def run_dry_run(packages: list[dict], allow_dirty: bool, skip_verify_build: bool) -> None:
    target_dir = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target"))
    package_dir = target_dir / "package"
    print(f"Packaging {len(packages)} crates together (workspace --no-verify)...")
    cmd = ["cargo", "package", "--locked", "--no-verify"]
    for pkg in packages:
        cmd.extend(["-p", pkg["name"]])
    if allow_dirty:
        cmd.append("--allow-dirty")
    subprocess.run(cmd, cwd=ROOT, check=True)

    for idx, pkg in enumerate(packages, 1):
        name = pkg["name"]
        version = pkg["version"]
        crate_file = package_dir / f"{name}-{version}.crate"
        if not crate_file.is_file():
            raise SystemExit(f"Expected packaged artifact {crate_file} not found")
        verify_crate_tarball(crate_file, name)
        size_kb = crate_file.stat().st_size / 1024
        print(f"  [{idx:2d}/{len(packages)}] OK  {name:28} {version} ({size_kb:.1f} KiB)")

    if skip_verify_build:
        print(
            "Skipped unpacked compilation verification (--skip-verify-build). "
            "Tarball size, manifest, and forbidden-path checks passed."
        )
        return

    leaves = find_leaf_crates(packages)
    for leaf in leaves:
        print(f"Running full `cargo package --locked -p {leaf['name']}` verification...")
        leaf_cmd = ["cargo", "package", "--locked", "-p", leaf["name"]]
        if allow_dirty:
            leaf_cmd.append("--allow-dirty")
        subprocess.run(leaf_cmd, cwd=ROOT, check=True)

    verify_unpacked_closure(packages, package_dir, target_dir)
    print(
        "All crates in the publish closure passed tarball, leaf-crate verify, "
        "and isolated unpacked `cargo check --locked` verification.\n"
        "Note: crates.io availability for unpublished sibling crates and non-host targets "
        "are verified at publish time (`--check-names` / `--execute`)."
    )


def run_check_names(packages: list[dict]) -> None:
    taken = []
    for pkg in packages:
        name = pkg["name"]
        version = pkg["version"]
        exists, versions = query_crates_io(name)
        if not exists:
            print(f"  AVAILABLE  {name}")
        elif version in versions:
            print(f"  PUBLISHED  {name} {version}")
        else:
            print(f"  TAKEN      {name} (existing versions: {sorted(versions)[-3:]})")
            taken.append(name)
        time.sleep(0.25)
    if taken:
        print(f"\nWarning: {len(taken)} crate name(s) already exist on crates.io: {taken}")


def run_execute(packages: list[dict], wait_seconds: int, allow_dirty: bool) -> None:
    for idx, pkg in enumerate(packages, 1):
        name = pkg["name"]
        version = pkg["version"]
        exists, versions = query_crates_io(name)
        if exists and version in versions:
            print(f"  [{idx:2d}/{len(packages)}] SKIP {name} {version} (already published)")
            continue
        print(f"  [{idx:2d}/{len(packages)}] PUBLISHING {name} {version}...")
        cmd = ["cargo", "publish", "--locked", "-p", name]
        if allow_dirty:
            cmd.append("--allow-dirty")
        for attempt in range(1, 6):
            result = subprocess.run(cmd, cwd=ROOT, text=True, capture_output=True)
            if result.returncode == 0:
                print(result.stdout, end="")
                break
            combined = f"{result.stdout}\n{result.stderr}"
            if "429" in combined or "rate limit" in combined.lower() or "Too Many Requests" in combined:
                backoff = 60 * attempt
                print(f"    crates.io rate limit hit; retrying in {backoff}s (attempt {attempt}/5)...")
                time.sleep(backoff)
                continue
            sys.stderr.write(combined)
            raise SystemExit(f"cargo publish failed for {name} {version}")
        else:
            raise SystemExit(f"Exhausted retries publishing {name} {version}")

        if idx < len(packages) and wait_seconds > 0:
            time.sleep(wait_seconds)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", default="impasto-cli", help="Root crate whose closure to publish")
    parser.add_argument("--allow-dirty", action="store_true", help="Pass --allow-dirty to cargo")
    parser.add_argument(
        "--skip-verify-build",
        action="store_true",
        help="In --dry-run, skip leaf verify and unpacked cargo check (tarball checks only)",
    )
    parser.add_argument("--wait-seconds", type=int, default=20, help="Pause between publishes for index sync")
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument("--list", action="store_true", help="Print topological publish order")
    group.add_argument("--dry-run", action="store_true", help="Package and validate all crates locally")
    group.add_argument("--check-names", action="store_true", help="Check crate name availability on crates.io")
    group.add_argument("--execute", action="store_true", help="Publish crates to crates.io")
    args = parser.parse_args()

    packages = publish_closure(load_metadata(), root_pkg=args.root)
    if args.list:
        for idx, pkg in enumerate(packages, 1):
            rel = Path(pkg["manifest_path"]).relative_to(ROOT)
            print(f"{idx:2d}. {pkg['name']:28} {pkg['version']:8} ({rel})")
    elif args.dry_run:
        run_dry_run(
            packages,
            allow_dirty=args.allow_dirty,
            skip_verify_build=args.skip_verify_build,
        )
    elif args.check_names:
        run_check_names(packages)
    elif args.execute:
        run_execute(packages, wait_seconds=args.wait_seconds, allow_dirty=args.allow_dirty)


if __name__ == "__main__":
    main()
