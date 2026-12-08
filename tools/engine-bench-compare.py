#!/usr/bin/env python3
"""Run engine microbenchmarks across two test binaries and compare results.

    tools/engine-bench-compare.py run BASE_BIN HEAD_BIN [--rounds N] [--benches b1,b2] [--json OUT]
    tools/engine-bench-compare.py table RESULT.json [--threshold PCT]

Use tools/bench-compare.py to compare CPU encode times for full and partial GPU replay.
"""

from __future__ import annotations

import argparse
import json
import re
import subprocess
import sys

DEFAULT_BENCHES = [
    "bench_calls",
    "bench_components",
    "bench_positional_mount",
    "bench_list_scroll",
]
UNITS = {"ns": 1.0, "µs": 1e3, "us": 1e3, "ms": 1e6, "s": 1e9}
DUR = re.compile(r"(\d+(?:\.\d+)?)(ns|µs|us|ms|s)\b")


def parse(bench: str, text: str) -> dict[str, float]:
    out: dict[str, float] = {}
    section = ""
    for raw in text.splitlines():
        raw = re.sub(r"^test \S+ \.\.\. ", "", raw)
        line = raw.rstrip()
        if not line or line in ("ok", "FAILED") or line.startswith("running ") or "test result" in line:
            continue
        if not raw.startswith(" ") and line.endswith(".tsx"):
            section = line + " / "
            continue
        pos = 0
        prefix = None
        for match in DUR.finditer(line):
            ctx = line[pos : match.start()].strip(" ,(")
            pos = match.end()
            if ctx == "/":
                continue
            head, _, rest = ctx.partition(": ")
            if prefix is None:
                prefix = head.strip()
                words = rest.split()
            else:
                words = ctx.split()
            name = f"{prefix} · {words[-1]}" if words else prefix
            out[f"{bench} / {section}{name.rstrip(':')}"] = float(match.group(1)) * UNITS[match.group(2)]
    return out


def run_once(binary: str, bench: str) -> dict[str, float]:
    proc = subprocess.run(
        [binary, bench, "--ignored", "--nocapture", "--test-threads=1"],
        capture_output=True,
        text=True,
        check=True,
    )
    return parse(bench, proc.stdout + proc.stderr)


def cmd_run(args: argparse.Namespace) -> int:
    benches = [item.strip() for item in args.benches.split(",") if item.strip()] if args.benches else DEFAULT_BENCHES
    res: dict[str, dict[str, float]] = {"base": {}, "head": {}}
    for _ in range(args.rounds):
        for side, binary in (("base", args.base), ("head", args.head)):
            for bench in benches:
                for key, value in run_once(binary, bench).items():
                    prev = res[side].get(key)
                    res[side][key] = value if prev is None else min(prev, value)
    if args.json:
        with open(args.json, "w", encoding="utf-8") as handle:
            json.dump(res, handle, indent=1, ensure_ascii=False)
            handle.write("\n")
    else:
        json.dump(res, sys.stdout, indent=1, ensure_ascii=False)
        sys.stdout.write("\n")
    return 0


def fmt(ns: float) -> str:
    for unit, factor in (("ms", 1e6), ("µs", 1e3)):
        if ns >= factor:
            return f"{ns / factor:.2f}{unit}"
    return f"{ns:.1f}ns"


def cmd_table(args: argparse.Namespace) -> int:
    with open(args.result, encoding="utf-8") as handle:
        res = json.load(handle)
    base, head = res["base"], res["head"]
    worse: list[str] = []
    rows: list[str] = []
    for key in sorted(set(base) | set(head)):
        if key not in base or key not in head:
            b_val = fmt(base[key]) if key in base else "-"
            h_val = fmt(head[key]) if key in head else "-"
            rows.append(f"| {key} | {b_val} | {h_val} | new/removed | |")
            continue
        delta_pct = (head[key] - base[key]) / base[key] * 100.0 if base[key] > 0 else 0.0
        bad = delta_pct > args.threshold and (head[key] - base[key]) > 2.0
        mark = "REGRESSION" if bad else ("FASTER" if delta_pct < -args.threshold else "")
        if bad:
            worse.append(key)
        rows.append(f"| {key} | {fmt(base[key])} | {fmt(head[key])} | {delta_pct:+.1f}% | {mark} |")

    print(f"### Engine benchmarks (threshold {args.threshold:.0f}%)\n")
    print(f"{len(worse)} regression(s) over {args.threshold:.0f}%." if worse else f"No regression over {args.threshold:.0f}%.")
    print("\n<details><summary>All metrics (fastest of each round, lower is better)</summary>\n")
    print("| Metric | base | head | Change | |\n|---|---:|---:|---:|---|")
    print("\n".join(rows))
    print("\n</details>")
    return 1 if worse else 0


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = ap.add_subparsers(dest="cmd", required=True)
    r = sub.add_parser("run")
    r.add_argument("base")
    r.add_argument("head")
    r.add_argument("--rounds", type=int, default=5)
    r.add_argument("--benches", help="comma-separated test filters")
    r.add_argument("--json")
    t = sub.add_parser("table")
    t.add_argument("result")
    t.add_argument("--threshold", type=float, default=10.0)
    args = ap.parse_args()
    return cmd_run(args) if args.cmd == "run" else cmd_table(args)


if __name__ == "__main__":
    sys.exit(main())
