#!/usr/bin/env python3
"""Process-level startup, idle CPU/memory, and binary size sampler (impasto-bench/1)."""

from __future__ import annotations

import argparse
import csv
import json
import os
import platform
import re
import signal
import statistics
import subprocess
import sys
import threading
import time
from pathlib import Path

SCHEMA = "impasto-bench/1"
STARTUP_RE = re.compile(r"impasto::startup\s+first_frame\s+(\d+)")


def write_outputs(prefix: Path, payload: dict, rows: list[dict], fieldnames: list[str]) -> None:
    prefix.parent.mkdir(parents=True, exist_ok=True)
    json_path = Path(f"{prefix}.json")
    csv_path = Path(f"{prefix}.csv")
    json_path.write_text(json.dumps(payload, indent=2) + "\n", encoding="utf-8")
    with csv_path.open("w", newline="", encoding="utf-8") as handle:
        writer = csv.DictWriter(handle, fieldnames=fieldnames)
        writer.writeheader()
        for row in rows:
            writer.writerow(row)


def tree_pids(root_pid: int) -> list[int]:
    if sys.platform.startswith("linux") and Path("/proc").is_dir():
        children: dict[int, list[int]] = {}
        for entry in Path("/proc").iterdir():
            if not entry.name.isdigit():
                continue
            try:
                stat = (entry / "stat").read_text(encoding="utf-8", errors="ignore")
                after = stat.rsplit(")", 1)[-1].split()
                ppid = int(after[1])
                children.setdefault(ppid, []).append(int(entry.name))
            except Exception:
                continue
        stack = [root_pid]
        seen = set()
        while stack:
            pid = stack.pop()
            if pid in seen:
                continue
            seen.add(pid)
            stack.extend(children.get(pid, []))
        return sorted(seen)

    out = subprocess.check_output(["ps", "-axo", "pid=,ppid="], text=True)
    children = {}
    for line in out.splitlines():
        parts = line.split()
        if len(parts) == 2 and parts[0].isdigit() and parts[1].isdigit():
            children.setdefault(int(parts[1]), []).append(int(parts[0]))
    stack = [root_pid]
    seen = set()
    while stack:
        pid = stack.pop()
        if pid in seen:
            continue
        seen.add(pid)
        stack.extend(children.get(pid, []))
    return sorted(seen)


def sample_tree(root_pid: int) -> tuple[float | None, float]:
    pids = tree_pids(root_pid)
    if not pids:
        return None, 0.0
    if sys.platform.startswith("linux") and Path("/proc").is_dir():
        rss_kb = 0
        for pid in pids:
            try:
                text = (Path("/proc") / str(pid) / "smaps_rollup").read_text(encoding="utf-8", errors="ignore")
                for line in text.splitlines():
                    if line.startswith("Rss:"):
                        rss_kb += int(line.split()[1])
                        break
            except Exception:
                continue
        return None, round(rss_kb / 1024.0, 2)

    pid_arg = ",".join(str(pid) for pid in pids)
    out = subprocess.check_output(["ps", "-p", pid_arg, "-o", "rss=,%cpu="], text=True)
    rss_kb = 0
    cpu = 0.0
    for line in out.splitlines():
        parts = line.split()
        if len(parts) >= 2:
            rss_kb += int(parts[0])
            cpu += float(parts[1])
    return round(cpu, 2), round(rss_kb / 1024.0, 2)


def terminate_process(proc: subprocess.Popen[str]) -> None:
    if proc.poll() is not None:
        return
    try:
        proc.send_signal(signal.SIGTERM)
        proc.wait(timeout=3.0)
    except subprocess.TimeoutExpired:
        proc.kill()
        proc.wait(timeout=3.0)


def cmd_startup(args: argparse.Namespace) -> int:
    cmd = args.cmd[1:] if args.cmd and args.cmd[0] == "--" else args.cmd
    if not cmd:
        raise SystemExit("startup requires a command after --")
    samples: list[dict] = []
    for run_idx in range(args.runs):
        env = {**os.environ, "IMPASTO_FPS": "1", "IMPASTO_DEVTOOLS": "0"}
        t0 = time.monotonic()
        proc = subprocess.Popen(
            cmd,
            env=env,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            bufsize=1,
            start_new_session=True,
        )
        assert proc.stdout is not None
        first_frame_ms: int | None = None
        timed_out = threading.Event()

        def stop_on_timeout() -> None:
            timed_out.set()
            try:
                # Descendants can keep the pipe open after the direct child exits.
                os.killpg(proc.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass

        watchdog = threading.Timer(max(0.0, t0 + args.timeout - time.monotonic()), stop_on_timeout)
        watchdog.start()
        try:
            with proc.stdout:
                for raw in proc.stdout:
                    if timed_out.is_set():
                        break
                    if match := STARTUP_RE.search(raw):
                        first_frame_ms = int(match.group(1))
                        break
        finally:
            watchdog.cancel()
            watchdog.join()
            terminate_process(proc)
        if first_frame_ms is not None:
            status = "ok"
        else:
            status = "timeout" if timed_out.is_set() else "missing_first_frame"
        samples.append(
            {
                "run": run_idx + 1,
                "status": status,
                "first_frame_ms": first_frame_ms,
                "wall_ms": round((time.monotonic() - t0) * 1000.0, 1),
            }
        )
    valid = [s["first_frame_ms"] for s in samples if s["first_frame_ms"] is not None]
    summary = {
        "valid_runs": len(valid),
        "median_first_frame_ms": statistics.median(valid) if valid else None,
        "min_first_frame_ms": min(valid) if valid else None,
        "max_first_frame_ms": max(valid) if valid else None,
    }
    payload = {
        "schema": SCHEMA,
        "kind": "startup",
        "platform": platform.platform(),
        "command": cmd,
        "summary": summary,
        "samples": samples,
    }
    write_outputs(
        Path(args.out),
        payload,
        samples,
        ["run", "status", "first_frame_ms", "wall_ms"],
    )
    print(json.dumps(summary, indent=2))
    return 0 if valid else 1


def cmd_run(args: argparse.Namespace) -> int:
    cmd = args.cmd[1:] if args.cmd and args.cmd[0] == "--" else args.cmd
    if not cmd:
        raise SystemExit("run requires a command after --")
    samples: list[dict] = []
    for round_idx in range(args.rounds):
        env = {**os.environ, "IMPASTO_DEVTOOLS": "0"}
        proc = subprocess.Popen(cmd, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        cpus: list[float] = []
        rss_values: list[float] = []
        status = "ok"
        try:
            time.sleep(min(2.0, args.seconds))
            end = time.monotonic() + args.seconds
            while time.monotonic() < end:
                if proc.poll() is not None:
                    status = f"exited:{proc.returncode}"
                    break
                cpu, rss_mb = sample_tree(proc.pid)
                if cpu is not None:
                    cpus.append(cpu)
                rss_values.append(rss_mb)
                time.sleep(1.0)
        finally:
            terminate_process(proc)
        samples.append(
            {
                "round": round_idx + 1,
                "status": status,
                "cpu_mean_pct": round(statistics.mean(cpus), 2) if cpus else None,
                "rss_median_mib": round(statistics.median(rss_values), 2) if rss_values else None,
                "rss_max_mib": round(max(rss_values), 2) if rss_values else None,
            }
        )
    valid_rss = [s["rss_median_mib"] for s in samples if s["rss_median_mib"] is not None]
    valid_cpu = [s["cpu_mean_pct"] for s in samples if s["cpu_mean_pct"] is not None]
    summary = {
        "rss_median_mib": round(statistics.median(valid_rss), 2) if valid_rss else None,
        "cpu_mean_pct": round(statistics.mean(valid_cpu), 2) if valid_cpu else None,
    }
    payload = {
        "schema": SCHEMA,
        "kind": "run",
        "platform": platform.platform(),
        "command": cmd,
        "summary": summary,
        "samples": samples,
    }
    write_outputs(
        Path(args.out),
        payload,
        samples,
        ["round", "status", "cpu_mean_pct", "rss_median_mib", "rss_max_mib"],
    )
    print(json.dumps(summary, indent=2))
    return 0 if valid_rss else 1


def path_bytes(target: Path) -> int:
    if target.is_file():
        return target.stat().st_size
    if target.is_dir():
        return sum(p.stat().st_size for p in target.rglob("*") if p.is_file())
    raise SystemExit(f"missing size target: {target}")


def cmd_size(args: argparse.Namespace) -> int:
    rows: list[dict] = []
    for item in args.items:
        name, sep, raw_path = item.partition("=")
        if not sep:
            raise SystemExit(f"expected name=path, got {item!r}")
        size_bytes = path_bytes(Path(raw_path))
        rows.append(
            {
                "name": name,
                "path": raw_path,
                "bytes": size_bytes,
                "mib": round(size_bytes / (1024.0 * 1024.0), 3),
            }
        )
    payload = {
        "schema": SCHEMA,
        "kind": "size",
        "platform": platform.platform(),
        "samples": rows,
    }
    write_outputs(Path(args.out), payload, rows, ["name", "path", "bytes", "mib"])
    print(json.dumps(rows, indent=2))
    return 0


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = ap.add_subparsers(dest="subcmd", required=True)
    s = sub.add_parser("startup")
    s.add_argument("--runs", type=int, default=5)
    s.add_argument("--timeout", type=float, default=15.0)
    s.add_argument("--out", required=True)
    s.add_argument("cmd", nargs=argparse.REMAINDER)

    r = sub.add_parser("run")
    r.add_argument("--rounds", type=int, default=3)
    r.add_argument("--seconds", type=float, default=10.0)
    r.add_argument("--out", required=True)
    r.add_argument("cmd", nargs=argparse.REMAINDER)

    z = sub.add_parser("size")
    z.add_argument("--out", required=True)
    z.add_argument("items", nargs="+")

    args = ap.parse_args()
    if args.subcmd == "startup":
        return cmd_startup(args)
    if args.subcmd == "run":
        return cmd_run(args)
    return cmd_size(args)


if __name__ == "__main__":
    sys.exit(main())
