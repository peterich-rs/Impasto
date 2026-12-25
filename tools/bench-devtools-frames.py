#!/usr/bin/env python3
"""Soak and frame-timing harness for the Impasto DevTools desktop app."""

from __future__ import annotations

import argparse
import base64
import hashlib
import json
import os
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path
from typing import Any


ROOT = Path(__file__).resolve().parent.parent
DEFAULT_DEBUG_BIN = (
    ROOT
    / "examples/devtools-desktop/build/macos/debug/xcode/Build/Products/Debug/devtools-desktop.app/Contents/MacOS/impasto"
)
DEFAULT_RELEASE_BIN = (
    ROOT
    / "examples/devtools-desktop/build/macos/release/xcode/Build/Products/Release/devtools-desktop.app/Contents/MacOS/impasto"
)
WS_GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
BINARY_MAGIC = b"IMDT"
BINARY_HEADER_LEN = 20
PROTOCOL_VERSION = 1


def decode_imdt_frame(raw: bytes) -> tuple[int, int, bytes]:
    if len(raw) < BINARY_HEADER_LEN:
        raise RuntimeError(f"Truncated IMDT header ({len(raw)} bytes)")
    magic, version, msg_type, flags, request_id, payload_len = struct.unpack("<4sBBHQI", raw[:BINARY_HEADER_LEN])
    if magic != BINARY_MAGIC or version != PROTOCOL_VERSION:
        raise RuntimeError(f"Unexpected IMDT header: magic={magic!r}, version={version}")
    if flags != 0:
        raise RuntimeError(f"Unsupported IMDT flags: {flags:#x}")
    payload = raw[BINARY_HEADER_LEN:]
    if len(payload) != payload_len:
        raise RuntimeError(f"IMDT length mismatch: {payload_len} != {len(payload)}")
    return request_id, msg_type, payload


def ws_send_frame(sock: socket.socket, opcode: int, data: bytes, mask: bool = False) -> None:
    length = len(data)
    header = bytearray([0x80 | opcode])
    mask_bit = 0x80 if mask else 0
    if length < 126:
        header.append(mask_bit | length)
    elif length < 65536:
        header.append(mask_bit | 126)
        header.extend(struct.pack("!H", length))
    else:
        header.append(mask_bit | 127)
        header.extend(struct.pack("!Q", length))
    if mask:
        key = os.urandom(4)
        header.extend(key)
        payload = bytes(b ^ key[i & 3] for i, b in enumerate(data))
        sock.sendall(header + payload)
    else:
        sock.sendall(header + data)


def recv_exact(sock: socket.socket, n: int) -> bytes:
    buf = bytearray()
    while len(buf) < n:
        chunk = sock.recv(n - len(buf))
        if not chunk:
            raise EOFError("WebSocket closed")
        buf.extend(chunk)
    return bytes(buf)


def ws_recv(sock: socket.socket, is_server: bool = False) -> tuple[int | None, bytes | None]:
    frag_op: int | None = None
    chunks: list[bytes] = []
    while True:
        b1, b2 = recv_exact(sock, 2)
        fin = (b1 & 0x80) != 0
        op = b1 & 0x0F
        masked = (b2 & 0x80) != 0
        length = b2 & 0x7F
        if length == 126:
            length = struct.unpack("!H", recv_exact(sock, 2))[0]
        elif length == 127:
            length = struct.unpack("!Q", recv_exact(sock, 8))[0]
        mask_key = recv_exact(sock, 4) if masked else None
        payload = recv_exact(sock, length)
        if mask_key is not None:
            payload = bytes(b ^ mask_key[i & 3] for i, b in enumerate(payload))
        if op == 8:
            return None, None
        if op == 9:
            if is_server:
                ws_send_frame(sock, 10, payload, mask=False)
            continue
        if op == 10:
            continue
        if op in (1, 2):
            if fin:
                return op, payload
            frag_op = op
            chunks = [payload]
        elif op == 0 and frag_op is not None:
            chunks.append(payload)
            if fin:
                return frag_op, b"".join(chunks)


def make_frame(fid: int, t_ms: float) -> dict[str, Any]:
    return {
        "id": fid,
        "revision": 1,
        "at_ms": t_ms,
        "ui_ms": 1.8 + (fid % 7) * 0.25,
        "queue_ms": 0.35,
        "raster_ms": 1.4 + (fid % 5) * 0.2,
        "e2e_ms": 4.2 + (fid % 7) * 0.3,
        "budget_ms": 8.33,
        "work_ms": 3.5,
        "session_ms": 1.6,
        "gesture_ms": 0.08,
        "script_ms": 0.72,
        "layout_ms": 0.45,
        "record_ms": 0.38,
        "submit_ms": 0.18,
        "present_ms": 0.85,
        "presented": True,
        "present_error": None,
        "surface_present_ms": 0.28,
        "over_budget": (fid % 45 == 0),
        "compositor_only": False,
        "missed_vsync": False,
        "trigger": "vsync",
        "target_lead_ms": 3.1,
        "deadline_overrun_ms": None,
        "ui_over_budget": False,
        "raster_over_budget": False,
        "gpu_over_budget": False,
        "input_events": 0,
        "topology": "split",
        "skip_reason": None,
        "compositor_block": None,
        "in_flight_depth": 1,
        "motion_ms": 0.0,
        "dispatch_ms": 0.08,
        "timer_ms": 0.06,
        "raf_ms": 0.14,
        "callback_ms": 0.09,
        "flush_ms": 0.28,
        "flush_before_callbacks_ms": 0.18,
        "io_ms": 0.0,
        "microtask_ms": 0.04,
        "job_checkpoints_ms": [0.01, 0.01, 0.01, 0.01],
        "cleanup_ms": 0.01,
        "input_sync_layout_ms": 0.0,
        "script_sync_layout_ms": 0.0,
        "layout_cb_sync_ms": 0.0,
        "style_flush_ms": 0.12,
        "driver_ms": 0.04,
        "mutation_ms": 0.09,
        "sync_layout_ms": 0.0,
        "sync_layout_work_ms": 0.0,
        "sync_layout_count": 0,
        "layout_cb_ms": 0.03,
        "sync_ms": 0.04,
        "semantics_ms": 0.05,
        "platform_views_ms": 0.0,
        "accessibility_ms": 0.0,
        "semantics_mode": "Off",
        "semantics_nodes": 0,
        "laywork_ms": 0.42,
        "canvas_record_ms": 0.09,
        "canvas_prepare_ms": 0.08,
        "layout_passes": 1,
        "nodes_created": 0,
        "ffi_batches": 2,
        "ffi_calls": 11,
        "style_resolves": 3,
        "repaint_boundaries_dirtied": 1,
        "text_reused": 24,
        "text_shaped": 2,
        "text_ascii_fast_hits": 20,
        "canvas_ops": 14,
        "canvas_segments": 4,
        "canvas_redraws": 1,
        "canvas_reused": 3,
        "layout_cause": "none",
        "updates": 4,
        "sets": 9,
        "draws": 9,
        "passes": 1,
        "layers": 3,
        "pictures": 4,
        "picture_rebuilt": 1,
        "picture_reused": 3,
        "textures": 2,
        "atlas_entries": 64,
        "atlas_hits": 62,
        "repainted_view_count": 2,
        "vertex_bytes": 4096,
        "uniform_bytes": 1024,
        "stop_bytes": 0,
        "extra_bytes": 0,
        "mesh_upload_bytes": 2048,
        "atlas_upload_bytes": 0,
        "gpu": {
            "state": "ready",
            "generation": 1,
            "frame_span_us": 1150.0,
            "passes_sum_us": 1150.0,
            "passes": None,
        },
        "runtime_sample": None,
        "picture_prepare_ms": 0.35,
        "glyph_prepare_ms": 0.09,
        "compose_ms": 0.18,
        "encode_ms": 0.25,
        "raster_flush_ms": 0.08,
        "queue_submit_ms": 0.09,
        "acquire_ms": 0.08,
        "atlas_misses": 0,
        "atlas_evictions": 0,
        "atlas_bytes": 262144,
        "external_direct_import": 0,
        "external_gpu_convert": 0,
        "external_cpu_readback": 0,
        "external_rejected": 0,
        "image_resident_bytes": 0,
        "offscreen_peak_bytes": 0,
        "offscreen_passes": 0,
        "backdrop_passes": 0,
        "direct_present": True,
        "partial_redraw": False,
        "damage_area_pct": 100.0,
        "picture_cache_hits": 0,
        "picture_cache_misses": 0,
        "picture_cache_promotions": 0,
        "picture_cache_evictions": 0,
        "picture_cache_bytes": 0,
        "picture_cache_peak_bytes": 0,
        "promotion_alloc_bytes": 0,
        "shadow_cache_bytes": 0,
        "backing_texture_bytes": 0,
        "pictures_replayed": 0,
        "commands_replayed": 0,
        "layers_culled": 0,
        "unbounded_glyph_runs": 0,
    }


def pct(values: list[float], p: float) -> float:
    if not values:
        return 0.0
    s = sorted(values)
    idx = min(len(s) - 1, max(0, int((len(s) - 1) * p)))
    return s[idx]


def count_tree_nodes(node: dict[str, Any] | None) -> int:
    if not node:
        return 0
    total = 1
    for child in node.get("children") or []:
        total += count_tree_nodes(child)
    return total


def find_text(node: dict[str, Any] | None, needle: str) -> bool:
    if not node:
        return False
    for field in ("text", "accessibilityLabel", "label"):
        val = node.get(field)
        if isinstance(val, str) and needle in val:
            return True
    return any(find_text(child, needle) for child in (node.get("children") or []))


def ensure_display_awake(seconds: int) -> subprocess.Popen[bytes]:
    caff = subprocess.Popen(
        ["caffeinate", "-u", "-d", "-i", "-t", str(max(10, seconds))],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    deadline = time.time() + 4.0
    while time.time() < deadline:
        res = subprocess.run(
            [sys.executable, str(ROOT / "tools/control-impasto"), "doctor", "--cli-only"],
            capture_output=True,
            text=True,
        )
        if res.returncode == 0:
            try:
                doc = json.loads(res.stdout)
                disp = doc.get("display") or {}
                if not disp.get("asleep") and disp.get("active"):
                    return caff
            except json.JSONDecodeError:
                pass
        time.sleep(0.25)
    caff.terminate()
    try:
        caff.wait(timeout=2)
    except subprocess.TimeoutExpired:
        caff.kill()
    raise RuntimeError("macOS display stayed asleep; CADisplayLink will not tick")


def summarize_bucket(entries: list[dict[str, Any]]) -> dict[str, Any]:
    active = [f for f in entries if f.get("ui_ms", 0.0) > 0.02]
    ui_vals = [f["ui_ms"] for f in active]
    fields = [
        "ui_ms",
        "script_ms",
        "flush_ms",
        "flush_before_callbacks_ms",
        "cleanup_ms",
        "style_flush_ms",
        "layout_ms",
        "laywork_ms",
        "layout_cb_ms",
        "driver_ms",
        "canvas_record_ms",
        "canvas_prepare_ms",
        "record_ms",
        "submit_ms",
        "semantics_ms",
        "accessibility_ms",
        "raster_ms",
        "nodes_created",
        "style_resolves",
        "sets",
        "ffi_calls",
        "updates",
        "text_shaped",
        "text_reused",
        "canvas_redraws",
        "canvas_ops",
        "picture_rebuilt",
    ]
    means = {
        k: round(sum(float(f.get(k, 0.0)) for f in active) / max(1, len(active)), 3)
        for k in fields
    }
    missed_vsync = sum(1 for f in entries if f.get("missed_vsync"))
    return {
        "total_frames": len(entries),
        "active_frames": len(active),
        "missed_vsync": missed_vsync,
        "ui_p50_ms": round(pct(ui_vals, 0.50), 3),
        "ui_p95_ms": round(pct(ui_vals, 0.95), 3),
        "ui_max_ms": round(max(ui_vals) if ui_vals else 0.0, 3),
        "means": means,
    }


def run_soak(binary: Path, page: str, duration: float, batch_ms: int, frames_per_batch: int) -> dict[str, Any]:
    if not binary.exists():
        raise FileNotFoundError(f"DevTools binary not found: {binary}")

    run_dir = Path(tempfile.mkdtemp(prefix="impasto-dt-bench-"))
    disc_dir = run_dir / "devtools"
    sess_dir = disc_dir / "sessions"
    sess_dir.mkdir(parents=True, mode=0o700)
    os.chmod(disc_dir, 0o700)
    os.chmod(sess_dir, 0o700)

    stop_ev = threading.Event()
    mock_token = "a" * 64
    srv = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    srv.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    srv.bind(("127.0.0.1", 0))
    mock_port = srv.getsockname()[1]
    srv.listen(4)
    srv.settimeout(0.1)

    session_info = {
        "app_name": "BenchTarget",
        "platform": "macos",
        "os": "macOS",
        "framework_version": "0.1",
        "pid": os.getpid(),
        "width": 1280,
        "height": 800,
        "dpr": 2.0,
        "refresh_rate": 120.0,
        "topology": "split",
        "telemetry_profile": "counters",
    }

    mock_stats = {"sent_frames": 0}

    def mock_server() -> None:
        while not stop_ev.is_set():
            try:
                conn, _ = srv.accept()
            except socket.timeout:
                continue
            except OSError:
                break
            try:
                req = b""
                while b"\r\n\r\n" not in req:
                    chunk = conn.recv(4096)
                    if not chunk:
                        break
                    req += chunk
                key = ""
                for line in req.decode("utf-8", "replace").split("\r\n"):
                    if line.lower().startswith("sec-websocket-key:"):
                        key = line.split(":", 1)[1].strip()
                acc = base64.b64encode(hashlib.sha1((key + WS_GUID).encode()).digest()).decode()
                conn.sendall(
                    (
                        "HTTP/1.1 101 Switching Protocols\r\n"
                        "Upgrade: websocket\r\nConnection: Upgrade\r\n"
                        f"Sec-WebSocket-Accept: {acc}\r\n\r\n"
                    ).encode()
                )
                conn.settimeout(0.02)
                subscribed = False
                fid = 1
                t0 = time.monotonic()
                next_push = t0
                interval_s = batch_ms / 1000.0
                while not stop_ev.is_set():
                    try:
                        op, payload = ws_recv(conn, is_server=True)
                        if op == 1 and payload is not None:
                            msg = json.loads(payload)
                            mid = msg.get("id")
                            method = msg.get("method")
                            if method == "authenticate":
                                reply = {
                                    "version": PROTOCOL_VERSION,
                                    "session": session_info,
                                    "capabilities": [],
                                }
                            elif method == "session.info":
                                reply = session_info
                            elif method == "subscribe":
                                subscribed = True
                                reply = {}
                            else:
                                reply = {}
                            ws_send_frame(
                                conn,
                                1,
                                json.dumps({"jsonrpc": "2.0", "id": mid, "result": reply}).encode(),
                            )
                        elif op is None:
                            break
                    except socket.timeout:
                        pass
                    now = time.monotonic()
                    if subscribed and now >= next_push:
                        next_push += interval_s
                        if next_push < now:
                            next_push = now + interval_s
                        t_ms = (now - t0) * 1000.0
                        entries = [
                            make_frame(fid + i, t_ms - (frames_per_batch - 1 - i) * 16.66)
                            for i in range(frames_per_batch)
                        ]
                        fid += frames_per_batch
                        mock_stats["sent_frames"] += frames_per_batch
                        ws_send_frame(
                            conn,
                            1,
                            json.dumps(
                                {
                                    "jsonrpc": "2.0",
                                    "method": "stream.batch",
                                    "params": {
                                        "frames": {
                                            "revision": fid,
                                            "reset": False,
                                            "sampled_at_ms": t_ms,
                                            "entries": entries,
                                        }
                                    },
                                }
                            ).encode(),
                        )
            except Exception:
                pass
            finally:
                conn.close()

    srv_thread = threading.Thread(target=mock_server, daemon=True)
    srv_thread.start()

    mock_reg = sess_dir / f"{os.getpid()}-{mock_port}.json"
    mock_reg.write_text(
        json.dumps(
            {
                "pid": os.getpid(),
                "appName": "BenchTarget",
                "platform": "macos",
                "port": mock_port,
                "token": mock_token,
                "protocolVersion": PROTOCOL_VERSION,
                "startedAtMs": int(time.time() * 1000),
            }
        )
    )
    os.chmod(mock_reg, 0o600)

    env = os.environ.copy()
    env["IMPASTO_DEVTOOLS"] = "1"
    env["IMPASTO_DEVTOOLS_DISCOVERY_DIR"] = str(disc_dir)
    env["IMPASTO_DEVTOOLS_PAGE"] = page
    log_path = run_dir / "devtools.log"
    log_file = log_path.open("w+")
    proc = subprocess.Popen(
        [str(binary), "--attach", str(os.getpid())],
        env=env,
        stdout=log_file,
        stderr=subprocess.STDOUT,
    )

    try:
        def find_dt_reg() -> Path | None:
            matches = sorted(sess_dir.glob(f"{proc.pid}-*.json"))
            if matches:
                return matches[0]
            legacy = sess_dir / f"{proc.pid}.json"
            return legacy if legacy.exists() else None

        dt_reg = find_dt_reg()
        deadline = time.time() + 12.0
        while dt_reg is None and time.time() < deadline:
            if proc.poll() is not None:
                raise RuntimeError(f"devtools-desktop exited early ({proc.returncode}): {log_path.read_text()[-1000:]}")
            time.sleep(0.05)
            dt_reg = find_dt_reg()
        if dt_reg is None:
            raise TimeoutError("devtools-desktop did not write DevTools registration")

        info = json.loads(dt_reg.read_text())
        sock = socket.create_connection(("127.0.0.1", info["port"]), timeout=5.0)
        key = base64.b64encode(os.urandom(16)).decode()
        sock.sendall(
            (
                f"GET /devtools HTTP/1.1\r\nHost: 127.0.0.1:{info['port']}\r\n"
                f"Upgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\n"
                "Sec-WebSocket-Version: 13\r\n\r\n"
            ).encode()
        )
        resp = b""
        while b"\r\n\r\n" not in resp:
            resp += sock.recv(4096)

        req_id = 0
        errors_seen: list[Any] = []
        frames_stream: list[tuple[float, dict[str, Any]]] = []

        def drain_until_id(target_id: int) -> Any:
            while True:
                op, payload = ws_recv(sock)
                if op == 1 and payload is not None:
                    msg = json.loads(payload)
                    if msg.get("id") == target_id:
                        if "error" in msg and msg["error"] is not None:
                            raise RuntimeError(f"RPC error: {msg['error']}")
                        return msg.get("result")
                    if msg.get("method") == "stream.batch":
                        params = msg.get("params") or {}
                        if "errors" in params:
                            errors_seen.extend(params["errors"].get("entries") or [])
                elif op == 2 and payload is not None:
                    frame_id, _msg_type, data = decode_imdt_frame(payload)
                    if frame_id == target_id:
                        return json.loads(data.decode("utf-8"))

        def rpc(method: str, params: dict[str, Any] | None = None) -> Any:
            nonlocal req_id
            req_id += 1
            rid = req_id
            ws_send_frame(
                sock,
                1,
                json.dumps({"jsonrpc": "2.0", "id": rid, "method": method, "params": params or {}}).encode(),
                mask=True,
            )
            return drain_until_id(rid)

        rpc("authenticate", {"token": info["token"], "version": PROTOCOL_VERSION})
        sub_res = rpc("subscribe", {"channels": ["frames", "errors"], "cursors": {}})
        warmup_entries: list[dict[str, Any]] = list((sub_res.get("frames") or {}).get("entries") or [])

        # Warm up 2.0s while target streams frames, then GC so baseline retention is clean.
        sock.settimeout(0.1)
        t_warm = time.monotonic()
        while time.monotonic() - t_warm < 2.0:
            try:
                op, payload = ws_recv(sock)
                if op == 1 and payload is not None:
                    msg = json.loads(payload)
                    if msg.get("method") == "stream.batch":
                        params = msg.get("params") or {}
                        if "errors" in params:
                            errors_seen.extend(params["errors"].get("entries") or [])
                        if "frames" in params:
                            warmup_entries.extend(params["frames"].get("entries") or [])
            except socket.timeout:
                pass

        sock.settimeout(5.0)
        rpc("js.run_gc")
        start_mem = rpc("js.memory_detail")
        start_res = rpc("js.resources")
        snap = rpc("view.snapshot", {"max_nodes": 5000})
        root = (snap or {}).get("root")
        on_frames_page = find_text(root, "Frame strip") or find_text(root, "Frames")
        start_nodes = count_tree_nodes(root)

        frames_stream.clear()
        sock.settimeout(0.1)
        t_start = time.monotonic()
        next_wake_pulse = t_start + 10.0
        wake_procs: list[subprocess.Popen[bytes]] = []
        try_inner = True
        while try_inner:
            now_mono = time.monotonic()
            elapsed = now_mono - t_start
            if elapsed >= duration:
                break
            if now_mono >= next_wake_pulse:
                next_wake_pulse = now_mono + 10.0
                wake_procs = [wp for wp in wake_procs if wp.poll() is None]
                wake_procs.append(
                    subprocess.Popen(["caffeinate", "-u", "-t", "2"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
                )
            try:
                op, payload = ws_recv(sock)
                if op == 1 and payload is not None:
                    msg = json.loads(payload)
                    if msg.get("method") == "stream.batch":
                        params = msg.get("params") or {}
                        if "errors" in params:
                            errors_seen.extend(params["errors"].get("entries") or [])
                        if "frames" in params:
                            now_rel = time.monotonic() - t_start
                            for entry in params["frames"].get("entries") or []:
                                frames_stream.append((now_rel, entry))
            except socket.timeout:
                pass

        sock.settimeout(5.0)
        rpc("js.run_gc")
        end_mem = rpc("js.memory_detail")
        end_res = rpc("js.resources")
        end_snap = rpc("view.snapshot", {"max_nodes": 5000})
        end_nodes = count_tree_nodes((end_snap or {}).get("root"))
        sock.close()

        bucket_size = 5.0
        num_buckets = max(1, int(duration // bucket_size))
        buckets = []
        for idx in range(num_buckets):
            lo = idx * bucket_size
            hi = (idx + 1) * bucket_size
            subset = [entry for t, entry in frames_stream if lo <= t < hi]
            buckets.append({"window": f"{int(lo)}-{int(hi)}s", **summarize_bucket(subset)})

        all_entries = [entry for _, entry in frames_stream]
        return {
            "binary": str(binary),
            "page": page,
            "on_frames_page": on_frames_page,
            "duration_s": duration,
            "mock_sent_frames": mock_stats["sent_frames"],
            "errors": len(errors_seen),
            "warmup": summarize_bucket(warmup_entries),
            "overall": summarize_bucket(all_entries),
            "buckets": buckets,
            "start_nodes": start_nodes,
            "end_nodes": end_nodes,
            "start_mem": start_mem,
            "end_mem": end_mem,
            "start_resources": start_res,
            "end_resources": end_res,
        }
    finally:
        stop_ev.set()
        for wp in locals().get("wake_procs", []):
            if wp.poll() is None:
                wp.terminate()
            try:
                wp.wait(timeout=1)
            except subprocess.TimeoutExpired:
                wp.kill()
        proc.terminate()
        try:
            proc.wait(timeout=3)
        except subprocess.TimeoutExpired:
            proc.kill()
        log_file.close()
        srv.close()
        shutil.rmtree(run_dir, ignore_errors=True)


def print_report(report: dict[str, Any]) -> None:
    ov = report["overall"]
    sm = report["start_mem"]
    em = report["end_mem"]
    print(
        f"binary={report['binary']} on_frames={report['on_frames_page']} errors={report['errors']} "
        f"mock_sent={report['mock_sent_frames']} frames={ov['active_frames']}/{ov['total_frames']} "
        f"missed_vsync={ov['missed_vsync']}"
    )
    m = ov["means"]
    print(
        f"overall ui_ms: p50={ov['ui_p50_ms']} p95={ov['ui_p95_ms']} max={ov['ui_max_ms']} "
        f"(script={m['script_ms']} flush={m['flush_ms']} style_flush={m['style_flush_ms']} "
        f"layout={m['layout_ms']} laywork={m['laywork_ms']} "
        f"canvas_rec={m['canvas_record_ms']} canvas_prep={m['canvas_prepare_ms']} "
        f"record={m['record_ms']} submit={m['submit_ms']} sem={m['semantics_ms']} raster={m['raster_ms']} "
        f"rebuilt={m['picture_rebuilt']} redraws={m['canvas_redraws']} shaped={m['text_shaped']})"
    )
    print(
        f"nodes: {report['start_nodes']} -> {report['end_nodes']} | "
        f"js_used: {sm.get('memory_used_size')} -> {em.get('memory_used_size')} | "
        f"objs: {sm.get('obj_count')} -> {em.get('obj_count')} | "
        f"strs: {sm.get('str_count')} -> {em.get('str_count')} | "
        f"shapes: {sm.get('shape_count')} -> {em.get('shape_count')}"
    )
    for b in report["buckets"]:
        bm = b["means"]
        print(
            f"  {b['window']:>7s}: n={b['active_frames']:3d} ui_p50={b['ui_p50_ms']:5.2f} p95={b['ui_p95_ms']:5.2f} "
            f"script={bm['script_ms']:4.2f} flush={bm['flush_ms']:4.2f} style={bm['style_flush_ms']:4.2f} "
            f"layout={bm['layout_ms']:4.2f} crecord={bm['canvas_record_ms']:4.2f} cprep={bm['canvas_prepare_ms']:4.2f} "
            f"rec={bm['record_ms']:4.2f} sub={bm['submit_ms']:4.2f} new={bm['nodes_created']:4.1f} "
            f"reb={bm['picture_rebuilt']:4.1f} drw={bm['canvas_redraws']:4.1f} shp={bm['text_shaped']:4.1f}"
        )


def main() -> int:
    parser = argparse.ArgumentParser(description="Benchmark and soak-test Impasto DevTools Frames tab.")
    parser.add_argument(
        "--bin",
        type=Path,
        default=DEFAULT_DEBUG_BIN,
        help="Path to devtools-desktop macOS binary (must have devtools-server enabled, e.g. debug build)",
    )
    parser.add_argument("--page", default="frame", help="Initial page (IMPASTO_DEVTOOLS_PAGE)")
    parser.add_argument("--duration", type=float, default=35.0, help="Soak duration in seconds")
    parser.add_argument("--runs", type=int, default=1, help="Number of soak runs (prints median and min-max)")
    parser.add_argument("--batch-ms", type=int, default=80, help="Mock stream interval in ms")
    parser.add_argument("--frames-per-batch", type=int, default=5, help="Mock frames per batch (~62.5 fps default)")
    parser.add_argument("--out", type=Path, default=None, help="Optional JSON output file")
    args = parser.parse_args()

    binary = args.bin
    caff = ensure_display_awake(int((args.duration + 20) * max(1, args.runs)))
    try:
        runs = [run_soak(binary, args.page, args.duration, args.batch_ms, args.frames_per_batch) for _ in range(max(1, args.runs))]
    finally:
        caff.terminate()
        try:
            caff.wait(timeout=2)
        except subprocess.TimeoutExpired:
            caff.kill()

    if len(runs) == 1:
        output_doc: dict[str, Any] = runs[0]
        print_report(runs[0])
    else:
        p50s = sorted(r["overall"]["ui_p50_ms"] for r in runs)
        p95s = sorted(r["overall"]["ui_p95_ms"] for r in runs)
        med_idx = len(runs) // 2
        summary = {
            "runs": len(runs),
            "ui_p50_median_ms": p50s[med_idx],
            "ui_p50_range_ms": [p50s[0], p50s[-1]],
            "ui_p95_median_ms": p95s[med_idx],
            "ui_p95_range_ms": [p95s[0], p95s[-1]],
        }
        output_doc = {"summary": summary, "runs": runs}
        for i, run in enumerate(runs, 1):
            print(f"=== Run {i}/{len(runs)} ===")
            print_report(run)
        print(
            f"SUMMARY ({len(runs)} runs): ui_p50 median={summary['ui_p50_median_ms']} ms "
            f"(range {summary['ui_p50_range_ms'][0]}..{summary['ui_p50_range_ms'][1]}), "
            f"ui_p95 median={summary['ui_p95_median_ms']} ms "
            f"(range {summary['ui_p95_range_ms'][0]}..{summary['ui_p95_range_ms'][1]})"
        )

    if args.out:
        args.out.parent.mkdir(parents=True, exist_ok=True)
        args.out.write_text(json.dumps(output_doc, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
