# Maintaining core module boundaries

Group code by the state it owns and the changes it needs to support. Keep each public entry point near the state or operation it exposes. Use private modules and narrow re-exports to keep call sites stable when implementation details move.

| Area | Where to make a change |
| --- | --- |
| Styles | [Keys and TypeScript metadata](../../crates/style/src/style/keys.rs), [values](../../crates/style/src/style/values.rs), [parsing](../../crates/style/src/style/parse.rs), [declaration patches](../../crates/style/src/style/patch.rs), and [directional edges](../../crates/style/src/style/edges.rs) have separate owners. [Inheritance and cascade](../../crates/style/src/resolve.rs) resolve authored values. [Tailwind](../../crates/style/src/tailwind/mod.rs) handles variants and applies the matching rules. |
| Tailwind utilities | Add fixed utilities and aliases to the [keyword table](../../crates/style/src/tailwind/utilities/keywords.rs). [Prefix handlers](../../crates/style/src/tailwind/utilities/prefixes.rs) parse utilities with values in precedence order. [Parts](../../crates/style/src/tailwind/utilities/parts.rs) combine contributions to properties such as transforms and shadows. |
| Layout and gestures | [Layout](../../crates/engine/src/tree/layout.rs) owns traversal and placement. Its submodules handle style writes, invalidation, motion, panel sizing, and text measurement. [Layout storage](../../crates/engine/src/tree/layout_arena.rs) owns nodes and invalidation state. Its Taffy adapter owns the linear flex and masonry algorithms. [Pointer dispatch](../../crates/engine/src/tree/gesture.rs) routes events to focus, press, and wheel handlers. |
| Canvas | [The canvas session](../../crates/runtime-js/src/player/vm/canvas.rs) owns bindings and paint turns. Separate modules expose the rendering context, paths, gradients, and controller to JavaScript. |
| Hosts | [Common host startup](../../crates/embedder/common/src/host/boot.rs) owns initialization and queue handoff. [The macOS app](../../crates/embedder/macos/src/app.rs) coordinates the application and window lifecycle. Its submodules own view input and IME, accessibility subscriptions, appearance, clipboard access, main-thread dispatch, and window surface sizing. [The Metal surface](../../crates/embedder/macos/src/surface.rs) manages drawable acquisition and presentation. |
| DevTools desktop | [The plugin entry point](../../examples/devtools-desktop/rust/src/lib.rs) keeps the exported signatures. Session, frame, trace, view, runtime, profiling, network, overview, and artifact operations live alongside it. |

## Completing a migration

- Update task names, scripts, CI workflows, examples, and docs together. Search for the retired names and paths, including hidden configuration directories. Keep tests that verify the runtime rejects unsupported imports.
- Remove retired package and example directories. Refresh generated app configuration with `impasto sync` in each affected project. `just boundaries` checks for leftover directories and generated example aliases pointing to removed packages.
- Add in-tree Rust plugin crates to the [root workspace](../../Cargo.toml) and inherit its lints. The storage plugin and its MMKV bindings share the root lockfile and workspace checks. Standalone app manifests use the Cargo configuration produced by `impasto sync`.
- Run `just check` and exercise the affected example and platform entry points.
