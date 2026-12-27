#!/usr/bin/env python3
"""Paired CPU encode timings for full and partial replay on one GPU."""

import argparse
import json
import os
import platform
import statistics
import subprocess
from pathlib import Path


def samples(root, rounds):
    env = {**os.environ, "IMPASTO_TEST_GPU": "1"}
    collected = {}
    for _ in range(rounds):
        result = subprocess.run(
            [
                "cargo", "test", "--release", "--locked", "-p", "impasto-engine",
                "--features", "raster", "--test", "raster_bench", "bench_partial_redraw", "--",
                "--ignored", "--nocapture", "--test-threads=1",
            ],
            cwd=root, env=env, check=True, text=True, stdout=subprocess.PIPE,
        )
        rows = [
            json.loads(line.split("IMPASTO_BENCH_JSON ", 1)[1])
            for line in result.stdout.splitlines() if "IMPASTO_BENCH_JSON " in line
        ]
        if len(rows) != 4:
            raise SystemExit(f"{root} did not emit all four benchmark samples")
        for row in rows:
            collected.setdefault(row["scene"], {}).setdefault(row["mode"], []).append(row)
    return collected


def compare(collected):
    metrics = ("encode_p50_ns", "encode_p95_ns", "draws_per_frame")
    return {
        scene: {
            metric: {
                "full": statistics.median(row[metric] for row in modes["full"]),
                "partial": statistics.median(row[metric] for row in modes["partial"]),
                "paired_change_pct": statistics.median(
                    100 * (partial[metric] / full[metric] - 1)
                    for full, partial in zip(modes["full"], modes["partial"])
                ),
            }
            for metric in metrics
        }
        for scene, modes in collected.items()
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("checkouts", type=Path, nargs="*")
    parser.add_argument("--rounds", type=int, default=5)
    parser.add_argument("--out", type=Path)
    args = parser.parse_args()
    if args.rounds < 1 or len(args.checkouts) > 2:
        parser.error("use one or two checkouts and a positive round count")
    roots = args.checkouts or [Path(__file__).resolve().parent.parent]
    results = {}
    for root in roots:
        data = samples(root, args.rounds)
        results[str(root.resolve())] = {"paired": compare(data), "samples": data}
    report = json.dumps({"host": platform.platform(), "profile": "release", "checkouts": results}, indent=2)
    if args.out:
        args.out.write_text(report + "\n", encoding="utf-8")
    else:
        print(report)


if __name__ == "__main__":
    main()
