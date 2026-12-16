#!/usr/bin/env python3
"""End-to-end jank benchmark: startup to first frame, animation, and 10k-row List scroll.

    python3 examples/bench/jank/jank.py                 # compare against baseline.json
    python3 examples/bench/jank/jank.py --runs 3 --write
    python3 examples/bench/jank/jank.py --stall 150     # verify startup stall regression gate
"""

from __future__ import annotations

import argparse
import ctypes
import json
import os
import re
import signal
import statistics
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
BENCH_ROOT = HERE.parent
REPO = BENCH_ROOT.parent.parent
BASELINE = HERE / "baseline.json"
JANK_ENTRY = BENCH_ROOT / "src/jank.tsx"
DEFAULT_ASSETS = REPO / "crates/embedder/macos/assets"

STARTUP_RE = re.compile(r"impasto::startup\s+first_frame\s+(?P<ms>\d+)")
MARK_RE = re.compile(r"@@jank\s+(?P<name>animation|scroll|done)")
FPS_RE = re.compile(
    r"impasto::fps\s+fps\s+(?P<fps>\d+)/(?P<hz>\d+)\s+"
    r"frame\s+(?P<frame>[\d.]+/[\d.]+/[\d.]+)\s+"
    r"gap\s+(?P<gap>[\d.]+/[\d.]+/[\d.]+)\s+"
    r"over\s+(?P<over>\d+)%"
)


def check_macos_display() -> None:
    if sys.platform != "darwin":
        return
    try:
        cg = ctypes.CDLL("/System/Library/Frameworks/CoreGraphics.framework/CoreGraphics")
        cg.CGMainDisplayID.restype = ctypes.c_uint32
        cg.CGDisplayIsAsleep.argtypes = [ctypes.c_uint32]
        cg.CGDisplayIsAsleep.restype = ctypes.c_uint32
        cg.CGDisplayIsActive.argtypes = [ctypes.c_uint32]
        cg.CGDisplayIsActive.restype = ctypes.c_uint32
        display_id = cg.CGMainDisplayID()
        asleep = cg.CGDisplayIsAsleep(display_id)
        active = cg.CGDisplayIsActive(display_id)
        if asleep != 0 or active == 0:
            raise SystemExit(
                f"macOS display is not awake/active (display={display_id}, asleep={asleep}, active={active}); "
                "CADisplayLink cannot tick while the display is asleep or locked."
            )
    except OSError as exc:
        print(f"warning: failed to inspect CoreGraphics display state: {exc}", file=sys.stderr)


def resolve_binary(explicit: str | None, name: str) -> Path:
    if explicit:
        path = Path(explicit)
        if not path.is_file():
            raise SystemExit(f"binary not found: {path}")
        return path
    for profile in ("release", "debug"):
        candidate = REPO / "target" / profile / name
        if candidate.is_file():
            return candidate
    raise SystemExit(f"could not find target/release/{name} or target/debug/{name}")


def stat3(text: str) -> list[float]:
    return [float(part) for part in text.split("/")]


def percentile(values: list[float], p: float) -> float:
    if not values:
        return 0.0
    ordered = sorted(values)
    last = len(ordered) - 1
    idx = min(last, max(0, round(p * last)))
    return ordered[idx]


def terminate_process(proc: subprocess.Popen[str]) -> None:
    if proc.poll() is not None:
        return
    try:
        proc.send_signal(signal.SIGTERM)
        proc.wait(timeout=3.0)
    except subprocess.TimeoutExpired:
        proc.kill()
        proc.wait(timeout=3.0)


def pack_bundle(impasto_bin: Path, bundle_path: Path, stall_ms: int, verbose: bool) -> None:
    cmd = [
        str(impasto_bin), "pack", str(JANK_ENTRY), str(bundle_path),
        "--define", f"__IMPASTO_JANK_STALL_MS__={stall_ms}",
    ]
    if verbose:
        print("$", " ".join(cmd), file=sys.stderr)
    subprocess.run(cmd, cwd=REPO, check=True)


def run_once(host_bin: Path, bundle_path: Path, verbose: bool, series_path: Path) -> dict:
    cmd = [
        str(host_bin),
        "--title",
        "Impasto Jank Bench",
        "--width",
        "800",
        "--height",
        "600",
        "--js",
        str(bundle_path),
        str(DEFAULT_ASSETS),
    ]
    if verbose:
        print(
            f"$ IMPASTO_FPS=1 IMPASTO_FPS_OUT={series_path} IMPASTO_DEVTOOLS=0",
            " ".join(cmd),
            file=sys.stderr,
        )
    env = {
        **os.environ,
        "IMPASTO_FPS": "1",
        "IMPASTO_FPS_OUT": str(series_path),
        "IMPASTO_DEVTOOLS": "0",
    }
    proc = subprocess.Popen(
        cmd,
        cwd=REPO,
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
        bufsize=1,
    )
    assert proc.stdout is not None

    log: list[str] = []
    result: dict = {"seconds": {}, "frames": {}}
    scenario: str | None = None
    windows: list[tuple[str, float, float]] = []
    window_start_ms: float | None = None
    skip = 0
    done_at: float | None = None

    def stop_later() -> None:
        time.sleep(1.2)
        terminate_process(proc)

    watchdog = threading.Timer(30.0, terminate_process, args=(proc,))
    watchdog.daemon = True
    watchdog.start()

    try:
        for raw in proc.stdout:
            log.append(raw)
            if verbose:
                sys.stderr.write(raw)
            if m := STARTUP_RE.search(raw):
                result.setdefault("startup", int(m["ms"]))
                continue
            if m := MARK_RE.search(raw):
                now_ms = time.time() * 1000.0
                if scenario is not None and window_start_ms is not None:
                    windows.append((scenario, window_start_ms, now_ms))
                name = m["name"]
                if name == "done":
                    scenario = None
                    window_start_ms = None
                    if done_at is None:
                        done_at = time.monotonic()
                        t = threading.Thread(target=stop_later, daemon=True)
                        t.start()
                else:
                    scenario = name
                    window_start_ms = now_ms
                    skip = 1
                continue
            if scenario and (m := FPS_RE.search(raw)):
                if skip > 0:
                    skip -= 1
                    continue
                if int(m["fps"]) == 0:
                    continue
                result["seconds"].setdefault(scenario, []).append(
                    {
                        "fps": int(m["fps"]),
                        "hz": int(m["hz"]),
                        "frame": stat3(m["frame"]),
                        "gap": stat3(m["gap"]),
                        "over": int(m["over"]),
                    }
                )
    finally:
        watchdog.cancel()
        terminate_process(proc)

    if series_path.is_file():
        warmup_ms = 1000.0
        for line in series_path.read_text(encoding="utf-8").splitlines():
            line = line.strip()
            if not line:
                continue
            try:
                row = json.loads(line)
            except json.JSONDecodeError:
                continue
            wall_ms = row.get("wall_ms")
            if not isinstance(wall_ms, (int, float)):
                continue
            for name, start_ms, end_ms in windows:
                if start_ms + warmup_ms <= wall_ms <= end_ms:
                    result["frames"].setdefault(name, []).append(row)
                    break

    if "startup" not in result:
        sys.stderr.write("".join(log[-50:]))
        raise SystemExit("jank run failed to emit impasto::startup first_frame")
    return result


def summarize(runs: list[dict], budget_ms: float) -> dict:
    out: dict = {
        "startup_ms": statistics.median(r["startup"] for r in runs),
        "startup_runs": [r["startup"] for r in runs],
        "budget_ms": budget_ms,
    }
    for name in ("animation", "scroll"):
        seconds = [s for r in runs for s in r["seconds"].get(name, [])]
        frames = [f for r in runs for f in r.get("frames", {}).get(name, [])]
        if not seconds and not frames:
            continue
        if seconds:
            hz = statistics.median(s["hz"] for s in seconds)
            fps_p50 = round(statistics.median(s["fps"] for s in seconds), 1)
        else:
            intervals = [f["interval_ms"] for f in frames if f.get("interval_ms", 0) > 0]
            hz = round(1000.0 / statistics.median(intervals)) if intervals else 60.0
            gaps_only = [f["gap_ms"] for f in frames if isinstance(f.get("gap_ms"), (int, float)) and f["gap_ms"] > 0]
            fps_p50 = round(1000.0 / statistics.median(gaps_only), 1) if gaps_only else 0.0
        if hz <= 0:
            continue
        if frames:
            work_vals = [float(f["work_ms"]) for f in frames]
            gap_vals = [float(f["gap_ms"]) for f in frames if isinstance(f.get("gap_ms"), (int, float))]
            encode_vals = [float(f["encode_ms"]) for f in frames if isinstance(f.get("encode_ms"), (int, float))]
            over_frames = sum(1 for f in frames if f.get("over"))
            out[name] = {
                "hz": hz,
                "refresh_ms": round(1000.0 / hz, 2),
                "fps_p50": fps_p50,
                "frame_p50_ms": round(percentile(work_vals, 0.50), 2),
                "frame_p95_ms": round(percentile(work_vals, 0.95), 2),
                "frame_p99_ms": round(percentile(work_vals, 0.99), 2),
                "frame_max_ms": round(max(work_vals), 2),
                "gap_p50_ms": round(percentile(gap_vals, 0.50), 2) if gap_vals else 0.0,
                "gap_p95_ms": round(percentile(gap_vals, 0.95), 2) if gap_vals else 0.0,
                "gap_p99_ms": round(percentile(gap_vals, 0.99), 2) if gap_vals else 0.0,
                "gap_max_ms": round(max(gap_vals), 2) if gap_vals else 0.0,
                "encode_p50_ms": round(percentile(encode_vals, 0.50), 2) if encode_vals else 0.0,
                "encode_p95_ms": round(percentile(encode_vals, 0.95), 2) if encode_vals else 0.0,
                "over_pct": round((over_frames * 100.0) / len(frames), 1),
                "frames": len(frames),
                "seconds": len(seconds),
            }
        else:
            out[name] = {
                "hz": hz,
                "refresh_ms": round(1000.0 / hz, 2),
                "fps_p50": fps_p50,
                "frame_p50_ms": round(statistics.median(s["frame"][0] for s in seconds), 2),
                "frame_p95_ms": round(max(s["frame"][1] for s in seconds), 2),
                "frame_max_ms": round(max(s["frame"][2] for s in seconds), 2),
                "gap_p50_ms": round(statistics.median(s["gap"][0] for s in seconds), 2),
                "gap_p95_ms": round(max(s["gap"][1] for s in seconds), 2),
                "gap_max_ms": round(max(s["gap"][2] for s in seconds), 2),
                "over_pct": max(s["over"] for s in seconds),
                "seconds": len(seconds),
            }
    return out


def check(now: dict, base: dict | None, args: argparse.Namespace) -> list[str]:
    failures: list[str] = []
    if base and now["startup_ms"] > base["startup_ms"] + args.startup_slack:
        failures.append(
            f"startup {now['startup_ms']:.0f} ms > baseline {base['startup_ms']:.0f} ms + {args.startup_slack} ms"
        )
    for name in ("animation", "scroll"):
        s = now.get(name)
        if not s:
            failures.append(f"{name}: no frames drawn")
            continue
        if s["frame_p95_ms"] > args.budget_ms:
            failures.append(f"{name}: p95 frame {s['frame_p95_ms']} ms > {args.budget_ms} ms")
        if s["gap_p50_ms"] > s["refresh_ms"] + 1.0:
            failures.append(f"{name}: p50 gap {s['gap_p50_ms']} ms > refresh {s['refresh_ms']} ms + 1.0 ms")
        if s["gap_max_ms"] > args.long_frame:
            failures.append(f"{name}: max gap {s['gap_max_ms']} ms > {args.long_frame} ms")
    return failures


def print_summary(now: dict) -> None:
    print(f"startup: {now['startup_ms']:.0f} ms (runs={now['startup_runs']})", file=sys.stderr)
    for name in ("animation", "scroll"):
        s = now.get(name)
        if not s:
            print(f"{name}: no samples", file=sys.stderr)
            continue
        p99 = f"/{s['frame_p99_ms']}" if "frame_p99_ms" in s else ""
        gap_p99 = f"/{s['gap_p99_ms']}" if "gap_p99_ms" in s else ""
        count_tag = f"{s['frames']}f/{s['seconds']}s" if "frames" in s else f"{s['seconds']}s"
        print(
            f"{name}: fps={s['fps_p50']}@{s['hz']:.0f}Hz "
            f"frame p50/p95{'/p99' if p99 else ''}/max={s['frame_p50_ms']}/{s['frame_p95_ms']}{p99}/{s['frame_max_ms']} ms "
            f"gap p50/p95{'/p99' if gap_p99 else ''}/max={s['gap_p50_ms']}/{s['gap_p95_ms']}{gap_p99}/{s['gap_max_ms']} ms "
            f"over={s['over_pct']}% ({count_tag})",
            file=sys.stderr,
        )


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--runs", type=int, default=3)
    parser.add_argument("--write", action="store_true")
    parser.add_argument("--stall", type=int, default=0)
    parser.add_argument("--host", help="embedder host binary (default target/release/macos or target/debug/macos)")
    parser.add_argument("--impasto", help="impasto CLI binary (default target/release/impasto or target/debug/impasto)")
    parser.add_argument("--startup-slack", type=int, default=100)
    parser.add_argument("--long-frame", type=float, default=50.0)
    parser.add_argument("--budget-ms", type=float, default=8.33)
    parser.add_argument("--json", help="write summary JSON to path")
    parser.add_argument("-v", "--verbose", action="store_true")
    args = parser.parse_args()

    check_macos_display()
    host_bin = resolve_binary(args.host, "macos")
    impasto_bin = resolve_binary(args.impasto, "impasto")

    with tempfile.TemporaryDirectory(prefix="impasto-jank-") as tmpdir:
        bundle = Path(tmpdir) / "jank.js"
        pack_bundle(impasto_bin, bundle, args.stall, args.verbose)
        runs = [
            run_once(host_bin, bundle, args.verbose, Path(tmpdir) / f"frames-{idx}.jsonl")
            for idx in range(args.runs)
        ]

    now = summarize(runs, args.budget_ms)
    print(json.dumps(now, indent=2))
    print_summary(now)
    if args.json:
        Path(args.json).write_text(json.dumps(now, indent=2) + "\n", encoding="utf-8")

    baselines = json.loads(BASELINE.read_text(encoding="utf-8")) if BASELINE.exists() else {}
    target = "macos" if sys.platform == "darwin" else sys.platform
    if args.write:
        baselines[target] = now
        BASELINE.parent.mkdir(parents=True, exist_ok=True)
        BASELINE.write_text(json.dumps(baselines, indent=2) + "\n", encoding="utf-8")
        print(f"wrote {target} baseline to {BASELINE.relative_to(REPO)}", file=sys.stderr)
        return 0

    base = baselines.get(target)
    if not base:
        print(f"no {target} baseline in {BASELINE.relative_to(REPO)}; startup slack not checked", file=sys.stderr)
    failures = check(now, base, args)
    for failure in failures:
        print(f"FAIL {failure}", file=sys.stderr)
    if not failures:
        print("OK: within budget", file=sys.stderr)
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
