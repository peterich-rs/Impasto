# AGENTS.md

- Run `just check` before finishing (`just --list` lists platform, GPU, and `vsync-check` recipes).
- Do not edit generated files under `.impasto/`; edit the source of truth and run `impasto sync`.

## Coding Standards

1. Architecture and control flow — Favor high cohesion and low coupling; keep control flow linear and avoid deep nesting.
2. Interfaces and parameters — Expose internal state and parameters explicitly; provide defaults only at user-facing external boundaries.
3. Cross-window shared resources — Coordinate locks and leases for the same physical file or directory (such as SQLite databases with WAL/SHM/journal sidecars, image disk cache directories, and HTTP `.part`/`.part.validator` resume targets) across contexts by canonical path; never split them per window or session.
4. Rust / QuickJS FFI selection and baseline — Prove functional, memory, and ownership correctness first, then choose among equivalent implementations using measured release A/B data on the same machine, toolchain, and interleaved runs; when performance is equivalent (within noise), prefer the simpler implementation with clearer ownership. Necessary `unsafe`, bare function pointers, and raw QuickJS APIs are acceptable — do not migrate solely to reduce `unsafe`, remove global tables, or add wrappers; keep the current implementation as baseline without measured gains.
5. FFI change verification — Correctness must cover exception propagation, getter re-entrancy, GC/finalizers, foreign-context isolation, VM teardown/recreation, thread handoff, shutdown cleanup, and early-return release paths. Performance and counters must measure allocations, value/atom dup counts, and free counts in separate runs (so instrumentation does not skew timing), reuse `bench_calls`, `bench_list_scroll`, and `bench_gc_animation` plus targeted benchmarks for binding creation, repeated updates, and disposal, and verify median and tail frame times on real UI scenes.

