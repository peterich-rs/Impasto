# App scaffold and check

App scaffold and check exercises the `impasto` CLI workflow from checking local host SDKs through creating a new Solid tabs application, syncing generated platform/TypeScript files, type-checking with pinned TypeScript 7, running its QuickJS unit test, and cleaning generated artifacts.

## Sub-features

- `cli-doctor-devices` verifies local Rust, Android, and Apple toolchains and discovers connected targets.
- `cli-create-tabs` scaffolds a complete multi-target `--template tabs` application inside a disposable scratch directory.
- `cli-sync-analyze` runs `impasto sync --platform macos` and `impasto analyze --platform macos --deny-warnings`.
- `cli-test-clean` executes the generated `tests/app.test.tsx` in headless QuickJS and removes generated glue with `impasto clean`.

## How to get to it (user POV)

- Run `impasto doctor` and `impasto devices` in any terminal.
- Run `impasto create <name> --template tabs`, enter `<name>`, then run `impasto sync --platform macos`, `impasto analyze --platform macos --deny-warnings`, `impasto test`, and `impasto clean`.

## Driving it with control-impasto

Preconditions:

- `control-impasto build --app gallery` has compiled `target/debug/impasto`.
- `control-impasto doctor --cli-only` exits `0`.
- `SCRATCH="/tmp/impasto-verify-run-$RUN_ID/work"` and `EVIDENCE="/tmp/impasto-verify-evidence/$RUN_ID/app-scaffold-and-check"`.

- **Inspect toolchain & targets.** Check host SDKs and devices. Run `mkdir -p "$SCRATCH"`, `.agents/skills/verify-impasto/scripts/control-impasto cli --log "$EVIDENCE/doctor.log" -- doctor`, and `.agents/skills/verify-impasto/scripts/control-impasto cli --log "$EVIDENCE/devices.log" -- devices`. Both exit `0`; `doctor.log` reports `OK      Rust` and `devices.log` lists `macOS`.
- **Scaffold tabs app.** Create a temporary app named `verify_tabs` inside `$SCRATCH`. Run `.agents/skills/verify-impasto/scripts/control-impasto cli --cwd "$SCRATCH" --log "$EVIDENCE/create.log" -- create verify_tabs --template tabs`. Exit code `0` and `$SCRATCH/verify_tabs/app.toml`, `src/App.tsx`, and `tests/app.test.tsx` exist.
- **Sync and type-check.** Synchronize generated declarations and analyze TypeScript with warnings denied. Run `.agents/skills/verify-impasto/scripts/control-impasto cli --cwd "$SCRATCH/verify_tabs" --log "$EVIDENCE/sync.log" -- sync --platform macos` and `.agents/skills/verify-impasto/scripts/control-impasto cli --cwd "$SCRATCH/verify_tabs" --log "$EVIDENCE/analyze.log" -- analyze --platform macos --deny-warnings`. Both exit `0` and `$SCRATCH/verify_tabs/.impasto/tsconfig.generated.json` is populated.
- **Run scaffolded test.** Execute `tests/app.test.tsx` inside QuickJS + Taffy. Run `.agents/skills/verify-impasto/scripts/control-impasto cli --cwd "$SCRATCH/verify_tabs" --log "$EVIDENCE/test.log" -- test`. Exit code `0` and `test.log` reports passing `"mounts the home screen"`.
- **Clean generated outputs.** Remove `.impasto/` and `build/` while leaving source intact. Run `.agents/skills/verify-impasto/scripts/control-impasto cli --cwd "$SCRATCH/verify_tabs" --log "$EVIDENCE/clean.log" -- clean`. Exit code `0`, `.impasto/` is removed, and `src/App.tsx` remains.

## Gotchas

- Never run `impasto create` inside the Impasto repository root — always pass `--cwd "/tmp/impasto-verify-run-$RUN_ID/work"` so scaffolded projects stay inside the disposable run directory and are removed by `cleanup`.
- `impasto analyze` requires a local or downloaded native TypeScript 7 binary (`IMPASTO_TSC` or cached toolchain); offline hosts without cached `tsc` will report an unmet prerequisite on `analyze`.
- App names must pass `validate_name` in `crates/cli/src/app.rs` (use lowercase letters/underscores such as `verify_tabs`; hyphens or spaces may be rejected depending on bundle identifier rules).
