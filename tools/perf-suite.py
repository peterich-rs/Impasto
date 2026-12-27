#!/usr/bin/env python3
"""Unified 4-pillar release benchmark runner and alternating A/B comparator."""

from __future__ import annotations

import argparse
import json
import os
import re
import statistics
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]

TEST_PREFIX_RE = re.compile(r"^test\s+\S+\s+\.\.\.\s+")
BENCH_JSON_RE = re.compile(r"^IMPASTO_BENCH_JSON\s+(\{.*\})\s*$")


def run_cmd(cmd: list[str], cwd: Path, extra_env: dict[str, str] | None = None) -> str:
    env = os.environ.copy()
    env.setdefault("IMPASTO_TEST_GPU", "1")
    if extra_env:
        env.update(extra_env)
    proc = subprocess.run(
        cmd,
        cwd=cwd,
        env=env,
        text=True,
        capture_output=True,
        check=False,
    )
    if proc.returncode != 0:
        raise RuntimeError(
            f"command failed ({proc.returncode}) in {cwd}: {' '.join(cmd)}\n"
            f"STDOUT:\n{proc.stdout}\nSTDERR:\n{proc.stderr}"
        )
    return proc.stdout + "\n" + proc.stderr


def build_test_binaries(repo: Path, include_raster: bool = True) -> dict[str, Path]:
    specs: list[tuple[str, list[str]]] = [
        ("javascript_bench", ["cargo", "test", "--release", "-p", "impasto-javascript", "--test", "bench", "--no-run", "--message-format=json"]),
        ("engine_bench", ["cargo", "test", "--release", "-p", "impasto-javascript", "--test", "session_bench", "--no-run", "--message-format=json"]),
        ("engine_lib", ["cargo", "test", "--release", "-p", "impasto-engine", "--lib", "--no-run", "--message-format=json"]),
        ("style_bench", ["cargo", "test", "--release", "-p", "impasto-engine", "--test", "style_bench", "--no-run", "--message-format=json"]),
        ("reactive_lib", ["cargo", "test", "--release", "-p", "impasto-javascript", "--lib", "--no-run", "--message-format=json"]),
    ]
    if include_raster:
        specs.append(
            ("raster_bench", ["cargo", "test", "--release", "-p", "impasto-engine", "--features", "raster", "--test", "raster_bench", "--no-run", "--message-format=json"]),
        )

    binaries: dict[str, Path] = {}
    for key, cmd in specs:
        out = run_cmd(cmd, repo)
        exe: Path | None = None
        for line in out.splitlines():
            if not line.startswith("{"):
                continue
            try:
                msg = json.loads(line)
            except json.JSONDecodeError:
                continue
            if msg.get("reason") == "compiler-artifact" and msg.get("executable"):
                profile = msg.get("profile", {})
                if profile.get("test"):
                    exe = Path(msg["executable"])
        if exe is None or not exe.exists():
            raise RuntimeError(f"failed to locate test binary for {key} in {repo}")
        binaries[key] = exe
    return binaries


def parse_dur_token(token: str) -> float | None:
    token = token.strip().rstrip(",)")
    if token.endswith("ms"):
        return float(token[:-2]) * 1_000_000.0
    if token.endswith("µs") or token.endswith("us"):
        return float(token[:-2]) * 1_000.0
    if token.endswith("ns"):
        return float(token[:-2])
    if token.endswith("s"):
        return float(token[:-1]) * 1_000_000_000.0
    return None


def parse_metrics(output: str) -> dict[str, float]:
    metrics: dict[str, float] = {}
    current_section: str | None = None
    for raw in output.splitlines():
        line = TEST_PREFIX_RE.sub("", raw.strip())
        if m := BENCH_JSON_RE.match(line):
            payload = json.loads(m.group(1))
            if "suite" in payload and "case" in payload and "median_ns" in payload:
                metrics[f"{payload['suite']}.{payload['case']}"] = float(payload["median_ns"])
            elif "scene" in payload and "mode" in payload and "encode_p50_ns" in payload:
                prefix = f"raster_partial.{payload['scene']}_{payload['mode']}"
                metrics[f"{prefix}_p50"] = float(payload["encode_p50_ns"])
                if "encode_p95_ns" in payload:
                    metrics[f"{prefix}_p95"] = float(payload["encode_p95_ns"])
                if payload.get("gpu_p50_us") is not None:
                    metrics[f"{prefix}_gpu_p50"] = float(payload["gpu_p50_us"]) * 1_000.0
                if payload.get("gpu_p95_us") is not None:
                    metrics[f"{prefix}_gpu_p95"] = float(payload["gpu_p95_us"]) * 1_000.0
            continue

        if line in ("GridTs.tsx", "RowsTs.tsx", "GridTs.tsx (bytecode):", "RowsTs.tsx (bytecode):", "PositionalClasses.tsx"):
            current_section = line.rstrip(":").replace(".tsx", "").replace(" (bytecode)", "_bc")
            continue

        if m := re.match(r"^(list_rebuild_10k|js_function|rust_sync_method|rust_promise_roundtrip|signal_set|click_frame_floor|empty_vm_boot|tailwind_parse|resolve_cold|resolve_warm|gradient_parse):\s+min\s+\S+,\s+median\s+(\S+)", line):
            if (ns := parse_dur_token(m.group(2))) is not None:
                prefix = "style." if m.group(1) in ("tailwind_parse", "resolve_cold", "resolve_warm", "gradient_parse") else "engine."
                metrics[f"{prefix}{m.group(1)}"] = ns
            continue

        if current_section and (m := re.match(r"^(mount|update_200|scroll_rebind|list_driver_phase|bytecode_open|bytecode_first_frame|bytecode_total|mount_map|mount_each):\s+min\s+\S+,\s+median\s+(\S+)", line)):
            if (ns := parse_dur_token(m.group(2))) is not None:
                metrics[f"engine.{current_section}.{m.group(1)}"] = ns
            continue

        if m := re.match(r"^reactive\s+(\d+)\s+observers:\s+min\s*/\s*median\s+\d+\s*/\s*(\d+)\s+ns", line):
            metrics[f"reactive.{m.group(1)}_obs"] = float(m.group(2))
            continue

        if m := re.match(r"^list_scroll:\s+hot\s+median\s+(\S+),\s+evict_32m\s+median\s+(\S+)", line):
            if (hot := parse_dur_token(m.group(1))) is not None:
                metrics["engine.list_scroll_hot"] = hot
            if (evict := parse_dur_token(m.group(2))) is not None:
                metrics["engine.list_scroll_evict32m"] = evict
            continue

        if m := re.match(r"^step_8px\s+\(\d+\s+frames\):\s+min\s+\S+,\s+p50\s+(\S+),", line):
            if (ns := parse_dur_token(m.group(1))) is not None:
                metrics["engine.step_8px_p50"] = ns
            continue

    return metrics


def run_once(binaries: dict[str, Path], repo: Path) -> dict[str, float]:
    invocations: list[tuple[str, list[str]]] = [
        ("javascript_bench", ["bench_js_compute", "--exact", "--ignored", "--nocapture", "--test-threads=1"]),
        ("engine_bench", ["bench_layout_core", "--exact", "--ignored", "--nocapture", "--test-threads=1"]),
        ("engine_bench", ["bench_calls", "--exact", "--ignored", "--nocapture", "--test-threads=1"]),
        ("engine_bench", ["bench_components", "--exact", "--ignored", "--nocapture", "--test-threads=1"]),
        ("engine_bench", ["bench_cold_start_bytecode", "--exact", "--ignored", "--nocapture", "--test-threads=1"]),
        ("engine_bench", ["bench_positional_mount", "--exact", "--ignored", "--nocapture", "--test-threads=1"]),
        ("engine_bench", ["bench_list_scroll", "--exact", "--ignored", "--nocapture", "--test-threads=1"]),
        ("engine_bench", ["bench_list_scroll_8px", "--exact", "--ignored", "--nocapture", "--test-threads=1"]),
        ("engine_lib", ["bench_list_rebuild_offsets", "--ignored", "--nocapture"]),
        ("reactive_lib", ["bench_reactive_updates", "--ignored", "--nocapture"]),
        ("style_bench", ["--ignored", "--nocapture"]),
    ]
    if "raster_bench" in binaries:
        invocations.extend(
            [
                ("raster_bench", ["bench_partial_redraw", "--exact", "--ignored", "--nocapture", "--test-threads=1"]),
                ("raster_bench", ["bench_text_playback", "--exact", "--ignored", "--nocapture", "--test-threads=1"]),
            ]
        )

    combined: dict[str, float] = {}
    for bin_key, args in invocations:
        out = run_cmd([str(binaries[bin_key]), *args], repo)
        combined.update(parse_metrics(out))
    return combined


def aggregate(runs: list[dict[str, float]]) -> dict[str, dict[str, float]]:
    keys = sorted({k for r in runs for k in r})
    summary: dict[str, dict[str, float]] = {}
    for k in keys:
        vals = sorted(r[k] for r in runs if k in r)
        summary[k] = {
            "median_ns": statistics.median(vals),
            "min_ns": vals[0],
            "max_ns": vals[-1],
            "rounds": len(vals),
        }
    return summary


def fmt_ns(ns: float) -> str:
    if ns >= 1_000_000.0:
        return f"{ns / 1_000_000.0:.3f}ms"
    if ns >= 1_000.0:
        return f"{ns / 1_000.0:.2f}µs"
    return f"{ns:.1f}ns"


def system_info() -> dict[str, str]:
    info: dict[str, str] = {}
    for key, cmd in [
        ("uptime", ["uptime"]),
        ("ncpu", ["sysctl", "-n", "hw.ncpu"]),
        ("memsize", ["sysctl", "-n", "hw.memsize"]),
        ("ulimit_n", ["bash", "-c", "ulimit -n"]),
    ]:
        try:
            info[key] = subprocess.check_output(cmd, text=True).strip()
        except Exception:
            info[key] = "unknown"
    return info


def print_summary(title: str, summary: dict[str, dict[str, float]]) -> None:
    print(f"\n=== {title} ===")
    for k, stats in summary.items():
        print(
            f"  {k:<45} median={fmt_ns(stats['median_ns']):>10}  "
            f"[{fmt_ns(stats['min_ns'])}..{fmt_ns(stats['max_ns'])}] (n={int(stats['rounds'])})"
        )


def print_comparison(base: dict[str, dict[str, float]], head: dict[str, dict[str, float]]) -> None:
    print("\n=== Paired A/B Comparison (base vs head) ===")
    print(f"  {'Metric':<45} {'Base':>12} {'Head':>12} {'Speedup':>10}")
    print("  " + "-" * 83)
    for k in sorted(set(base) | set(head)):
        b = base.get(k)
        h = head.get(k)
        if not b or not h:
            continue
        ratio = b["median_ns"] / max(h["median_ns"], 0.1)
        print(
            f"  {k:<45} {fmt_ns(b['median_ns']):>12} {fmt_ns(h['median_ns']):>12} {ratio:>9.2f}x"
        )


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--rounds", type=int, default=5)
    parser.add_argument("--save", type=Path)
    parser.add_argument("--compare", nargs=2, type=Path, metavar=("BASE", "HEAD"))
    parser.add_argument("--alternating", action="store_true")
    parser.add_argument("--base", type=Path)
    parser.add_argument("--head", type=Path, default=ROOT)
    parser.add_argument("--no-raster", action="store_true")
    args = parser.parse_args()

    if args.compare:
        b = json.loads(args.compare[0].read_text())["summary"]
        h = json.loads(args.compare[1].read_text())["summary"]
        print_comparison(b, h)
        return 0

    meta = system_info()
    print(f"System: ncpu={meta['ncpu']} mem={meta['memsize']} ulimit={meta['ulimit_n']} load={meta['uptime']}")
    include_raster = not args.no_raster

    if args.alternating:
        if not args.base:
            raise SystemExit("--alternating requires --base <path>")
        base_bins = build_test_binaries(args.base, include_raster=include_raster)
        head_bins = build_test_binaries(args.head, include_raster=include_raster)
        base_runs: list[dict[str, float]] = []
        head_runs: list[dict[str, float]] = []
        for idx in range(args.rounds):
            print(f"Alternating round {idx + 1}/{args.rounds}...", flush=True)
            if idx % 2 == 0:
                base_runs.append(run_once(base_bins, args.base))
                head_runs.append(run_once(head_bins, args.head))
            else:
                head_runs.append(run_once(head_bins, args.head))
                base_runs.append(run_once(base_bins, args.base))
        base_sum = aggregate(base_runs)
        head_sum = aggregate(head_runs)
        print_comparison(base_sum, head_sum)
        if args.save:
            args.save.parent.mkdir(parents=True, exist_ok=True)
            args.save.write_text(
                json.dumps({"system": meta, "base": base_sum, "head": head_sum}, indent=2) + "\n"
            )
        return 0

    bins = build_test_binaries(args.head, include_raster=include_raster)
    runs: list[dict[str, float]] = []
    for idx in range(args.rounds):
        print(f"Round {idx + 1}/{args.rounds}...", flush=True)
        runs.append(run_once(bins, args.head))
    summary = aggregate(runs)
    print_summary(f"Benchmarks ({args.head})", summary)
    if args.save:
        args.save.parent.mkdir(parents=True, exist_ok=True)
        args.save.write_text(
            json.dumps({"system": meta, "runs": runs, "summary": summary}, indent=2) + "\n"
        )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
