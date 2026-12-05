---
name: verify-impasto
description: "Drive and verify Impasto end to end on macOS: launch the native Metal host (embedder-macos), drive authenticated DevTools v2 WebSocket telemetry/view inspection and one-shot frame captures, and exercise the impasto CLI and headless/GPU Solid test runner. Use when proving Impasto UI rendering, deep-link routing, DevTools traces, CLI scaffolding/bundling, or runtime regressions."
---

# Verify Impasto

This project-local skill drives Impasto the way a user runs and inspects it on macOS: via the native AppKit + Metal desktop host (`target/debug/macos` from `embedder-macos`), the authenticated loopback DevTools v2 WebSocket transport (`ws://127.0.0.1:<port>/devtools`), one-shot Metal inspection (`IMPASTO_INSPECT`), and the `impasto` developer CLI (`target/debug/impasto`).

Read [`features/README.md`](features/README.md) before driving the app, then follow the matching feature recipe.

## Surfaces

- **Primary (macOS desktop host + DevTools v2 + `impasto` CLI):**
  - Native desktop window host [`target/debug/macos`](../../../../crates/embedder/macos/src/lib.rs) running packed TSX/JS apps (`examples/gallery-solid`) over Metal and AppKit, exposing DevTools v2 JSON-RPC + binary `IMDT` streams and one-shot `IMPASTO_INSPECT` captures (`frame.png` + `frame.json`).
  - Developer CLI [`target/debug/impasto`](../../../../crates/cli/src/main.rs) covering toolchain diagnostics (`doctor`, `devices`), project scaffolding (`create`, `sync`, `analyze`, `clean`), bundling & symbolication (`pack`, `build bundle`, `symbolicate`), and real QuickJS + Solid 2.0 + Taffy + Parley interactive/GPU tests (`impasto test`, `impasto test --gpu`; note `--gpu` requires building `cli` with `--features headless-gpu`, whereas `control-impasto build` builds default Cargo features matching `justfile`).
- **Accessibility / synthetic mouse note:** Do **not** depend on macOS System Events / UI scripting to synthesize OS clicks when `AXIsProcessTrusted()` is `false` on headless or non-TCC-authorized agent runners. Real interactive UI journeys (clicks, drags, text input, route pushes/pops, keyboard/IME actions) run deterministically through `impasto test` (`impasto:test` runtime), while real AppKit/Metal rendering, deep links (`--url impasto://...`), live DevTools RPCs, and `.pftrace` captures run directly on `target/debug/macos`.
- **Secondary surfaces (not driven by `control-impasto`):**
  - Out-of-process DevTools desktop client: `just devtools-desktop` or `impasto devtools`.
  - iOS Simulator: `just ios-build-check` and `just ios-sim-test --debug --udid <UDID>`.
  - Android device/emulator: `just android-build-check` and `just android-device-test`.

## Launch

Always set a unique `RUN_ID` per verification session so state and discovery registrations never collide with other runs or a developer's interactive session:

```sh
export RUN_ID="verify-$(date +%s)-$$"
```

1. **Build binaries and pack example bundles (once per code change):**

```sh
.agents/skills/verify-impasto/scripts/control-impasto build --app gallery
```

2. **Start a live isolated macOS host instance:**

```sh
.agents/skills/verify-impasto/scripts/control-impasto launch --run-id "$RUN_ID" --app gallery
```

`launch` requires an awake, unlocked macOS display (`CGDisplayIsAsleep == 0`, `CGDisplayIsActive == 1`) because `embedder-macos` drives rendering via AppKit `CADisplayLink`, which does not tick while the screen is asleep or locked. `launch` (and `capture`) run a fast CoreGraphics preflight and fail immediately instead of hanging if the display is asleep or inactive. CLI and headless QuickJS journeys (`doctor --cli-only`, `app-scaffold-and-check`, `release-bundle-and-symbolicate`, `impasto test`) run without an awake display.

`launch` spawns `target/debug/macos` detached in its own session with:
- `IMPASTO_DEVTOOLS=1`
- `IMPASTO_DEVTOOLS_DISCOVERY_DIR=/tmp/impasto-verify-run-$RUN_ID/devtools` (created with mode `0700`, as required by `crates/embedder/common/src/diagnostics/discovery.rs`)
- stdout/stderr logged to `/tmp/impasto-verify-run-$RUN_ID/host.log`
- optional `--url "impasto://<route>"`, `--width`, `--height`, `--script`, `--assets`, or `--eval` (`IMPASTO_DEVTOOLS_EVAL=1`).

**Readiness contract:** `launch` does **not** treat process start or TCP bind as ready. It waits until:
1. `<discovery_dir>/sessions/<pid>.json` exists with matching `pid`.
2. Loopback DevTools v2 WebSocket (`ws://127.0.0.1:<port>/devtools`, no `Origin` header) authenticates with the run's token.
3. `session.info` matches `pid`, `subscribe` on `["frames","errors"]` reports zero startup errors, and `view.snapshot` returns a non-null `root` with rendered frames or non-zero layout bounds (`w > 0`).

If `launch` fails or times out, it terminates the spawned PID and cleans up `/tmp/impasto-verify-run-$RUN_ID/` automatically before exiting non-zero.

**Isolation rule:** `launch` checks `/tmp/impasto-verify-run-$RUN_ID/run.json` and refuses to double-drive if that `RUN_ID` still has a live `macos` PID. Never drive an instance your run did not start, and never share a discovery directory with user sessions.

3. **Short-lived CLI and one-shot capture runs:**
   - `control-impasto capture` invokes `target/debug/macos` once with `IMPASTO_INSPECT=<out_dir>` and `IMPASTO_DEVTOOLS=0` (cannot collide with any live DevTools host), waits for exit code `0`, and verifies `frame.png` + `frame.json`.
   - `control-impasto cli` invokes `target/debug/impasto` directly in a specified `--cwd` (use `/tmp/impasto-verify-run-$RUN_ID/work` for disposable scaffolding).

## Doctor

Run this read-only health check before driving a live host, and immediately after any unexpected failure:

```sh
.agents/skills/verify-impasto/scripts/control-impasto doctor --run-id "$RUN_ID"
```

What it verifies (exits `0` only if every check passes):
- `target/debug/impasto` and `target/debug/macos` exist and are executable.
- CoreGraphics main display state (`display.{id,asleep,active}`) is included in the JSON output for both live-host and `--cli-only` checks so locked/asleep display blockers are immediately visible.
- `/tmp/impasto-verify-run-$RUN_ID/run.json` exists, `pid` is alive and `ps -p <pid> -o comm=` resolves to `macos`, and `git_rev_matches` is reported against current `HEAD`.
- `<discovery_dir>/sessions/<pid>.json` exists with matching `pid`.
- Fresh DevTools v2 WebSocket authentication succeeds, `session.info.pid == pid`, `subscribe` reports `errors == 0`, and `view.snapshot` returns a non-null `root`.

For CLI-only verification without a live window host:

```sh
.agents/skills/verify-impasto/scripts/control-impasto doctor --cli-only
```

## Drive

All driving uses `.agents/skills/verify-impasto/scripts/control-impasto` and stable handles (route URLs `impasto://<route>`, DevTools v2 RPC method names, scene text/roles, and CLI subcommands):

- **Scene & view tree inspection (live host):**
  ```sh
  .agents/skills/verify-impasto/scripts/control-impasto snapshot --run-id "$RUN_ID" --out "/tmp/impasto-verify-evidence/$RUN_ID/<feature>/snapshot.json"
  .agents/skills/verify-impasto/scripts/control-impasto rpc --run-id "$RUN_ID" view.layout_issues --out "/tmp/impasto-verify-evidence/$RUN_ID/<feature>/layout-issues.json"
  .agents/skills/verify-impasto/scripts/control-impasto rpc --run-id "$RUN_ID" view.probe '{"x":200,"y":120}' --out "/tmp/impasto-verify-evidence/$RUN_ID/<feature>/probe.json"
  .agents/skills/verify-impasto/scripts/control-impasto rpc --run-id "$RUN_ID" frame.layer_tree --out "/tmp/impasto-verify-evidence/$RUN_ID/<feature>/layer-tree.json"
  ```
- **Perfetto `.pftrace` & JS runtime telemetry (live host):**
  ```sh
  .agents/skills/verify-impasto/scripts/control-impasto trace --run-id "$RUN_ID" --duration-ms 1500 --detail stages --out "/tmp/impasto-verify-evidence/$RUN_ID/<feature>/trace.pftrace"
  .agents/skills/verify-impasto/scripts/control-impasto rpc --run-id "$RUN_ID" js.memory_detail --out "/tmp/impasto-verify-evidence/$RUN_ID/<feature>/js-memory.json"
  ```
- **One-shot Metal visual + timing capture:**
  ```sh
  .agents/skills/verify-impasto/scripts/control-impasto capture --app gallery --width 430 --height 932 --out "/tmp/impasto-verify-evidence/$RUN_ID/<feature>/capture"
  ```
  Deep-link variant (note the two slashes after `impasto:`): `--url "impasto://stock/00700.HK"`.
- **Interactive Solid/QuickJS test suite & CLI commands:**
  ```sh
  .agents/skills/verify-impasto/scripts/control-impasto cli --log "/tmp/impasto-verify-evidence/$RUN_ID/<feature>/cli.log" -- --project examples/gallery-solid test tests/quotes.interactions.test.ts
  ```

## Evidence

Store all proof artifacts under `/tmp/impasto-verify-evidence/$RUN_ID/<feature>/` (outside `/tmp/impasto-verify-run-$RUN_ID/` so teardown never deletes evidence).

Proof standards:
- **Real user path:** Drive real launched binaries, CLI commands, deep-link URLs, and `impasto:test` interaction specs. Do **not** use `--eval` / `js.eval` to mutate state or prove user behavior; `js.eval` is diagnostic-only and requires `IMPASTO_DEVTOOLS_EVAL=1`.
- **Action and resulting state:** Capture both the invoked command/action and the resulting visible/structured state (`view.snapshot`, `frame.png`, `frame.json`, CLI stdout + exit code).
- **Verify side effects alongside what is visible:** Inspect `frame.png` visually and verify `frame.json` (`frame >= 1`, `timing.draws > 0`, `layers` non-empty), `.pftrace` non-zero size + captured `frame_ids`, or generated disk artifacts (`app.bin`, `app.sym`, size JSON).
- **Honest skip reporting:** If a path or entry point cannot be driven (e.g., an unreachable lazy route frame-1 capture or missing mobile device), record the attempted command and unmet precondition in that feature's `Gotchas` and report it accurately. Never weaken an assertion to force a pass.

## Cleanup

Always run cleanup after finishing — and after every failed iteration — so no `macos` process or scratch directory is stranded:

```sh
.agents/skills/verify-impasto/scripts/control-impasto cleanup --run-id "$RUN_ID"
```

Cleanup:
- Reads `/tmp/impasto-verify-run-$RUN_ID/run.json`, verifies `ps -p <pid> -o comm=` matches `macos` before sending `SIGTERM` (and `SIGKILL` after 3s if needed). Never kills by process name (`pkill`/`killall`).
- Deletes `/tmp/impasto-verify-run-$RUN_ID/` (scratch logs, discovery registrations, disposable workspaces).
- Preserves `/tmp/impasto-verify-evidence/$RUN_ID/` and prints the surviving evidence directory and file count.

## Helpers

[`.agents/skills/verify-impasto/scripts/control-impasto`](scripts/control-impasto) is an executable Python 3 standard-library CLI (`chmod +x`):

| Subcommand | Invocation |
|---|---|
| `build` | `.agents/skills/verify-impasto/scripts/control-impasto build --app gallery` |
| `launch` | `.agents/skills/verify-impasto/scripts/control-impasto launch --run-id "$RUN_ID" [--app gallery] [--url URL] [--width W] [--height H] [--script PATH] [--assets DIR] [--title TITLE] [--eval] [--timeout SECS]` |
| `doctor` | `.agents/skills/verify-impasto/scripts/control-impasto doctor [--run-id "$RUN_ID" \| --cli-only]` |
| `rpc` | `.agents/skills/verify-impasto/scripts/control-impasto rpc --run-id "$RUN_ID" <method> ['{"key":"val"}'] [--out PATH] [--raw]` |
| `snapshot` | `.agents/skills/verify-impasto/scripts/control-impasto snapshot --run-id "$RUN_ID" [--max-nodes N] [--out PATH]` |
| `trace` | `.agents/skills/verify-impasto/scripts/control-impasto trace --run-id "$RUN_ID" [--duration-ms 1500] [--detail stages\|detailed] [--no-gpu] --out PATH` |
| `capture` | `.agents/skills/verify-impasto/scripts/control-impasto capture [--app gallery] [--url URL] [--width W] [--height H] [--script PATH] [--assets DIR] [--title TITLE] [--timeout SECS] --out DIR` |
| `cli` | `.agents/skills/verify-impasto/scripts/control-impasto cli [--cwd DIR] [--log PATH] -- <impasto args...>` |
| `cleanup` | `.agents/skills/verify-impasto/scripts/control-impasto cleanup --run-id "$RUN_ID"` |

## Maintenance

Use `/maintain-verification-skill` to audit this skill and keep [`features/`](features/README.md) aligned with codebase changes.
