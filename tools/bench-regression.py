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
from typing import Any


@dataclass(frozen=True)
class BenchCaseMetrics:
    name: str
    p50_us: float
    p95_us: float | None
    p99_us: float | None
    alloc_count: int | None
    dup_value_count: int | None
    free_value_count: int | None


_TIMING_UNIT_SUFFIXES = ("_ns", "_us", "_ms")
_DIMENSION_KEYS = ("mode", "backend", "variant", "count")


def _has_timing_fields(payload: dict[str, Any]) -> bool:
    return any(
        isinstance(key, str) and key.endswith(_TIMING_UNIT_SUFFIXES)
        for key in payload
    )


def _case_identifier(payload: dict[str, Any]) -> str | None:
    raw_suite = payload.get("suite")
    suite = raw_suite if isinstance(raw_suite, str) and raw_suite else None
    raw_case = payload.get("case") or payload.get("scene")
    case = raw_case if isinstance(raw_case, str) and raw_case else None

    if suite is not None and case is not None:
        base = f"{suite}/{case}"
    elif case is not None:
        base = case
    elif suite is not None:
        base = suite
    else:
        return None

    dims: list[str] = []
    for key in _DIMENSION_KEYS:
        val = payload.get(key)
        if val is None or not isinstance(val, (str, int, bool)):
            continue
        if isinstance(val, str) and not val:
            continue
        if key == "count" and case is not None and case.endswith(f"/{val}"):
            continue
        dims.append(f"{key}={val}")

    if dims:
        return f"{base}[{','.join(dims)}]"
    return base


def _opt_float(payload: dict[str, Any], key: str, scale: float = 1.0) -> float | None:
    val = payload.get(key)
    if val is None:
        return None
    return float(val) * scale


def _extract_timing_us(
    case_id: str,
    payload: dict[str, Any],
) -> tuple[float, float | None, float | None]:
    """Extracts `(p50_us, p95_us, p99_us)` without substituting `p95`, `p50`, or `max` for `p99`."""
    if payload.get("p50_us") is not None:
        return (
            float(payload["p50_us"]),
            _opt_float(payload, "p95_us"),
            _opt_float(payload, "p99_us"),
        )
    if payload.get("total_p50_us") is not None:
        return (
            float(payload["total_p50_us"]),
            _opt_float(payload, "total_p95_us"),
            _opt_float(payload, "total_p99_us"),
        )
    if payload.get("encode_p50_us") is not None:
        return (
            float(payload["encode_p50_us"]),
            _opt_float(payload, "encode_p95_us"),
            _opt_float(payload, "encode_p99_us"),
        )
    if payload.get("total_p50_ns") is not None:
        return (
            float(payload["total_p50_ns"]) / 1_000.0,
            _opt_float(payload, "total_p95_ns", 1e-3),
            _opt_float(payload, "total_p99_ns", 1e-3),
        )
    if payload.get("encode_p50_ns") is not None:
        return (
            float(payload["encode_p50_ns"]) / 1_000.0,
            _opt_float(payload, "encode_p95_ns", 1e-3),
            _opt_float(payload, "encode_p99_ns", 1e-3),
        )
    p50_ns = payload.get("p50_ns")
    if p50_ns is None:
        p50_ns = payload.get("median_ns")
    if p50_ns is not None:
        return (
            float(p50_ns) / 1_000.0,
            _opt_float(payload, "p95_ns", 1e-3),
            _opt_float(payload, "p99_ns", 1e-3),
        )
    raise ValueError(f"unrecognized timing schema in benchmark record for {case_id!r}")


def parse_bench_json_lines(stdout: str) -> dict[str, BenchCaseMetrics]:
    """Extracts `IMPASTO_BENCH_JSON {...}` timing records into `BenchCaseMetrics`."""
    results: dict[str, BenchCaseMetrics] = {}
    prefix = "IMPASTO_BENCH_JSON "
    for line in stdout.splitlines():
        idx = line.find(prefix)
        if idx < 0:
            continue
        payload = json.loads(line[idx + len(prefix) :])
        if not isinstance(payload, dict):
            raise ValueError("IMPASTO_BENCH_JSON record must be a JSON object")
        if not _has_timing_fields(payload):
            continue
        case_id = _case_identifier(payload)
        if case_id is None:
            raise ValueError("benchmark timing record is missing case/scene/suite identifier")
        if case_id in results:
            raise ValueError(f"duplicate benchmark case identifier: {case_id!r}")
        p50_us, p95_us, p99_us = _extract_timing_us(case_id, payload)
        results[case_id] = BenchCaseMetrics(
            name=case_id,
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
    prefix = "ALLOC_BASELINE "
    for line in stdout.splitlines():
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
        if name in results:
            raise ValueError(f"duplicate ALLOC_BASELINE identifier: {name!r}")
        parsed: dict[str, int] = {}
        for k, v in fields.items():
            try:
                parsed[k] = int(v)
            except ValueError:
                continue
        results[name] = parsed
    return results


def _run_bench_binary(
    binary: Path,
    filter_args: list[str] | None = None,
) -> dict[str, BenchCaseMetrics]:
    cmd = [str(binary), "--ignored", "--nocapture", "--test-threads=1"]
    if filter_args:
        cmd.extend(filter_args)
    proc = subprocess.run(cmd, capture_output=True, text=True, check=True)
    parsed = parse_bench_json_lines(proc.stdout)
    if not parsed:
        raise ValueError(f"benchmark binary {binary} produced 0 timing records")
    return parsed


def _median_optional_float(
    case_id: str,
    metric_label: str,
    values: list[float | None],
) -> float | None:
    present = [v for v in values if v is not None]
    if not present:
        return None
    if len(present) != len(values):
        raise ValueError(
            f"inconsistent {metric_label} availability across rounds for {case_id!r} "
            f"({len(present)}/{len(values)} rounds reported {metric_label})"
        )
    return float(statistics.median(present))


def _aggregate_rounds(name: str, samples: list[BenchCaseMetrics]) -> BenchCaseMetrics:
    if not samples:
        raise ValueError(f"cannot aggregate empty sample list for {name!r}")
    p50_us = float(statistics.median(s.p50_us for s in samples))
    p95_us = _median_optional_float(name, "p95", [s.p95_us for s in samples])
    p99_us = _median_optional_float(name, "p99", [s.p99_us for s in samples])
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


def aggregate_interleaved_runs(
    baseline_runs: dict[str, list[BenchCaseMetrics]],
    candidate_runs: dict[str, list[BenchCaseMetrics]],
    rounds: int,
) -> dict[str, tuple[BenchCaseMetrics, BenchCaseMetrics]]:
    """Validates nonempty, matching case coverage and full round counts before aggregating."""
    if rounds < 1:
        raise ValueError("rounds must be >= 1")
    if not baseline_runs or not candidate_runs:
        raise ValueError(
            "benchmark comparison requires nonempty timing records from both baseline and candidate"
        )
    base_keys = set(baseline_runs)
    cand_keys = set(candidate_runs)
    if base_keys != cand_keys:
        only_base = sorted(base_keys - cand_keys)
        only_cand = sorted(cand_keys - base_keys)
        raise ValueError(
            "mismatched benchmark case coverage between baseline and candidate "
            f"(baseline_only={only_base}, candidate_only={only_cand})"
        )
    aggregated: dict[str, tuple[BenchCaseMetrics, BenchCaseMetrics]] = {}
    for name in sorted(base_keys):
        base_samples = baseline_runs[name]
        cand_samples = candidate_runs[name]
        if len(base_samples) != rounds:
            raise ValueError(
                f"incomplete baseline samples for {name!r}: got {len(base_samples)}, expected {rounds}"
            )
        if len(cand_samples) != rounds:
            raise ValueError(
                f"incomplete candidate samples for {name!r}: got {len(cand_samples)}, expected {rounds}"
            )
        aggregated[name] = (
            _aggregate_rounds(name, base_samples),
            _aggregate_rounds(name, cand_samples),
        )
    return aggregated


def run_interleaved_ab(
    baseline_bin: Path,
    candidate_bin: Path,
    rounds: int = 7,
    filter_args: list[str] | None = None,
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
            parsed = _run_bench_binary(binary, filter_args=filter_args)
            bucket = baseline_runs if label == "baseline" else candidate_runs
            for name, metrics in parsed.items():
                bucket.setdefault(name, []).append(metrics)

    return aggregate_interleaved_runs(baseline_runs, candidate_runs, rounds)


def verify_regression_thresholds(
    ab_results: dict[str, tuple[BenchCaseMetrics, BenchCaseMetrics]],
    max_p50_regression_pct: float = 3.0,
    max_p99_regression_pct: float | None = 5.0,
) -> list[str]:
    """Returns human-readable regression failure strings; empty list means pass."""
    if not ab_results:
        return ["no benchmark cases were measured"]

    failures: list[str] = []
    for name in sorted(ab_results):
        base, cand = ab_results[name]
        if base.p50_us <= 0.0 or cand.p50_us < 0.0:
            failures.append(
                f"{name}: invalid p50 measurement "
                f"(baseline={base.p50_us}us, candidate={cand.p50_us}us)"
            )
        else:
            p50_delta_pct = ((cand.p50_us - base.p50_us) / base.p50_us) * 100.0
            if p50_delta_pct > max_p50_regression_pct:
                failures.append(
                    f"{name}: p50 regressed by +{p50_delta_pct:.2f}% "
                    f"({base.p50_us:.2f}us -> {cand.p50_us:.2f}us, limit +{max_p50_regression_pct:.2f}%)"
                )

        if max_p99_regression_pct is not None:
            if base.p99_us is None or cand.p99_us is None:
                failures.append(
                    f"{name}: p99 percentile unavailable "
                    f"(baseline={base.p99_us}, candidate={cand.p99_us})"
                )
            elif base.p99_us <= 0.0 or cand.p99_us < 0.0:
                failures.append(
                    f"{name}: invalid p99 measurement "
                    f"(baseline={base.p99_us}us, candidate={cand.p99_us}us)"
                )
            else:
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


def _expect_value_error(fn: Any, substring: str) -> None:
    try:
        fn()
    except ValueError as exc:
        assert substring in str(exc), f"expected {substring!r} in {str(exc)!r}"
        return
    raise AssertionError(f"expected ValueError containing {substring!r}")


def _self_test() -> int:
    sample = (
        'IMPASTO_BENCH_JSON {"suite":"engine","case":"c1","p50_us":100.0,"p95_us":110.0,"p99_us":120.0}\n'
        'IMPASTO_BENCH_JSON {"scene":"watchlist","mode":"full","backend":"metal","total_p50_ns":800000.0,"total_p95_ns":900000.0,"total_p99_ns":950000.0}\n'
        'IMPASTO_BENCH_JSON {"scene":"watchlist","mode":"partial","backend":"metal","total_p50_ns":200000.0,"total_p95_ns":240000.0,"total_p99_ns":260000.0}\n'
        'IMPASTO_BENCH_JSON {"suite":"text_shaping_counters","case":"ticker_unique_stream/1","built":1}\n'
        "ALLOC_BASELINE name=a1 rounds=30 allocs=12 bytes=480 dup_value=4 free_value=4\n"
    )
    benches = parse_bench_json_lines(sample)
    allocs = parse_alloc_baseline_lines(sample)
    assert "engine/c1" in benches and benches["engine/c1"].p50_us == 100.0
    assert benches["watchlist[mode=full,backend=metal]"].p50_us == 800.0
    assert benches["watchlist[mode=partial,backend=metal]"].p50_us == 200.0
    assert len(benches) == 3, f"counter-only record must be ignored, got {benches}"
    assert allocs["a1"]["allocs"] == 12 and allocs["a1"]["dup_value"] == 4

    # Duplicate identifiers within one run must be rejected.
    dup_sample = (
        'IMPASTO_BENCH_JSON {"scene":"watchlist","mode":"full","backend":"cpu","total_p50_ns":1000.0}\n'
        'IMPASTO_BENCH_JSON {"scene":"watchlist","mode":"full","backend":"cpu","total_p50_ns":1200.0}\n'
    )
    _expect_value_error(lambda: parse_bench_json_lines(dup_sample), "duplicate benchmark case")

    # Missing p99 must NOT fall back to p95 or max_ns, and must fail p99 threshold checks explicitly.
    missing_p99 = parse_bench_json_lines(
        'IMPASTO_BENCH_JSON {"scene":"legacy_raster","mode":"full","total_p50_ns":100000.0,"total_p95_ns":140000.0}\n'
        'IMPASTO_BENCH_JSON {"suite":"javascript","case":"legacy_js","median_ns":50000,"max_ns":999000}\n'
    )
    r_legacy = missing_p99["legacy_raster[mode=full]"]
    j_legacy = missing_p99["javascript/legacy_js"]
    assert r_legacy.p95_us == 140.0 and r_legacy.p99_us is None
    assert j_legacy.p50_us == 50.0 and j_legacy.p95_us is None and j_legacy.p99_us is None
    p99_errs = verify_regression_thresholds(
        {"javascript/legacy_js": (j_legacy, j_legacy)},
    )
    assert len(p99_errs) == 1 and "p99 percentile unavailable" in p99_errs[0], p99_errs
    assert (
        verify_regression_thresholds(
            {"javascript/legacy_js": (j_legacy, j_legacy)},
            max_p99_regression_pct=None,
        )
        == []
    )

    # Empty result sets, mismatched case sets, and incomplete rounds must all fail.
    assert verify_regression_thresholds({}) == ["no benchmark cases were measured"]
    _expect_value_error(lambda: aggregate_interleaved_runs({}, {}, 1), "nonempty")
    base = benches["engine/c1"]
    _expect_value_error(
        lambda: aggregate_interleaved_runs({"engine/c1": [base]}, {"other": [base]}, 1),
        "mismatched benchmark case coverage",
    )
    _expect_value_error(
        lambda: aggregate_interleaved_runs({"engine/c1": [base]}, {"engine/c1": [base, base]}, 2),
        "incomplete baseline samples",
    )

    ok_cand = BenchCaseMetrics("engine/c1", 102.0, 112.0, 125.0, None, None, None)
    bad_cand = BenchCaseMetrics("engine/c1", 105.0, 115.0, 130.0, None, None, None)
    assert verify_regression_thresholds({"engine/c1": (base, ok_cand)}) == []
    errs = verify_regression_thresholds({"engine/c1": (base, bad_cand)})
    assert len(errs) == 2, f"expected 2 errors, got {errs}"
    print("bench-regression self-test ok")
    return 0


def main(argv: list[str]) -> int:
    parser = argparse.ArgumentParser(
        description="Impasto interleaved A/B benchmark regression tool"
    )
    sub = parser.add_subparsers(dest="command", required=True)

    ab = sub.add_parser("ab", help="Run interleaved A/B comparison between two test binaries")
    ab.add_argument("baseline_bin", type=Path)
    ab.add_argument("candidate_bin", type=Path)
    ab.add_argument("--rounds", type=int, default=7)
    ab.add_argument("--max-p50-pct", type=float, default=3.0)
    ab.add_argument("--max-p99-pct", type=float, default=5.0)
    ab.add_argument(
        "--no-p99-check",
        action="store_true",
        help="Skip p99 regression check when comparing legacy binaries without p99 output",
    )
    ab.add_argument(
        "--filter",
        action="append",
        default=None,
        help="Optional test filter argument(s) passed to both benchmark binaries",
    )
    ab.add_argument("--out", type=Path, default=None)

    sub.add_parser("self-test", help="Run built-in unit self-test")

    args = parser.parse_args(argv)
    if args.command == "self-test":
        return _self_test()

    try:
        results = run_interleaved_ab(
            args.baseline_bin,
            args.candidate_bin,
            rounds=args.rounds,
            filter_args=args.filter,
        )
        failures = verify_regression_thresholds(
            results,
            max_p50_regression_pct=args.max_p50_pct,
            max_p99_regression_pct=None if args.no_p99_check else args.max_p99_pct,
        )
    except (ValueError, subprocess.CalledProcessError, OSError) as exc:
        print(f"ERROR: {exc}", file=sys.stderr)
        return 1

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
