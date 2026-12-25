#!/usr/bin/env python3
"""Interleaved release A/B benchmark runner and regression threshold checker."""

from __future__ import annotations

import argparse
from dataclasses import asdict, dataclass
import json
from pathlib import Path
import statistics
import subprocess
import sys


@dataclass(frozen=True)
class BenchCaseMetrics:
    name: str
    p50_us: float
    p95_us: float
    p99_us: float
    alloc_count: int | None
    dup_value_count: int | None
    free_value_count: int | None


def parse_bench_json_lines(stdout: str) -> dict[str, BenchCaseMetrics]:
    """Extracts `IMPASTO_BENCH_JSON {...}` records into `BenchCaseMetrics`."""
    results: dict[str, BenchCaseMetrics] = {}
    for line in stdout.splitlines():
        prefix = "IMPASTO_BENCH_JSON "
        idx = line.find(prefix)
        if idx < 0:
            continue
        payload = json.loads(line[idx + len(prefix) :])
        name = payload.get("case") or payload.get("scene")
        if not isinstance(name, str):
            continue
        if "p50_us" in payload:
            p50_us = float(payload["p50_us"])
            p95_us = float(payload.get("p95_us", p50_us))
            p99_us = float(payload.get("p99_us", p95_us))
        elif "total_p50_ns" in payload:
            p50_us = float(payload["total_p50_ns"]) / 1_000.0
            p95_us = float(payload.get("total_p95_ns", payload["total_p50_ns"])) / 1_000.0
            p99_us = float(payload.get("total_p99_ns", payload.get("total_p95_ns", payload["total_p50_ns"]))) / 1_000.0
        elif "median_ns" in payload:
            p50_us = float(payload["median_ns"]) / 1_000.0
            p95_us = float(payload.get("max_ns", payload["median_ns"])) / 1_000.0
            p99_us = p95_us
        else:
            continue
        results[name] = BenchCaseMetrics(
            name=name,
            p50_us=p50_us,
            p95_us=p95_us,
            p99_us=p99_us,
            alloc_count=payload.get("alloc_count"),
            dup_value_count=payload.get("dup_value_count"),
            free_value_count=payload.get("free_value_count"),
        )
    return results


def parse_alloc_baseline_lines(stdout: str) -> dict[str, dict[str, int]]:
    """Extracts `ALLOC_BASELINE name=... allocs=... bytes=...` lines."""
    results: dict[str, dict[str, int]] = {}
    for line in stdout.splitlines():
        prefix = "ALLOC_BASELINE "
        idx = line.find(prefix)
        if idx < 0:
            continue
        fields: dict[str, str] = {}
        for token in line[idx + len(prefix) :].split():
            if "=" in token:
                k, v = token.split("=", 1)
                fields[k] = v
        name = fields.pop("name", None)
        if not name:
            continue
        parsed: dict[str, int] = {}
        for k, v in fields.items():
            try:
                parsed[k] = int(v)
            except ValueError:
                continue
        results[name] = parsed
    return results


def _run_bench_binary(binary: Path, filter_args: list[str] | None = None) -> dict[str, BenchCaseMetrics]:
    cmd = [str(binary), "--ignored", "--nocapture", "--test-threads=1"]
    if filter_args:
        cmd.extend(filter_args)
    proc = subprocess.run(cmd, capture_output=True, text=True, check=True)
    return parse_bench_json_lines(proc.stdout)


def _aggregate_rounds(name: str, samples: list[BenchCaseMetrics]) -> BenchCaseMetrics:
    p50_us = statistics.median(s.p50_us for s in samples)
    p95_us = statistics.median(s.p95_us for s in samples)
    p99_us = statistics.median(s.p99_us for s in samples)
    allocs = [s.alloc_count for s in samples if s.alloc_count is not None]
    dups = [s.dup_value_count for s in samples if s.dup_value_count is not None]
    frees = [s.free_value_count for s in samples if s.free_value_count is not None]
    return BenchCaseMetrics(
        name=name,
        p50_us=p50_us,
        p95_us=p95_us,
        p99_us=p99_us,
        alloc_count=int(statistics.median(allocs)) if allocs else None,
        dup_value_count=int(statistics.median(dups)) if dups else None,
        free_value_count=int(statistics.median(frees)) if frees else None,
    )


def run_interleaved_ab(
    baseline_bin: Path,
    candidate_bin: Path,
    rounds: int = 7,
) -> dict[str, tuple[BenchCaseMetrics, BenchCaseMetrics]]:
    """Runs `baseline_bin` and `candidate_bin` interleaved (`A, B, B, A, ...`) for `rounds`."""
    if rounds < 1:
        raise ValueError("rounds must be >= 1")
    baseline_runs: dict[str, list[BenchCaseMetrics]] = {}
    candidate_runs: dict[str, list[BenchCaseMetrics]] = {}

    for round_idx in range(rounds):
        order = (
            (("baseline", baseline_bin), ("candidate", candidate_bin))
            if round_idx % 2 == 0
            else (("candidate", candidate_bin), ("baseline", baseline_bin))
        )
        for label, binary in order:
            parsed = _run_bench_binary(binary)
            bucket = baseline_runs if label == "baseline" else candidate_runs
            for name, metrics in parsed.items():
                bucket.setdefault(name, []).append(metrics)

    common = sorted(set(baseline_runs) & set(candidate_runs))
    return {
        name: (
            _aggregate_rounds(name, baseline_runs[name]),
            _aggregate_rounds(name, candidate_runs[name]),
        )
        for name in common
    }


def verify_regression_thresholds(
    ab_results: dict[str, tuple[BenchCaseMetrics, BenchCaseMetrics]],
    max_p50_regression_pct: float = 3.0,
    max_p99_regression_pct: float = 5.0,
) -> list[str]:
    """Returns human-readable regression failure strings; empty list means pass."""
    failures: list[str] = []
    for name in sorted(ab_results):
        base, cand = ab_results[name]
        if base.p50_us > 0.0:
            p50_delta_pct = ((cand.p50_us - base.p50_us) / base.p50_us) * 100.0
            if p50_delta_pct > max_p50_regression_pct:
                failures.append(
                    f"{name}: p50 regressed by +{p50_delta_pct:.2f}% "
                    f"({base.p50_us:.2f}us -> {cand.p50_us:.2f}us, limit +{max_p50_regression_pct:.2f}%)"
                )
        if base.p99_us > 0.0:
            p99_delta_pct = ((cand.p99_us - base.p99_us) / base.p99_us) * 100.0
            if p99_delta_pct > max_p99_regression_pct:
                failures.append(
                    f"{name}: p99 regressed by +{p99_delta_pct:.2f}% "
                    f"({base.p99_us:.2f}us -> {cand.p99_us:.2f}us, limit +{max_p99_regression_pct:.2f}%)"
                )
        if (
            base.alloc_count is not None
            and cand.alloc_count is not None
            and cand.alloc_count > base.alloc_count
        ):
            failures.append(
                f"{name}: alloc_count regressed ({base.alloc_count} -> {cand.alloc_count})"
            )
    return failures


def _self_test() -> int:
    sample = (
        'IMPASTO_BENCH_JSON {"suite":"engine","case":"c1","p50_us":100.0,"p95_us":110.0,"p99_us":120.0}\n'
        "ALLOC_BASELINE name=a1 rounds=30 allocs=12 bytes=480 dup_value=4 free_value=4\n"
    )
    benches = parse_bench_json_lines(sample)
    allocs = parse_alloc_baseline_lines(sample)
    assert "c1" in benches and benches["c1"].p50_us == 100.0
    assert allocs["a1"]["allocs"] == 12 and allocs["a1"]["dup_value"] == 4
    base = benches["c1"]
    ok_cand = BenchCaseMetrics("c1", 102.0, 112.0, 125.0, None, None, None)
    bad_cand = BenchCaseMetrics("c1", 105.0, 115.0, 130.0, None, None, None)
    assert verify_regression_thresholds({"c1": (base, ok_cand)}) == []
    errs = verify_regression_thresholds({"c1": (base, bad_cand)})
    assert len(errs) == 2, f"expected 2 errors, got {errs}"
    print("bench-regression self-test ok")
    return 0


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(description="Impasto interleaved A/B benchmark regression tool")
    sub = parser.add_subparsers(dest="command", required=True)

    ab = sub.add_parser("ab", help="Run interleaved A/B comparison between two test binaries")
    ab.add_argument("baseline_bin", type=Path)
    ab.add_argument("candidate_bin", type=Path)
    ab.add_argument("--rounds", type=int, default=7)
    ab.add_argument("--max-p50-pct", type=float, default=3.0)
    ab.add_argument("--max-p99-pct", type=float, default=5.0)
    ab.add_argument("--out", type=Path, default=None)

    sub.add_parser("self-test", help="Run built-in unit self-test")

    args = parser.parse_args(argv)
    if args.command == "self-test":
        return _self_test()

    results = run_interleaved_ab(args.baseline_bin, args.candidate_bin, rounds=args.rounds)
    failures = verify_regression_thresholds(
        results,
        max_p50_regression_pct=args.max_p50_pct,
        max_p99_regression_pct=args.max_p99_pct,
    )
    if args.out is not None:
        args.out.parent.mkdir(parents=True, exist_ok=True)
        payload = {
            name: {"baseline": asdict(base), "candidate": asdict(cand)}
            for name, (base, cand) in results.items()
        }
        args.out.write_text(json.dumps(payload, indent=2) + "\n", encoding="utf-8")
    if failures:
        for line in failures:
            print(f"REGRESSION: {line}", file=sys.stderr)
        return 1
    print(f"ok: {len(results)} benchmark case(s) within regression thresholds")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
