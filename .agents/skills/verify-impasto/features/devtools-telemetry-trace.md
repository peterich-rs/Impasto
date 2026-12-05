# DevTools telemetry and trace

DevTools telemetry and trace exposes an authenticated loopback WebSocket v2 endpoint (`ws://127.0.0.1:<port>/devtools`) inside debug macOS hosts, streaming frame and error channels, returning binary `IMDT` view/layer payloads, and exporting `.pftrace` Perfetto recordings.

## Sub-features

- `devtools-auth` accepts v2 token authentication without an `Origin` header and rejects missing/invalid tokens.
- `devtools-streams` subscribes to `frames` and `errors` channels and queries `session.info` and `telemetry.set_profile`.
- `devtools-frame-layers` fetches `frame.layer_tree` and `view.repaint_leaderboard` plus JS memory/resource inspection (`js.memory_detail`, `js.resources`).
- `devtools-pftrace` records a bounded capture (`trace.start` -> `trace.stop`) and exports a binary Perfetto `.pftrace` file (`trace.export_pftrace`).

## How to get to it (user POV)

- Launch any debug Impasto app with `impasto run --devtools` or attach standalone DevTools via `impasto devtools` (`examples/devtools-desktop`).
- Export a startup Perfetto trace directly with `IMPASTO_TRACE=/tmp/trace.pftrace just host` or capture interactively from DevTools (`trace.start` / `trace.stop` / `trace.export_pftrace`).

## Driving it with control-impasto

Preconditions:

- The macOS main display is awake and unlocked (`CGDisplayIsAsleep == 0`, `CGDisplayIsActive == 1`) so `CADisplayLink` ticks frames.
- `control-impasto build --app gallery` is built and `control-impasto launch --run-id "$RUN_ID" --app gallery` is running.
- `control-impasto doctor --run-id "$RUN_ID"` returns `"ok": true`.
- `EVIDENCE="/tmp/impasto-verify-evidence/$RUN_ID/devtools-telemetry-trace"`.

- **Session & profile.** Query session metadata and switch telemetry profile to `counters`. Run `.agents/skills/verify-impasto/scripts/control-impasto rpc --run-id "$RUN_ID" session.info --out "$EVIDENCE/session-info.json"` and `.agents/skills/verify-impasto/scripts/control-impasto rpc --run-id "$RUN_ID" telemetry.set_profile '{"profile":"counters","repaint_tracking":true}'`. Both succeed with exit code `0` and `telemetry.set_profile` returns `true`.
- **Layer tree (binary IMDT).** Fetch the retained `LayerTree` binary payload decoded via `IMDT` header. Run `.agents/skills/verify-impasto/scripts/control-impasto rpc --run-id "$RUN_ID" frame.layer_tree --out "$EVIDENCE/layer-tree.json"`. Exit code `0`, `kind` reports `ViewSnapshot`, and `$EVIDENCE/layer-tree.json` contains `frame_id`, `layers`, and `pictures`.
- **JS runtime inspection.** Query QuickJS heap and active resources. Run `.agents/skills/verify-impasto/scripts/control-impasto rpc --run-id "$RUN_ID" js.memory_detail --out "$EVIDENCE/js-memory.json"` and `.agents/skills/verify-impasto/scripts/control-impasto rpc --run-id "$RUN_ID" js.resources --out "$EVIDENCE/js-resources.json"`. Both exit `0` and produce non-empty JSON objects.
- **Perfetto `.pftrace` recording.** Record 1.5s of frames and export `.pftrace`. Run `.agents/skills/verify-impasto/scripts/control-impasto trace --run-id "$RUN_ID" --duration-ms 1500 --detail stages --out "$EVIDENCE/capture.pftrace"`. Exit code `0`, JSON prints `capture_id` and `bytes > 0`, and `$EVIDENCE/capture.pftrace` exists on disk as a non-empty binary file.
- **Auth rejection guard.** Confirm an unauthenticated/bad-token handshake is rejected (`-32001`). Run `python3 -c 'import json, pathlib, sys; sys.path.insert(0, ".agents/skills/verify-impasto/scripts"); import importlib.util, importlib.machinery; loader=importlib.machinery.SourceFileLoader("ctrl",".agents/skills/verify-impasto/scripts/control-impasto"); spec=importlib.util.spec_from_loader("ctrl", loader); m=importlib.util.module_from_spec(spec); loader.exec_module(m); meta=json.loads(pathlib.Path("/tmp/impasto-verify-run-'$RUN_ID'/run.json").read_text()); ws=m.LoopbackWebSocket("127.0.0.1", int(meta["port"])); ws.rpc("authenticate", {"version":2,"token":"0"*64})'` (expect non-zero exit with `-32001`). Exit code is `1` and stderr reports `authentication failed`.

## Gotchas

- `control-impasto launch` fails fast when the macOS screen is locked or asleep (`CGDisplayIsAsleep == 1` / `CGDisplayIsActive == 0`), because `CADisplayLink` will not advance frame counters or produce trace frames.
- `crates/embedder/common/src/diagnostics/discovery.rs` requires `IMPASTO_DEVTOOLS_DISCOVERY_DIR` and its `sessions/` subdirectory to have strict Unix permissions `0o700`; any looser umask causes registration to fail silently with a warning log.
- `crates/embedder/common/src/diagnostics/remote.rs` rejects WebSocket handshakes with `403 Forbidden` if an `Origin` header other than `"null"` is sent, and limits concurrent clients to `CLIENT_LIMIT = 4`. Always close connections promptly after each RPC.
- `js.eval` is disabled (`-32601`) unless the host was started in debug mode with `IMPASTO_DEVTOOLS_EVAL=1` (`launch --eval`). Never rely on `js.eval` as proof of user-facing behavior.
- If a window has not rendered a new frame after `trace.start`, `frames` in the capture summary can be `0` until a frame is driven (for example by `view.set_overlay` or an active animation).
