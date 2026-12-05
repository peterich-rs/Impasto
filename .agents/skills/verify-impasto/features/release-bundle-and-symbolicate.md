# Release bundle and symbolicate

Release bundle and symbolicate compiles a Solid TSX application into release IQJS bytecode (`app.bin`), emits stripped symbol sidecars (`app.sym`) and per-module bundle size reports, validates bytecode execution in `impasto test`, and remaps generated coordinates back to TSX source with `impasto symbolicate`.

## Sub-features

- `bundle-release-bytecode` compiles `app.bin`, `app.sym`, and `plugins-manifest.json` via `impasto build bundle --platform macos`.
- `bundle-size-report` writes JSON chunk and module byte attributions via `--analyze-size --size-json`.
- `bundle-bytecode-test` executes the compiled `app.bin` in headless QuickJS via `impasto test <app.bin>`.
- `bundle-symbolicate` maps a generated `(line, column)` pair from `app.bin`/`app.js` back to TSX source using `impasto symbolicate`.

## How to get to it (user POV)

- Run `impasto --project <app> build bundle --platform macos --analyze-size --size-json <path>`.
- Run `impasto --project <app> test <path/to/app.bin>` or launch it on macOS with `target/debug/macos --js <path/to/app.bin> ...`.
- Run `impasto symbolicate <path/to/app.sym> <line> <column>` (or `--stack <crash.log>` / `--trace <raw.pftrace> --output <mapped.pftrace>`).

## Driving it with control-impasto

Preconditions:

- `control-impasto build --app gallery` has compiled `target/debug/impasto`.
- `control-impasto doctor --cli-only` exits `0`.
- `WORK="/tmp/impasto-verify-run-$RUN_ID/work"` and `EVIDENCE="/tmp/impasto-verify-evidence/$RUN_ID/release-bundle-and-symbolicate"`.

- **Build release bundle + size report.** Compile Gallery's macOS release bundle and save size JSON. Run `.agents/skills/verify-impasto/scripts/control-impasto cli --log "$EVIDENCE/build-bundle.log" -- --project examples/gallery-solid build bundle --platform macos --analyze-size --size-json "$EVIDENCE/bundle-size.json"`. Exit code `0`; `examples/gallery-solid/build/macos/bundle/release/app.bin`, `app.sym`, and `$EVIDENCE/bundle-size.json` exist and are non-empty.
- **Execute release bytecode.** Run the compiled IQJS archive in headless QuickJS. Run `.agents/skills/verify-impasto/scripts/control-impasto cli --log "$EVIDENCE/bytecode-test.log" -- --project examples/gallery-solid test examples/gallery-solid/build/macos/bundle/release/app.bin`. Exit code `0`.
- **Symbolicate generated location.** Map line 1 column 1 of `app.js` through `app.sym` to source coordinates. Run `.agents/skills/verify-impasto/scripts/control-impasto cli --log "$EVIDENCE/symbolicate.log" -- symbolicate examples/gallery-solid/build/macos/bundle/release/app.sym 1 1`. Exit code `0` and `symbolicate.log` stdout prints a resolved source path with `:line:col`.
- **Verify side effects.** Confirm JSON structure in `$EVIDENCE/bundle-size.json`. Run `python3 -c 'import json; d=json.load(open("'$EVIDENCE'/bundle-size.json")); assert d["chunks"]["app.js"]["bytecodePayloadBytes"] > 0, d; print("ok", d["chunks"]["app.js"]["bytecodePayloadBytes"])'`. Prints `ok` with positive bytecode payload bytes.

## Gotchas

- `impasto build bundle` writes outputs into `<project>/build/macos/bundle/release/` inside the target project directory (`build/` is gitignored). Remove generated `build/macos/bundle/` outputs or keep git working tree clean after testing against an example directory.
- In `crates/cli/src/test.rs`, `impasto test <file.bin>` rejects `--watch` and `--filter` and runs 4 headless frames (`open_trusted_bytecode`) rather than running `*.test.tsx` assertions.
- `impasto symbolicate <app.sym> <line> <column>` uses 1-based line and column indices; querying an out-of-range coordinate returns a lookup error rather than a partial match.
