#!/usr/bin/env python3
"""Whole-app macOS benchmark runner and performance gate for Impasto (12 iOS Layouts & Motion).

Runs the single unified app (`examples/bench/src/main.tsx`) through one continuous
cross-page user journey driven by real host `Command::Pointer` / `Command::Input`
events over `IMPASTO_INPUT_STDIN=1`, capturing every presented frame from startup
to final overview checkpoint without discarding warmup windows.

Usage:
    python3 examples/bench/jank/jank.py                          # 3 Release runs, Standard
    python3 examples/bench/jank/jank.py --stress heavy           # Heavy dataset & Canvas load
    python3 examples/bench/jank/jank.py --runs 1 --duration 600  # Same-process soak (>=600s)
    python3 examples/bench/jank/jank.py --stall-probe 80         # 80ms JS stall probe during rebound
    python3 examples/bench/jank/jank.py --runs 3 --write         # Verify & atomically update baseline
"""

from __future__ import annotations

import argparse
import ctypes
import json
import os
import platform
import re
import signal
import statistics
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path
from typing import Any

HERE = Path(__file__).resolve().parent
BENCH_ROOT = HERE.parent
REPO = BENCH_ROOT.parent.parent
BASELINE = HERE / "baseline.json"
APP_ENTRY = BENCH_ROOT / "src/main.tsx"
DEFAULT_ASSETS = REPO / "crates/embedder/macos/assets"
WORKLOAD_VERSION = "ios12-app-v1"
INPUT_LAYER = "host-command-stdin"

REQUIRED_PAGES: frozenset[str] = frozenset(
    {
        "overview",
        "list",
        "grid",
        "carousel",
        "tab-bar",
        "sheet",
        "push",
        "sticky-header",
        "paging-feed",
        "bento",
        "form",
        "card-stack",
        "stretchy-header",
    }
)

STARTUP_RE = re.compile(r"impasto::startup\s+first_frame\s+(?P<ms>\d+)")
EVENT_RE = re.compile(r"@@jank\s+(?P<kind>[a-z-]+)(?:\s+(?P<payload>\{.*\}))?")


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


def git_rev() -> str:
    try:
        return subprocess.check_output(
            ["git", "rev-parse", "--short", "HEAD"], cwd=REPO, text=True
        ).strip()
    except Exception:
        return "unknown"


def resolve_binary(explicit: str | None, name: str, allow_debug: bool) -> tuple[Path, str]:
    if explicit:
        path = Path(explicit).resolve()
        if not path.is_file():
            raise SystemExit(f"binary not found: {path}")
        profile = "debug" if "/debug/" in str(path) else "release"
        if profile == "debug" and not allow_debug:
            raise SystemExit(
                f"refusing debug binary {path} without --allow-debug; build release with "
                f"`cargo build --release -p impasto-cli -p impasto-embedder-macos`"
            )
        return path, profile
    release = REPO / "target" / "release" / name
    if release.is_file():
        return release, "release"
    if allow_debug:
        debug = REPO / "target" / "debug" / name
        if debug.is_file():
            return debug, "debug"
    raise SystemExit(
        f"release binary not found at {release}. Build release first "
        f"(`cargo build --release -p impasto-cli -p impasto-embedder-macos`) "
        f"or pass --allow-debug for local non-baseline runs."
    )


def sample_rss_mib(pid: int) -> float | None:
    try:
        out = subprocess.check_output(["ps", "-p", str(pid), "-o", "rss="], text=True).strip()
        if out.isdigit():
            return round(int(out) / 1024.0, 2)
    except Exception:
        pass
    return None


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


def pack_app(
    impasto_bin: Path,
    bundle_path: Path,
    startup_stall_ms: int,
    verbose: bool,
) -> None:
    cmd = [
        str(impasto_bin),
        "--project",
        str(BENCH_ROOT),
        "pack",
        str(APP_ENTRY),
        str(bundle_path),
        "--define",
        f"__IMPASTO_STARTUP_STALL_MS__={startup_stall_ms}",
    ]
    if verbose:
        print("$", " ".join(cmd), file=sys.stderr)
    subprocess.run(cmd, cwd=REPO, check=True)


def dispatch_input(
    stdin_pipe: Any,
    lock: threading.Lock,
    step_payload: dict[str, Any],
    origin_mono: float,
    stats: dict[str, Any],
) -> None:
    """Translates a semantic ready-step rect + UserInput into timestamped host JSONL commands."""
    rect = step_payload.get("rect") or {}
    x0 = float(rect.get("x", 0.0))
    y0 = float(rect.get("y", 0.0))
    w = max(1.0, float(rect.get("w", 1.0)))
    h = max(1.0, float(rect.get("h", 1.0)))
    inp = step_payload.get("input") or {}
    kind = inp.get("kind")
    step_id = str(step_payload.get("step_id", ""))
    first_sent: dict[str, float] = {}

    def send(obj: dict[str, Any]) -> None:
        with lock:
            try:
                now_wall = time.time() * 1000.0
                now_m = time.monotonic() - origin_mono
                stdin_pipe.write(json.dumps(obj) + "\n")
                stdin_pipe.flush()
                stats["events_sent"] += 1
                if not first_sent:
                    first_sent["start_wall_ms"] = now_wall
                    first_sent["start_mono_ms"] = now_m * 1000.0
                first_sent["end_wall_ms"] = now_wall
                first_sent["end_mono_ms"] = now_m * 1000.0
            except BrokenPipeError:
                pass

    def now_ms() -> float:
        return (time.monotonic() - origin_mono) * 1000.0

    if kind == "tap":
        cx = x0 + w * float(inp.get("rx", 0.5))
        cy = y0 + h * float(inp.get("ry", 0.5))
        t = now_ms()
        send({"kind": "pointer", "phase": "down", "x": cx, "y": cy, "time_ms": t})
        time.sleep(0.016)
        send({"kind": "pointer", "phase": "up", "x": cx, "y": cy, "time_ms": now_ms()})
    elif kind == "doubleTap":
        cx = x0 + w * float(inp.get("rx", 0.5))
        cy = y0 + h * float(inp.get("ry", 0.5))
        for _ in range(2):
            send({"kind": "pointer", "phase": "down", "x": cx, "y": cy, "time_ms": now_ms()})
            time.sleep(0.014)
            send({"kind": "pointer", "phase": "up", "x": cx, "y": cy, "time_ms": now_ms()})
            time.sleep(0.045)
    elif kind == "text":
        send({"kind": "text", "text": str(inp.get("text", ""))})
    elif kind == "wheel":
        cx = x0 + w * 0.5
        cy = y0 + h * 0.5
        dx = float(inp.get("dxPt", 0.0))
        dy = float(inp.get("dyPt", 0.0))
        steps = max(1, int(inp.get("steps", 1)))
        interval_s = max(0.008, float(inp.get("intervalMs", 20)) / 1000.0)
        phased = bool(inp.get("phased", False))
        momentum = bool(inp.get("momentum", False))
        t_start = time.monotonic()
        if phased:
            send(
                {
                    "kind": "wheel",
                    "phase": "began",
                    "x": cx,
                    "y": cy,
                    "dx": dx,
                    "dy": dy,
                    "time_ms": now_ms(),
                }
            )
            for idx in range(1, steps):
                target = t_start + idx * interval_s
                rem = target - time.monotonic()
                if rem > 0:
                    time.sleep(rem)
                send(
                    {
                        "kind": "wheel",
                        "phase": "changed",
                        "x": cx,
                        "y": cy,
                        "dx": dx,
                        "dy": dy,
                        "time_ms": now_ms(),
                    }
                )
            rem = (t_start + steps * interval_s) - time.monotonic()
            if rem > 0:
                time.sleep(rem)
            send(
                {
                    "kind": "wheel",
                    "phase": "ended",
                    "x": cx,
                    "y": cy,
                    "dx": 0.0,
                    "dy": 0.0,
                    "time_ms": now_ms(),
                }
            )
            if momentum:
                m_steps = max(1, int(inp.get("momentumSteps", 14)))
                decay = float(inp.get("momentumDecay", 0.84))
                m_interval_s = 0.016
                m_dx = dx * 0.7
                m_dy = dy * 0.7
                m_start = time.monotonic() + m_interval_s
                rem = m_start - time.monotonic()
                if rem > 0:
                    time.sleep(rem)
                send(
                    {
                        "kind": "wheel",
                        "phase": "momentum_began",
                        "x": cx,
                        "y": cy,
                        "dx": m_dx,
                        "dy": m_dy,
                        "time_ms": now_ms(),
                    }
                )
                for m_idx in range(1, m_steps + 1):
                    m_dx *= decay
                    m_dy *= decay
                    if abs(m_dx) < 0.35 and abs(m_dy) < 0.35:
                        break
                    target = m_start + m_idx * m_interval_s
                    rem = target - time.monotonic()
                    if rem > 0:
                        time.sleep(rem)
                    send(
                        {
                            "kind": "wheel",
                            "phase": "momentum_changed",
                            "x": cx,
                            "y": cy,
                            "dx": m_dx,
                            "dy": m_dy,
                            "time_ms": now_ms(),
                        }
                    )
                time.sleep(m_interval_s)
                send(
                    {
                        "kind": "wheel",
                        "phase": "momentum_ended",
                        "x": cx,
                        "y": cy,
                        "dx": 0.0,
                        "dy": 0.0,
                        "time_ms": now_ms(),
                    }
                )
        else:
            for idx in range(steps):
                if idx > 0:
                    time.sleep(interval_s)
                send(
                    {
                        "kind": "wheel",
                        "phase": "discrete",
                        "x": cx,
                        "y": cy,
                        "dx": dx,
                        "dy": dy,
                        "time_ms": now_ms(),
                    }
                )
    elif kind == "drag":
        samples = inp.get("samples") or []
        t_start = time.monotonic()
        for sample in samples:
            target = t_start + float(sample.get("elapsedMs", 0.0)) / 1000.0
            rem = target - time.monotonic()
            if rem > 0:
                time.sleep(rem)
            px = x0 + w * float(sample.get("rx", 0.5))
            py = y0 + h * float(sample.get("ry", 0.5))
            send(
                {
                    "kind": "pointer",
                    "phase": str(sample.get("phase", "move")),
                    "x": px,
                    "y": py,
                    "time_ms": now_ms(),
                }
            )
    if first_sent:
        with lock:
            stats["input_windows"].append(
                {
                    "step_id": step_id,
                    "kind": kind,
                    **first_sent,
                }
            )


def run_once(
    run_idx: int,
    host_bin: Path,
    bundle_path: Path,
    args: argparse.Namespace,
    series_path: Path,
) -> dict[str, Any]:
    url = (
        f"impasto://bench/run?stress={args.stress}&seed={args.seed}"
        f"&minDurationMs={int(args.duration * 1000)}&stallProbeMs={args.stall_probe}"
    )
    cmd = [
        str(host_bin),
        "--title",
        "Impasto Benchmark — 12 iOS Layouts & Motion",
        "--width",
        str(args.width),
        "--height",
        str(args.height),
        "--url",
        url,
        "--js",
        str(bundle_path),
        str(DEFAULT_ASSETS),
    ]
    env = {
        **os.environ,
        "IMPASTO_FPS": "1",
        "IMPASTO_FPS_OUT": str(series_path),
        "IMPASTO_DEVTOOLS": "0",
        "IMPASTO_INPUT_STDIN": "1",
    }
    if args.dedicated_ui:
        env["IMPASTO_DEDICATED_UI"] = "1"
    if args.verbose:
        print(f"$ [run {run_idx}] {' '.join(cmd)}", file=sys.stderr)

    origin_mono = time.monotonic()
    proc = subprocess.Popen(
        cmd,
        cwd=REPO,
        env=env,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
        bufsize=1,
    )
    assert proc.stdout is not None
    assert proc.stdin is not None

    stdin_lock = threading.Lock()
    input_stats: dict[str, Any] = {"events_sent": 0, "input_windows": []}
    input_threads: list[threading.Thread] = []
    rss_samples: list[float] = []
    stop_rss = threading.Event()

    def rss_poller() -> None:
        while not stop_rss.is_set():
            val = sample_rss_mib(proc.pid)
            if val is not None:
                rss_samples.append(val)
            stop_rss.wait(0.5)

    rss_thread = threading.Thread(target=rss_poller, daemon=True)
    rss_thread.start()

    timeout_s = max(90.0, args.duration + 90.0)
    timed_out = threading.Event()

    def on_timeout() -> None:
        timed_out.set()
        terminate_process(proc)

    watchdog = threading.Timer(timeout_s, on_timeout)
    watchdog.daemon = True
    watchdog.start()

    log_tail: list[str] = []
    startup_ms: int | None = None
    run_meta: dict[str, Any] = {}
    events: list[dict[str, Any]] = []
    pages_visited: set[str] = set()
    actions_started: list[str] = []
    actions_ok: list[str] = []
    actions_failed: list[dict[str, Any]] = []
    checkpoints: list[dict[str, Any]] = []
    probes: list[dict[str, Any]] = []
    interference_events: list[dict[str, Any]] = []
    journeys_completed = 0
    done_seen = False

    def stop_soon() -> None:
        time.sleep(0.5)
        terminate_process(proc)

    try:
        for raw in proc.stdout:
            log_tail.append(raw)
            if len(log_tail) > 120:
                log_tail.pop(0)
            if args.verbose:
                sys.stderr.write(raw)
            if m := STARTUP_RE.search(raw):
                if startup_ms is None:
                    startup_ms = int(m["ms"])
                continue
            if m := EVENT_RE.search(raw):
                kind = m["kind"]
                payload: dict[str, Any] = {}
                if m["payload"]:
                    try:
                        payload = json.loads(m["payload"])
                    except json.JSONDecodeError:
                        payload = {"raw": m["payload"]}
                wall_ms = time.time() * 1000.0
                mono_ms = (time.monotonic() - origin_mono) * 1000.0
                events.append({"kind": kind, "wall_ms": wall_ms, "mono_ms": mono_ms, "payload": payload})
                if kind == "run-start":
                    run_meta = payload
                elif kind == "page":
                    p = payload.get("page")
                    if isinstance(p, str):
                        pages_visited.add(p)
                elif kind == "ready":
                    t = threading.Thread(
                        target=dispatch_input,
                        args=(proc.stdin, stdin_lock, payload, origin_mono, input_stats),
                        daemon=True,
                    )
                    t.start()
                    input_threads.append(t)
                elif kind == "action-start":
                    actions_started.append(str(payload.get("id", "")))
                elif kind == "action-ok":
                    actions_ok.append(str(payload.get("id", "")))
                elif kind == "action-fail":
                    actions_failed.append(payload)
                elif kind == "checkpoint":
                    rss_now = sample_rss_mib(proc.pid)
                    checkpoints.append({**payload, "rss_mib": rss_now, "mono_ms": round(mono_ms, 1)})
                elif kind in ("probe-start", "probe-end"):
                    probes.append({"kind": kind, "wall_ms": wall_ms, "mono_ms": mono_ms, **payload})
                elif kind == "external-input-interference":
                    interference_events.append({"wall_ms": wall_ms, "mono_ms": mono_ms, **payload})
                elif kind == "journey-end":
                    journeys_completed += 1
                elif kind == "done":
                    done_seen = True
                    threading.Thread(target=stop_soon, daemon=True).start()
    finally:
        watchdog.cancel()
        stop_rss.set()
        rss_thread.join(timeout=1.0)
        for t in input_threads:
            t.join(timeout=1.0)
        terminate_process(proc)

    frames: list[dict[str, Any]] = []
    if series_path.is_file():
        for line in series_path.read_text(encoding="utf-8").splitlines():
            line = line.strip()
            if not line:
                continue
            try:
                frames.append(json.loads(line))
            except json.JSONDecodeError:
                continue

    return {
        "run": run_idx,
        "timed_out": timed_out.is_set(),
        "exit_code": proc.returncode,
        "startup_ms": startup_ms,
        "run_meta": run_meta,
        "pages_visited": sorted(pages_visited),
        "actions_started": len(actions_started),
        "actions_ok": len(actions_ok),
        "actions_failed": actions_failed,
        "events_sent": input_stats["events_sent"],
        "input_windows": input_stats["input_windows"],
        "interference_events": interference_events,
        "journeys_completed": journeys_completed,
        "done_seen": done_seen,
        "checkpoints": checkpoints,
        "probes": probes,
        "events": events,
        "frames": frames,
        "rss_peak_mib": max(rss_samples) if rss_samples else None,
        "log_tail": "".join(log_tail[-40:]),
    }


def frame_present_ns(frame: dict[str, Any]) -> int:
    p = frame.get("present_ns")
    if isinstance(p, (int, float)) and p > 0:
        return int(p)
    m = frame.get("mono_ns")
    if isinstance(m, (int, float)) and m > 0:
        return int(m)
    w = frame.get("wall_ms")
    return int(float(w) * 1_000_000.0) if isinstance(w, (int, float)) else 0


def build_monotonic_anchors(
    frames: list[dict[str, Any]],
    events: list[dict[str, Any]],
) -> tuple[float, float | None]:
    """Returns `(host_minus_wall_ns, host_minus_js_mono_ns)` to align JS & Python timestamps to host `present_ns`."""
    offsets: list[float] = []
    for f in frames:
        p = frame_present_ns(f)
        w = f.get("wall_ms")
        if p > 0 and isinstance(w, (int, float)) and w > 0:
            offsets.append(p - float(w) * 1_000_000.0)
    host_minus_wall_ns = statistics.median(offsets) if offsets else 0.0

    # Anchor JS `performance.now()` (`payload["mono_ms"]`) using `clock-sync` (which has both JS `mono_ms` and `wall_ms`),
    # or fall back to median across JS events with `payload["mono_ms"]`.
    js_offsets: list[float] = []
    for e in events:
        payload = e.get("payload") or {}
        js_mono = payload.get("mono_ms")
        if isinstance(js_mono, (int, float)):
            ref_wall = payload.get("wall_ms") if e["kind"] == "clock-sync" else e.get("wall_ms")
            if isinstance(ref_wall, (int, float)):
                host_ns = float(ref_wall) * 1_000_000.0 + host_minus_wall_ns
                js_offsets.append(host_ns - float(js_mono) * 1_000_000.0)
                if e["kind"] == "clock-sync":
                    return host_minus_wall_ns, js_offsets[-1]
    host_minus_js_ns = statistics.median(js_offsets) if js_offsets else None
    return host_minus_wall_ns, host_minus_js_ns


def event_host_ns(
    event: dict[str, Any],
    host_minus_wall_ns: float,
    host_minus_js_ns: float | None,
) -> int:
    payload = event.get("payload") or {}
    js_mono = payload.get("mono_ms")
    if host_minus_js_ns is not None and isinstance(js_mono, (int, float)):
        return int(round(float(js_mono) * 1_000_000.0 + host_minus_js_ns))
    return int(round(float(event.get("wall_ms", 0.0)) * 1_000_000.0 + host_minus_wall_ns))


def classify_frame_gaps(
    frames: list[dict[str, Any]],
    events: list[dict[str, Any]],
    input_windows_ns: list[dict[str, Any]],
    probe_windows_ns: list[tuple[int, int]],
    host_minus_wall_ns: float,
    host_minus_js_ns: float | None,
) -> dict[str, Any]:
    """Classifies every frame gap into raw, active, idle, and computes input-to-present wake latency."""
    frame_ts = [frame_present_ns(f) for f in frames]

    page_marks = [
        (event_host_ns(e, host_minus_wall_ns, host_minus_js_ns), str(e["payload"].get("page", "startup")))
        for e in events
        if e["kind"] == "page"
    ]
    action_marks = [
        (
            event_host_ns(e, host_minus_wall_ns, host_minus_js_ns),
            e["kind"],
            str(e["payload"].get("id", "idle")),
            str(e["payload"].get("motion_tag", "interaction")),
        )
        for e in events
        if e["kind"] in ("action-start", "action-ok", "action-fail")
    ]

    def context_at(ts_ns: int) -> dict[str, str]:
        page = "startup"
        for mark_ns, p in page_marks:
            if mark_ns <= ts_ns:
                page = p
            else:
                break
        action = "idle"
        for mark_ns, kind, aid, _tag in action_marks:
            if mark_ns <= ts_ns:
                action = aid if kind == "action-start" else "settle"
            else:
                break
        return {"page": page, "action": action}

    # Build active intervals from input windows (start -> end + 120ms response tail) and probes.
    active_windows: list[tuple[int, int]] = []
    for win in input_windows_ns:
        active_windows.append((int(win["start_ns"]), int(win["end_ns"]) + 120_000_000))
    for p0, p1 in probe_windows_ns:
        active_windows.append((p0, p1))

    # Also extend active windows across each action from its input start through the last motion frame before action-ok.
    input_by_step: dict[str, list[dict[str, Any]]] = {}
    for win in input_windows_ns:
        input_by_step.setdefault(str(win.get("step_id", "")), []).append(win)
    step_idx_cursor: dict[str, int] = {}
    cur_start: tuple[int, str, str] | None = None
    for mark_ns, kind, aid, tag in action_marks:
        if kind == "action-start":
            cur_start = (mark_ns, aid, tag)
        elif cur_start is not None:
            start_ns, start_id, start_tag = cur_start
            cur_start = None
            wins = input_by_step.get(start_id, [])
            c_idx = step_idx_cursor.get(start_id, 0)
            if c_idx < len(wins):
                win_start = int(wins[c_idx]["start_ns"])
                win_end = int(wins[c_idx]["end_ns"])
                step_idx_cursor[start_id] = c_idx + 1
            else:
                win_start = start_ns
                win_end = start_ns
            # Find last active motion frame inside [win_start, mark_ns].
            last_motion_ns = win_end
            for f, ts in zip(frames, frame_ts):
                if win_start <= ts <= mark_ns and (
                    int(f.get("motion_digest") or 0) != 0 or bool(f.get("compositor_only"))
                ):
                    last_motion_ns = max(last_motion_ns, ts)
            if start_tag in ("transition", "autonomous-coast", "autonomous-rebound", "window-swap"):
                active_windows.append((win_start, max(last_motion_ns, win_end + 120_000_000)))

    def overlaps_active(t0: int, t1: int) -> bool:
        for a0, a1 in active_windows:
            if t0 < a1 and t1 > a0:
                return True
        return False

    def overlaps_probe(t0: int, t1: int) -> bool:
        for p0, p1 in probe_windows_ns:
            if t0 < p1 and t1 > p0:
                return True
        return False

    input_starts_ns = sorted(int(win["start_ns"]) for win in input_windows_ns)
    input_spans_ns = [(int(win["start_ns"]), int(win["end_ns"])) for win in input_windows_ns]
    action_ok_ns = sorted(mark_ns for mark_ns, kind, _aid, _tag in action_marks if kind == "action-ok")

    def first_wake_input_in(t0: int, t1: int) -> int | None:
        for start_ns in input_starts_ns:
            if start_ns > t1:
                break
            if start_ns > t0:
                return start_ns
        return None

    def settled_between(t0: int, wake_ns: int) -> bool:
        for ok_ns in action_ok_ns:
            if ok_ns > wake_ns:
                break
            if ok_ns >= t0:
                return True
        return False

    def mid_input_sequence_at(t0: int) -> bool:
        for s_ns, e_ns in input_spans_ns:
            if s_ns <= t0 < e_ns:
                return True
        return False

    raw_gaps: list[tuple[dict[str, Any], int, float]] = []
    active_gaps: list[tuple[dict[str, Any], int, float]] = []
    idle_durations: list[float] = []
    wake_latencies_ms: list[float] = []
    recorded_wake_inputs: set[int] = set()

    for i in range(1, len(frames)):
        prev_f = frames[i - 1]
        cur_f = frames[i]
        t0 = frame_ts[i - 1]
        t1 = frame_ts[i]
        if t1 > t0 > 0:
            gap_ms = (t1 - t0) / 1_000_000.0
        elif isinstance(cur_f.get("gap_ms"), (int, float)):
            gap_ms = float(cur_f["gap_ms"])
        else:
            continue
        raw_gaps.append((cur_f, t1, gap_ms))
        ctx_prev = context_at(t0) if t0 > 0 else {"page": "startup", "action": "idle"}
        ctx_cur = context_at(t1)
        prev_motion = int(prev_f.get("motion_digest") or 0) != 0 or bool(prev_f.get("compositor_only"))
        cur_motion = int(cur_f.get("motion_digest") or 0) != 0 or bool(cur_f.get("compositor_only"))

        # Split clean inter-action idle-to-wake gaps so idle sleep before a new input is NOT counted as active_gap_ms.
        wake_input_ns = first_wake_input_in(t0, t1) if t1 > t0 > 0 else None
        if (
            wake_input_ns is not None
            and (not prev_motion or settled_between(t0, wake_input_ns))
            and not overlaps_probe(t0, t1)
            and ctx_prev["page"] != "bento"
            and not mid_input_sequence_at(t0)
        ):
            idle_durations.append((wake_input_ns - t0) / 1_000_000.0)
            wake_latencies_ms.append((t1 - wake_input_ns) / 1_000_000.0)
            recorded_wake_inputs.add(wake_input_ns)
            continue

        continuous_page = ctx_cur["page"] == "bento"
        if prev_motion or cur_motion or continuous_page or overlaps_active(t0, t1):
            active_gaps.append((cur_f, t1, gap_ms))
        else:
            idle_durations.append(gap_ms)

    # Wake latency: first presented frame at or after each remaining input start.
    for win in input_windows_ns:
        t_in = int(win["start_ns"])
        if t_in in recorded_wake_inputs:
            continue
        for ts in frame_ts:
            if ts >= t_in:
                wake_latencies_ms.append((ts - t_in) / 1_000_000.0)
                break

    def summarize_worst(entries: list[tuple[dict[str, Any], int, float]]) -> dict[str, Any] | None:
        if not entries:
            return None
        wf, wt, wg = max(entries, key=lambda item: item[2])
        return {
            "frame": wf.get("frame"),
            "gap_ms": round(wg, 2),
            "work_ms": round(float(wf.get("work_ms", 0.0)), 2),
            "ui_ms": round(float(wf.get("ui_ms", 0.0)), 2),
            "raster_ms": round(float(wf.get("raster_ms", 0.0)), 2),
            "compositor_only": bool(wf.get("compositor_only", False)),
            "compositor_block": wf.get("compositor_block"),
            "motion_digest": wf.get("motion_digest", 0),
            **context_at(wt),
        }

    return {
        "raw_gap_vals": [g for _, _, g in raw_gaps],
        "active_gap_vals": [g for _, _, g in active_gaps],
        "idle_duration_vals": idle_durations,
        "wake_latency_vals": wake_latencies_ms,
        "worst_raw_gap": summarize_worst(raw_gaps),
        "worst_active_gap": summarize_worst(active_gaps),
    }


def analyze_stall_probes(
    frames: list[dict[str, Any]],
    probes: list[dict[str, Any]],
    host_minus_wall_ns: float,
    host_minus_js_ns: float | None,
) -> tuple[list[dict[str, Any]], list[tuple[int, int]]]:
    """Analyzes all paired `(probe-start, probe-end)` windows with boundary-inclusive gaps and motion digests."""
    frame_pairs = [(f, frame_present_ns(f)) for f in frames]
    reports: list[dict[str, Any]] = []
    windows_ns: list[tuple[int, int]] = []
    pending_start: dict[str, Any] | None = None

    for p in probes:
        if p["kind"] == "probe-start":
            pending_start = p
        elif p["kind"] == "probe-end" and pending_start is not None:
            start_ev = {"kind": "probe-start", "wall_ms": pending_start["wall_ms"], "payload": pending_start}
            end_ev = {"kind": "probe-end", "wall_ms": p["wall_ms"], "payload": p}
            start_ns = event_host_ns(start_ev, host_minus_wall_ns, host_minus_js_ns)
            end_ns = event_host_ns(end_ev, host_minus_wall_ns, host_minus_js_ns)
            if end_ns < start_ns:
                end_ns = start_ns + int(float(p.get("actual_ms", 0.0)) * 1_000_000.0)
            windows_ns.append((start_ns, end_ns))

            f_pre: tuple[dict[str, Any], int] | None = None
            f_during: list[tuple[dict[str, Any], int]] = []
            f_post: tuple[dict[str, Any], int] | None = None
            for pair in frame_pairs:
                _, ts = pair
                if ts <= start_ns:
                    f_pre = pair
                elif ts < end_ns:
                    f_during.append(pair)
                elif f_post is None:
                    f_post = pair

            boundary = [pair for pair in [f_pre, *f_during, f_post] if pair is not None]
            boundary_gaps: list[float] = []
            for idx in range(1, len(boundary)):
                dt_ns = boundary[idx][1] - boundary[idx - 1][1]
                if dt_ns >= 0:
                    boundary_gaps.append(dt_ns / 1_000_000.0)

            comp_during = sum(1 for f, _ in f_during if f.get("compositor_only"))
            digests = {
                int(f["motion_digest"])
                for f, _ in f_during
                if isinstance(f.get("motion_digest"), int) and int(f["motion_digest"]) != 0
            }
            reports.append(
                {
                    "id": str(pending_start.get("id", p.get("id", ""))),
                    "trigger": str(pending_start.get("trigger", p.get("trigger", "unknown"))),
                    "expected_ms": float(pending_start.get("expected_ms", 0.0)),
                    "actual_ms": round(float(p.get("actual_ms", (end_ns - start_ns) / 1_000_000.0)), 2),
                    "frames_during_probe": len(f_during),
                    "compositor_only_during_probe": comp_during,
                    "distinct_motion_digests": len(digests),
                    "max_boundary_gap_ms": round(max(boundary_gaps), 2) if boundary_gaps else 0.0,
                    "max_gap_during_probe_ms": round(
                        max(
                            (
                                float(f["gap_ms"])
                                for f, _ in f_during
                                if isinstance(f.get("gap_ms"), (int, float))
                            ),
                            default=0.0,
                        ),
                        2,
                    ),
                }
            )
            pending_start = None
    return reports, windows_ns


def analyze_run(run: dict[str, Any], args: argparse.Namespace) -> dict[str, Any]:
    integrity_errors: list[str] = []
    if run["timed_out"]:
        integrity_errors.append("process timed out before @@jank done")
    if run["startup_ms"] is None:
        integrity_errors.append("missing impasto::startup first_frame")
    if not run["done_seen"]:
        integrity_errors.append("missing @@jank done marker")
    if run["journeys_completed"] < 1:
        integrity_errors.append("zero completed journeys")
    missing_pages = sorted(REQUIRED_PAGES - set(run["pages_visited"]))
    if missing_pages:
        integrity_errors.append(f"missing required pages: {', '.join(missing_pages)}")
    if run["actions_failed"]:
        integrity_errors.append(f"failed actions: {run['actions_failed']}")
    if run["actions_started"] == 0 or run["actions_ok"] != run["actions_started"]:
        integrity_errors.append(
            f"action mismatch: started={run['actions_started']} ok={run['actions_ok']}"
        )
    if run["events_sent"] == 0:
        integrity_errors.append("zero real host input events dispatched")
    if not run["checkpoints"]:
        integrity_errors.append("missing overview-return checkpoint")
    if run.get("interference_events"):
        kinds = sorted({str(e.get("kind", "unknown")) for e in run["interference_events"]})
        integrity_errors.append(
            f"external physical input interference detected ({len(run['interference_events'])} events: {', '.join(kinds)})"
        )

    frames: list[dict[str, Any]] = run["frames"]
    if not frames:
        integrity_errors.append("zero presented frames recorded in IMPASTO_FPS_OUT")

    host_minus_wall_ns, host_minus_js_ns = build_monotonic_anchors(frames, run["events"])

    input_windows_ns = [
        {
            "step_id": win.get("step_id", ""),
            "kind": win.get("kind", ""),
            "start_ns": int(round(float(win["start_wall_ms"]) * 1_000_000.0 + host_minus_wall_ns)),
            "end_ns": int(round(float(win["end_wall_ms"]) * 1_000_000.0 + host_minus_wall_ns)),
        }
        for win in run.get("input_windows", [])
    ]

    probe_reports, probe_windows_ns = analyze_stall_probes(
        frames, run["probes"], host_minus_wall_ns, host_minus_js_ns
    )
    if args.stall_probe > 0 and not probe_reports:
        integrity_errors.append("stall-probe requested but probe-start/probe-end markers missing")

    gaps = classify_frame_gaps(
        frames,
        run["events"],
        input_windows_ns,
        probe_windows_ns,
        host_minus_wall_ns,
        host_minus_js_ns,
    )

    intervals = [float(f["interval_ms"]) for f in frames if float(f.get("interval_ms", 0)) > 0]
    refresh_ms = round(statistics.median(intervals), 2) if intervals else 16.67
    hz = round(1000.0 / refresh_ms) if refresh_ms > 0 else 60
    work_vals = [float(f["work_ms"]) for f in frames]
    ui_vals = [float(f["ui_ms"]) for f in frames if "ui_ms" in f]
    raster_vals = [float(f["raster_ms"]) for f in frames if "raster_ms" in f]
    encode_vals = [float(f["encode_ms"]) for f in frames if "encode_ms" in f]
    raw_gap_vals: list[float] = gaps["raw_gap_vals"]
    active_gap_vals: list[float] = gaps["active_gap_vals"]
    idle_vals: list[float] = gaps["idle_duration_vals"]
    wake_vals: list[float] = gaps["wake_latency_vals"]

    over_count = sum(1 for f in frames if f.get("over"))
    partial_count = sum(1 for f in frames if f.get("partial"))
    comp_count = sum(1 for f in frames if f.get("compositor_only"))

    block_counts: dict[str, int] = {}
    backdrop_vals: list[int] = []
    shader_vals: list[int] = []
    for f in frames:
        blk = f.get("compositor_block")
        if isinstance(blk, str) and blk:
            block_counts[blk] = block_counts.get(blk, 0) + 1
        bp = f.get("backdrop_passes")
        if isinstance(bp, int):
            backdrop_vals.append(bp)
        sp = f.get("shader_passes")
        if isinstance(sp, int):
            shader_vals.append(sp)
    top_blocks = sorted(block_counts.items(), key=lambda kv: (-kv[1], kv[0]))[:8]

    # Longest consecutive dropped refresh intervals on active frames (gap > 1.5 * refresh_ms).
    max_consec_drops = 0
    cur_drops = 0
    for g in active_gap_vals:
        if g > refresh_ms * 1.5:
            cur_drops += max(1, round(g / refresh_ms) - 1)
            max_consec_drops = max(max_consec_drops, cur_drops)
        else:
            cur_drops = 0

    return {
        "run": run["run"],
        "valid": len(integrity_errors) == 0,
        "integrity_errors": integrity_errors,
        "startup_ms": run["startup_ms"],
        "hz": hz,
        "refresh_ms": refresh_ms,
        "total_frames": len(frames),
        "actions_ok": run["actions_ok"],
        "events_sent": run["events_sent"],
        "journeys_completed": run["journeys_completed"],
        "work_p50_ms": round(percentile(work_vals, 0.50), 2),
        "work_p95_ms": round(percentile(work_vals, 0.95), 2),
        "work_p99_ms": round(percentile(work_vals, 0.99), 2),
        "work_max_ms": round(max(work_vals), 2) if work_vals else 0.0,
        "ui_p95_ms": round(percentile(ui_vals, 0.95), 2),
        "raster_p95_ms": round(percentile(raster_vals, 0.95), 2),
        "encode_p95_ms": round(percentile(encode_vals, 0.95), 2),
        # Active gaps are the primary smoothness metric; raw gaps are preserved for full visibility.
        "gap_p50_ms": round(percentile(active_gap_vals, 0.50), 2),
        "gap_p95_ms": round(percentile(active_gap_vals, 0.95), 2),
        "gap_p99_ms": round(percentile(active_gap_vals, 0.99), 2),
        "gap_max_ms": round(max(active_gap_vals), 2) if active_gap_vals else 0.0,
        "active_gap_p50_ms": round(percentile(active_gap_vals, 0.50), 2),
        "active_gap_p95_ms": round(percentile(active_gap_vals, 0.95), 2),
        "active_gap_p99_ms": round(percentile(active_gap_vals, 0.99), 2),
        "active_gap_max_ms": round(max(active_gap_vals), 2) if active_gap_vals else 0.0,
        "raw_gap_p50_ms": round(percentile(raw_gap_vals, 0.50), 2),
        "raw_gap_p95_ms": round(percentile(raw_gap_vals, 0.95), 2),
        "raw_gap_p99_ms": round(percentile(raw_gap_vals, 0.99), 2),
        "raw_gap_max_ms": round(max(raw_gap_vals), 2) if raw_gap_vals else 0.0,
        "idle_duration_count": len(idle_vals),
        "idle_duration_max_ms": round(max(idle_vals), 2) if idle_vals else 0.0,
        "wake_latency_p50_ms": round(percentile(wake_vals, 0.50), 2),
        "wake_latency_p95_ms": round(percentile(wake_vals, 0.95), 2),
        "wake_latency_max_ms": round(max(wake_vals), 2) if wake_vals else 0.0,
        "over_pct": round((over_count * 100.0) / max(1, len(frames)), 2),
        "partial_redraw_pct": round((partial_count * 100.0) / max(1, len(frames)), 2),
        "compositor_only_pct": round((comp_count * 100.0) / max(1, len(frames)), 2),
        "compositor_block_top": [{"reason": k, "count": v} for k, v in top_blocks],
        "backdrop_passes_total": sum(backdrop_vals),
        "backdrop_passes_mean": round(sum(backdrop_vals) / max(1, len(backdrop_vals)), 3) if backdrop_vals else 0.0,
        "backdrop_passes_max": max(backdrop_vals) if backdrop_vals else 0,
        "shader_passes_mean": round(sum(shader_vals) / max(1, len(shader_vals)), 3) if shader_vals else 0.0,
        "max_consecutive_drops": max_consec_drops,
        "worst_gap": gaps["worst_active_gap"],
        "worst_raw_gap": gaps["worst_raw_gap"],
        "rss_peak_mib": run["rss_peak_mib"],
        "checkpoints": run["checkpoints"],
        "probe": probe_reports[0] if probe_reports else None,
        "probes": probe_reports,
        "run_meta": run["run_meta"],
    }


def aggregate_runs(
    analyzed: list[dict[str, Any]],
    build_profile: str,
    args: argparse.Namespace,
) -> dict[str, Any]:
    valid_runs = [r for r in analyzed if r["valid"]]
    hz = round(statistics.median(r["hz"] for r in valid_runs)) if valid_runs else 0
    thread_mode = "dedicated-ui" if args.dedicated_ui else "platform-ui"
    first_meta = valid_runs[0]["run_meta"] if valid_runs else {}
    env_key = {
        "workload_version": WORKLOAD_VERSION,
        "os": sys.platform,
        "arch": platform.machine(),
        "build_profile": build_profile,
        "thread_mode": thread_mode,
        "hz_bucket": hz,
        "viewport": first_meta.get("viewport", [args.width, args.height]),
        "dpr": first_meta.get("dpr", 2.0),
        "input_layer": INPUT_LAYER,
        "seed": args.seed,
        "stress": args.stress,
    }

    def spread(key: str) -> dict[str, float]:
        vals = [float(r[key]) for r in valid_runs if r.get(key) is not None]
        if not vals:
            return {"median": 0.0, "min": 0.0, "max": 0.0}
        return {
            "median": round(statistics.median(vals), 2),
            "min": round(min(vals), 2),
            "max": round(max(vals), 2),
        }

    block_totals: dict[str, int] = {}
    for r in valid_runs:
        for entry in r.get("compositor_block_top", []):
            reason = str(entry["reason"])
            block_totals[reason] = block_totals.get(reason, 0) + int(entry["count"])
    top_blocks_agg = [
        {"reason": k, "count": v}
        for k, v in sorted(block_totals.items(), key=lambda kv: (-kv[1], kv[0]))[:8]
    ]

    return {
        "schema": "impasto-app-bench/3",
        "git_rev": git_rev(),
        "env_key": env_key,
        "all_valid": len(valid_runs) == len(analyzed) and len(analyzed) > 0,
        "runs_total": len(analyzed),
        "runs_valid": len(valid_runs),
        "summary": {
            "startup_ms": spread("startup_ms"),
            "work_p50_ms": spread("work_p50_ms"),
            "work_p95_ms": spread("work_p95_ms"),
            "work_p99_ms": spread("work_p99_ms"),
            "gap_p50_ms": spread("active_gap_p50_ms"),
            "gap_p95_ms": spread("active_gap_p95_ms"),
            "gap_p99_ms": spread("active_gap_p99_ms"),
            "gap_max_ms": spread("active_gap_max_ms"),
            "active_gap_p50_ms": spread("active_gap_p50_ms"),
            "active_gap_p95_ms": spread("active_gap_p95_ms"),
            "active_gap_p99_ms": spread("active_gap_p99_ms"),
            "active_gap_max_ms": spread("active_gap_max_ms"),
            "raw_gap_p95_ms": spread("raw_gap_p95_ms"),
            "raw_gap_max_ms": spread("raw_gap_max_ms"),
            "wake_latency_p50_ms": spread("wake_latency_p50_ms"),
            "wake_latency_p95_ms": spread("wake_latency_p95_ms"),
            "wake_latency_max_ms": spread("wake_latency_max_ms"),
            "over_pct": spread("over_pct"),
            "partial_redraw_pct": spread("partial_redraw_pct"),
            "compositor_only_pct": spread("compositor_only_pct"),
            "backdrop_passes_mean": spread("backdrop_passes_mean"),
            "backdrop_passes_max": spread("backdrop_passes_max"),
            "compositor_block_top": top_blocks_agg,
            "rss_peak_mib": spread("rss_peak_mib"),
        },
        "runs": analyzed,
    }


def evaluate_gates(
    report: dict[str, Any],
    baseline: dict[str, Any] | None,
    args: argparse.Namespace,
) -> tuple[str, list[str]]:
    if not report["all_valid"]:
        errs = [
            f"run {r['run']}: {'; '.join(r['integrity_errors'])}"
            for r in report["runs"]
            if not r["valid"]
        ]
        return "INVALID", errs

    failures: list[str] = []
    for r in report["runs"]:
        if r["work_p95_ms"] > args.budget_ms:
            failures.append(
                f"run {r['run']}: global work p95 {r['work_p95_ms']} ms > {args.budget_ms} ms"
            )
        if r["active_gap_p99_ms"] > args.active_gap_p99:
            failures.append(
                f"run {r['run']}: active gap p99 {r['active_gap_p99_ms']} ms > {args.active_gap_p99} ms"
            )
        if r["active_gap_max_ms"] > args.long_frame:
            failures.append(
                f"run {r['run']}: active gap max {r['active_gap_max_ms']} ms > {args.long_frame} ms "
                f"(context={r['worst_gap']})"
            )
        if r["wake_latency_p95_ms"] > args.wake_latency_p95:
            failures.append(
                f"run {r['run']}: wake latency p95 {r['wake_latency_p95_ms']} ms > {args.wake_latency_p95} ms"
            )
        if r["over_pct"] > args.max_over_pct:
            failures.append(
                f"run {r['run']}: over_pct {r['over_pct']}% > {args.max_over_pct}%"
            )

    if baseline is not None:
        base_startup = baseline["summary"]["startup_ms"]["median"]
        now_startup = report["summary"]["startup_ms"]["median"]
        if now_startup > base_startup + args.startup_slack:
            failures.append(
                f"startup median {now_startup} ms > baseline {base_startup} ms + {args.startup_slack} ms"
            )
        base_p95 = baseline["summary"]["work_p95_ms"]["median"]
        now_p95 = report["summary"]["work_p95_ms"]["median"]
        if now_p95 > base_p95 * 1.15 + 0.5:
            failures.append(
                f"work p95 median {now_p95} ms regressed >15%+0.5ms vs baseline {base_p95} ms"
            )

    return ("FAIL" if failures else "PASS"), failures


def baseline_key_str(env_key: dict[str, Any]) -> str:
    vp = env_key.get("viewport", [0, 0])
    return (
        f"{env_key['workload_version']}|{env_key['os']}|{env_key['arch']}|"
        f"{env_key['build_profile']}|{env_key['thread_mode']}|{env_key['hz_bucket']}Hz|"
        f"{vp[0]}x{vp[1]}@{env_key['dpr']}|{env_key['input_layer']}|"
        f"seed={env_key['seed']}|{env_key['stress']}"
    )


def write_baseline_atomic(key: str, report: dict[str, Any]) -> None:
    existing = json.loads(BASELINE.read_text(encoding="utf-8")) if BASELINE.exists() else {}
    existing[key] = {
        "git_rev": report["git_rev"],
        "env_key": report["env_key"],
        "summary": report["summary"],
    }
    BASELINE.parent.mkdir(parents=True, exist_ok=True)
    tmp = BASELINE.with_suffix(".json.tmp")
    tmp.write_text(json.dumps(existing, indent=2) + "\n", encoding="utf-8")
    os.replace(tmp, BASELINE)


def print_report(report: dict[str, Any], verdict: str, reasons: list[str]) -> None:
    ek = report["env_key"]
    s = report["summary"]
    print(
        f"[{verdict}] {ek['workload_version']} ({ek['build_profile']}, {ek['thread_mode']}, "
        f"{ek['hz_bucket']}Hz, stress={ek['stress']}, runs={report['runs_valid']}/{report['runs_total']})",
        file=sys.stderr,
    )
    print(
        f"  startup={s['startup_ms']['median']}ms ({s['startup_ms']['min']}..{s['startup_ms']['max']}) | "
        f"work p50/p95/p99={s['work_p50_ms']['median']}/{s['work_p95_ms']['median']}/{s['work_p99_ms']['median']}ms | "
        f"active_gap p95/p99/max={s['active_gap_p95_ms']['median']}/{s['active_gap_p99_ms']['median']}/{s['active_gap_max_ms']['max']}ms | "
        f"wake p95={s['wake_latency_p95_ms']['median']}ms | "
        f"over={s['over_pct']['median']}% | partial={s['partial_redraw_pct']['median']}% | "
        f"compositor={s['compositor_only_pct']['median']}% | backdrop_mean={s['backdrop_passes_mean']['median']} | "
        f"rss_peak={s['rss_peak_mib']['max']}MiB",
        file=sys.stderr,
    )
    if s.get("compositor_block_top"):
        blk_str = ", ".join(f"{b['reason']}={b['count']}" for b in s["compositor_block_top"][:5])
        print(f"  compositor_blocks: {blk_str}", file=sys.stderr)
    for r in report["runs"]:
        wg = r["worst_gap"]
        wg_str = f"{wg['gap_ms']}ms@{wg['page']}:{wg['action']}" if wg else "n/a"
        probe_str = ""
        if r.get("probe"):
            p = r["probe"]
            probe_str = (
                f" probe=[{p['trigger']} frames={p['frames_during_probe']} "
                f"comp={p['compositor_only_during_probe']} digests={p['distinct_motion_digests']} "
                f"max_boundary={p['max_boundary_gap_ms']}ms]"
            )
        print(
            f"  run {r['run']}: valid={r['valid']} frames={r['total_frames']} actions={r['actions_ok']} "
            f"inputs={r['events_sent']} work_p95={r['work_p95_ms']}ms "
            f"active_gap_p99={r['active_gap_p99_ms']}ms wake_p95={r['wake_latency_p95_ms']}ms "
            f"worst_active_gap={wg_str}{probe_str}",
            file=sys.stderr,
        )
    for reason in reasons:
        print(f"  -> {reason}", file=sys.stderr)


def main() -> int:
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("--runs", type=int, default=3)
    parser.add_argument("--stress", choices=("standard", "heavy"), default="standard")
    parser.add_argument("--seed", type=int, default=42)
    parser.add_argument("--duration", type=float, default=0.0, help="Minimum soak duration per run (s)")
    parser.add_argument("--stall", type=int, default=0, help="Startup stall regression check (ms)")
    parser.add_argument("--stall-probe", type=int, default=0, help="Mid-journey JS stall probe (ms)")
    parser.add_argument("--width", type=int, default=1220)
    parser.add_argument("--height", type=int, default=920)
    parser.add_argument("--budget-ms", type=float, default=8.33)
    parser.add_argument("--long-frame", type=float, default=50.0)
    parser.add_argument("--active-gap-p99", type=float, default=33.34)
    parser.add_argument("--wake-latency-p95", type=float, default=50.0)
    parser.add_argument("--max-over-pct", type=float, default=15.0)
    parser.add_argument("--startup-slack", type=int, default=100)
    parser.add_argument("--host", help="Explicit embedder host binary")
    parser.add_argument("--impasto", help="Explicit impasto CLI binary")
    parser.add_argument("--allow-debug", action="store_true", help="Allow debug binaries (blocks --write)")
    parser.add_argument("--dedicated-ui", action="store_true", help="Pass IMPASTO_DEDICATED_UI=1")
    parser.add_argument("--write", action="store_true", help="Atomically update baseline on PASS")
    parser.add_argument("--json", help="Write full JSON report to path")
    parser.add_argument("-v", "--verbose", action="store_true")
    args = parser.parse_args()

    if args.write and (args.allow_debug or args.stall > 0 or args.stall_probe > 0 or args.duration > 0):
        raise SystemExit(
            "--write is forbidden for debug, --stall, --stall-probe, or custom --duration runs"
        )

    check_macos_display()
    host_bin, host_profile = resolve_binary(args.host, "macos", args.allow_debug)
    impasto_bin, _ = resolve_binary(args.impasto, "impasto", args.allow_debug)

    with tempfile.TemporaryDirectory(prefix="impasto-bench-") as tmpdir:
        bundle = Path(tmpdir) / "app.js"
        pack_app(impasto_bin, bundle, args.stall, args.verbose)
        raw_runs = [
            run_once(idx + 1, host_bin, bundle, args, Path(tmpdir) / f"frames-{idx + 1}.jsonl")
            for idx in range(max(1, args.runs))
        ]

    analyzed = [analyze_run(r, args) for r in raw_runs]
    report = aggregate_runs(analyzed, host_profile, args)

    key = baseline_key_str(report["env_key"])
    baselines = json.loads(BASELINE.read_text(encoding="utf-8")) if BASELINE.exists() else {}
    baseline = baselines.get(key)
    verdict, reasons = evaluate_gates(report, baseline, args)
    report["verdict"] = verdict
    report["reasons"] = reasons
    report["baseline_key"] = key
    report["baseline_matched"] = baseline is not None

    if args.json:
        out_path = Path(args.json)
        out_path.parent.mkdir(parents=True, exist_ok=True)
        out_path.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")

    print(json.dumps(report["summary"], indent=2))
    print_report(report, verdict, reasons)

    if verdict != "PASS":
        return 1
    if args.write:
        write_baseline_atomic(key, report)
        print(f"wrote baseline [{key}] -> {BASELINE.relative_to(REPO)}", file=sys.stderr)
    return 0


if __name__ == "__main__":
    sys.exit(main())
