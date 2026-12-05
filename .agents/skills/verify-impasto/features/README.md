# Impasto verification map

This directory is the maintained source for verifying user-facing behavior of Impasto on macOS. Read this index before driving the app, then follow the matching feature file as the recipe.

## Baseline preconditions

- Build up-to-date `target/debug/impasto`, `target/debug/macos`, and example bundles with `.agents/skills/verify-impasto/scripts/control-impasto build --app gallery`.
- Export a unique `RUN_ID="verify-$(date +%s)-$$"` and `EVIDENCE="/tmp/impasto-verify-evidence/$RUN_ID"`.
- For live-host features (`launch`, `capture`, `trace`), ensure the macOS main display is awake and unlocked (`CGDisplayIsAsleep == 0`, `CGDisplayIsActive == 1`; `control-impasto doctor --cli-only` reports `display`), launch via `control-impasto launch --run-id "$RUN_ID"` (which isolates `IMPASTO_DEVTOOLS_DISCOVERY_DIR` inside `/tmp/impasto-verify-run-$RUN_ID/devtools`), and verify health with `control-impasto doctor --run-id "$RUN_ID"`.
- For CLI-only features, verify prerequisites with `control-impasto doctor --cli-only` and create disposable workspaces under `/tmp/impasto-verify-run-$RUN_ID/work` (never inside the Impasto repo checkout).
- Never drive a host process that was not started by the current `RUN_ID`.

## Driving conventions

- Treat every command and quoted parameter as literal.
- Prefer stable semantic handles (`impasto://<route>` URLs, JSON-RPC method names, `screen.byRole` / `screen.nodes` labels, and `view.snapshot` node text) over screen coordinates.
- When `view.probe` requires a coordinate for hit-testing proof, derive a coordinate inside an element's `x, y, w, h` bounds from `view.snapshot` rather than guessing blindly.
- Run DevTools and host operations through `.agents/skills/verify-impasto/scripts/control-impasto`.
- Run CLI operations through `.agents/skills/verify-impasto/scripts/control-impasto cli -- ...`.
- Run `control-impasto cleanup --run-id "$RUN_ID"` at the end of every run (and after failed attempts). Cleanup removes `/tmp/impasto-verify-run-$RUN_ID/` and leaves `/tmp/impasto-verify-evidence/$RUN_ID/` intact.

## Proof and skip reporting

- Capture both the action and the resulting state, not only a final screen or bare exit code.
- Visual/desktop proof includes a captured `frame.png` (visually inspected), `frame.json` render/layer metrics (`draws > 0`), and `view.snapshot` text/tree state.
- DevTools telemetry proof includes authenticated `session.info`, JSON/IMDT binary payloads (`layer-tree.json`, `js-memory.json`), and a non-empty exported `.pftrace` binary.
- CLI proof includes the executed command, stdout, stderr, exit code (via `--log`), and verification of generated output files (`app.bin`, `app.sym`, size JSON, or scaffolded project checks).
- Record the feature ID and entry point used alongside every proof artifact.
- Report any unreachable path with the exact attempted command and unmet precondition. Never report a skipped entry point as verified via another path.

## Feature entry contract

Each feature file starts with an H1 title and one paragraph describing the user-visible behavior, followed by exactly four H2 sections in order:

1. `Sub-features` lists short IDs with one line per behavior.
2. `How to get to it (user POV)` lists every user entry point.
3. `Driving it with control-impasto` starts with `Preconditions:` and pairs each user action with an exact command and observable result.
4. `Gotchas` lists real traps or limitations discovered from source and live runs.

## Features

- [Gallery desktop runtime](./gallery-desktop-runtime.md) covers launching Gallery, deep-link routing, view inspection/probing, Metal frame capture, and interactive QuickJS UI journeys.
- [DevTools telemetry and trace](./devtools-telemetry-trace.md) covers authenticated DevTools v2 sessions, channel subscriptions, frame layer trees, JS runtime telemetry, and `.pftrace` export.
- [App scaffold and check](./app-scaffold-and-check.md) covers `impasto doctor`, `devices`, `create --template tabs`, `sync`, `analyze`, `test`, and `clean` in a disposable workspace.
- [Release bundle and symbolicate](./release-bundle-and-symbolicate.md) covers `impasto build bundle` release IQJS bytecode (`app.bin`), size analysis JSON, bytecode `impasto test`, and `impasto symbolicate`.
