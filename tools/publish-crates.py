#!/usr/bin/env python3
"""Compute, validate, and publish Impasto's crates.io closure in topological order."""

import argparse
import json
import os
import subprocess
import sys
import tarfile
import time
import urllib.error
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
CRATES_IO_MAX_BYTES = 10 * 1024 * 1024
USER_AGENT = "impasto-publish-tool (https://github.com/peterich-rs/Impasto)"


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
    # workspace dependencies like `impasto-raster` on `impasto-testing` are included.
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
        manifest_members = [m for m in tf.getmembers() if m.name.endswith("/Cargo.toml")]
        if not manifest_members:
            raise SystemExit(f"{pkg_name}: packaged archive is missing Cargo.toml")
        manifest_text = tf.extractfile(manifest_members[0]).read().decode("utf-8")
        if 'registry = "impasto"' in manifest_text:
            raise SystemExit(
                f"{pkg_name}: packaged Cargo.toml still references non-crates.io registry `impasto`"
            )


def run_dry_run(packages: list[dict], allow_dirty: bool) -> None:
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
    print("All crates in the publish closure packaged cleanly.")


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
        run_dry_run(packages, allow_dirty=args.allow_dirty)
    elif args.check_names:
        run_check_names(packages)
    elif args.execute:
        run_execute(packages, wait_seconds=args.wait_seconds, allow_dirty=args.allow_dirty)


if __name__ == "__main__":
    main()
