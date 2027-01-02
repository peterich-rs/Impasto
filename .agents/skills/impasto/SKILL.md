---
name: impasto
description: "Build, maintain, and debug Impasto applications (TSX/TS over native QuickJS + Rust/Skia). Use whenever writing Impasto UI components, reactive state, animations/MotionGraph/MotionTimeline/FrameClock, virtualized lists/scrolling, Tailwind/inline styles, Canvas 2D, SkSL shaders, @impasto/glisse Liquid Glass UI, @impasto/sakuga VFX, app.toml config, routing/deep-links, or impasto:test specs."
---

# Impasto Framework

Impasto is a native cross-platform UI framework (macOS, iOS, Android) running TypeScript/TSX on QuickJS with a **Rust-backed Solid2 reactive graph**, **native DOM/Taffy layout**, **Skia + SkParagraph rendering**, and **SkSL runtime effects**.

## Non-Negotiable Rules (Anti-Patterns)

1. **No SolidJS API names.** Impasto replaced SolidJS with its native Rust-backed runtime (`0d330533`). Never write `createSignal`, `createMemo`, `createEffect`, `createStore`, `createResource`, `createContext`, `useContext`, `createRoot`, `batch`, `untrack`, `onCleanup`, `onMount`, `<Show>`, `<For>`, `<Index>`, `<Switch>`, `<Match>`, or `<Suspense>`.
   - Use: `signal`, `computed`, `effect`, `store`, `reconcile`, `produce`, `unwrap`, `resource`, `selector`, `context` (callable), `flush`, `untracked`, `cleanup`, `<If>`, `<Each>`, `<Loading>`, `<ErrorBoundary>`, `isPending`, `split`.
2. **PascalCase JSX tags only.** Lowercase tags (`<view>`, `<div>`, `<span>`) are compile errors. Import primitives from `"impasto"`. `<If>` and `<Each>` are ambient globals (no import needed).
3. **Never mix `value` and `children` on `<Text>`.** Use either `<Text value={str} />` (direct `Op::SetText` leaf) OR `<Text>{children}</Text>`, never both on the same `<Text>` node (a reactive `children` slot will overwrite/clear `value`).
4. **SkSL only — never WGSL.** Shaders use `*.sksl` imports or `registerShaderProgram(name, sksl, frameClock?)` with `half4 main(float2 coord)` (premultiplied RGBA) and built-ins `iResolution`, `iTime`, `iBackdrop`. No `int`, `bool`, or array uniforms.
5. **Do not use unsupported CSS properties.** `animationName`/`@keyframes`, `accentColor`, `glassEffect`/`glassTintColor`, `fill`/`stroke`, `translateZ`, `matrix3d`, `transformStyle`, `userSelect`, `placeholderColor`, `selectionColor`, `caretColor`, `objectPosition`, `verticalAlign`, `textAlignVertical`, `textIndent`, and `fontVariant` are excluded from the style surface. Use the v2 Motion system (`motionValue`/`bindMotion`/`play`/`animate`), `transition*`, `@impasto/glisse`, or `<Canvas>`/`VectorAsset`.
6. **Remember `token(name)()` returns `#rrggbbaa`.** Native color tokens serialize as 8-digit hex; normalize opaque `#rrggbbff` before appending 2-digit hex alpha suffixes. Define themes in code via `setTheme(...)`, not in `app.toml` (`[theme]` and `[i18n]` were removed from `app.toml`).
7. **No `root` / `owner` / `withOwner` from `"impasto"`.** They are internal to `crates/javascript` and not exported in `IMPASTO_EXPORTS`.
8. **Never edit `.impasto/`.** Edit `app.toml`, `src/`, or `rust/`, then run `impasto sync`. Declare every directly imported `@impasto/*` package (including test-only imports) in `app.toml` `[dependencies]`.
9. **No Glass-on-Glass in `@impasto/glisse`.** Place reading containers inside matte `<InsetCard>`, not nested `<Glass>`.
10. **No `fire.key` in `impasto:test`.** Text/IME tests use `fire.replaceText`, `fire.imeCompose`, `fire.imeAction`, and `fire.selection`.
11. **Prefer native `MotionGraph`/`MotionTimeline` over JS `rAF`/`onFrame` loops.** Never drive `transform`/`opacity`/shader uniforms via per-frame JS signals or `onFrame`+`requestFrame()` (active `onFrame` blocks off-thread compositor scrolling via `GlobalFrameHook`). For Canvas 2D/particle loops that truly need JS per frame, use `createAnimationLoop` + `invalidateCanvas(node)`. Dispose manually created `motionValue` / derived values in `cleanup(...)`.

## Task Routing

Read only the reference needed for your current task:

| Task | Read | Canonical Source of Truth |
|---|---|---|
| Signals, async `computed`, `store`, `resource`, `selector`, JSX, props, events, `Node` | [references/reactive-and-dom.md](references/reactive-and-dom.md) | [`crates/javascript/src/api.rs`](../../../crates/javascript/src/api.rs), [`crates/javascript/src/session/declarations.rs`](../../../crates/javascript/src/session/declarations.rs) |
| Animations, `MotionValue`, derived math, `bindMotion`, `bindScroll`, `play`/`timing`/`spring`/`loop`/`sequence`, `CompositorProgram`, `createAnimationLoop`, `invalidateCanvas` | [references/animation-and-motion.md](references/animation-and-motion.md) | [`docs/architecture/animation-architecture.md`](../../../docs/architecture/animation-architecture.md), [`crates/javascript/src/session/player/vm/dom/motion.js`](../../../crates/javascript/src/session/player/vm/dom/motion.js), [`crates/engine/src/tree/motion_graph.rs`](../../../crates/engine/src/tree/motion_graph.rs) |
| `<Scroll>`, virtualized `<List>`, `ListStore`, `ListPool`, bounce physics, `ScrollController` | [references/scroll-and-list.md](references/scroll-and-list.md) | [`docs/guides/scrolling-and-gestures.md`](../../../docs/guides/scrolling-and-gestures.md), [`crates/engine/src/motion/mod.rs`](../../../crates/engine/src/motion/mod.rs) |
| Skia rendering, SkSL shaders, `<Canvas>`, `Path2D`, SVG, Tailwind v4, styles, `@impasto/glisse` | [references/rendering-style-shaders.md](references/rendering-style-shaders.md) | [`crates/engine/src/style/ts_types.rs`](../../../crates/engine/src/style/ts_types.rs), [`crates/engine/src/shader.rs`](../../../crates/engine/src/shader.rs), [`packages/glisse/src/index.ts`](../../../packages/glisse/src/index.ts) |
| `app.toml`, flavors/branding, routing/deep-links, `@impasto/*` packages, CLI | [references/app-routing-and-packages.md](references/app-routing-and-packages.md) | [`crates/cli/src/project/app.rs`](../../../crates/cli/src/project/app.rs), [`crates/cli/src/main.rs`](../../../crates/cli/src/main.rs), [`examples/gallery/src/ui/router.tsx`](../../../examples/gallery/src/ui/router.tsx) |
| Headless & GPU snapshot tests (`impasto:test`) | [references/testing.md](references/testing.md) | [`crates/cli/src/testing/test.d.ts`](../../../crates/cli/src/testing/test.d.ts), [`crates/cli/src/testing/test.js`](../../../crates/cli/src/testing/test.js) |

## Cross-Skill Delegation

- **End-to-end macOS verification, Metal capture, DevTools v2 inspection:** use [verify-impasto](../verify-impasto/SKILL.md).
- **Display-link / vsync / `FrameScheduler` changes:** use [verify-vsync-ownership](../verify-vsync-ownership/SKILL.md).
- **Rust crate edits:** use [rust-best-practice](../rust-best-practice/SKILL.md) alongside [AGENTS.md](../../../AGENTS.md) and run `just check` before finishing.

## Daily Workflow

```sh
impasto sync --platform macos                 # Regenerate .impasto/types/ & platform glue after manifest/asset/shader changes
impasto analyze --platform macos --deny-warnings  # Native TypeScript 7 + compiler diagnostics
impasto test                                  # Headless QuickJS + Taffy tests
impasto test --gpu                            # Headless Skia RGBA8 PNG snapshot comparison
impasto run                                   # Debug ESM live-reload on macOS (--devtools, --trace, -d ios|android)
impasto build bundle --platform macos         # Release bytecode (app.bin + app.sym)
```

## Maintaining This Skill

Whenever framework APIs change, re-sync this skill against these canonical files rather than relying on memory:
1. [`crates/javascript/src/api.rs`](../../../crates/javascript/src/api.rs) (`IMPASTO_EXPORTS`, `IMPASTO_RT_EXPORTS`, shader limits)
2. [`crates/javascript/src/session/declarations.rs`](../../../crates/javascript/src/session/declarations.rs) (all TS types for `impasto` & `impasto:rt`)
3. [`crates/engine/src/style/ts_types.rs`](../../../crates/engine/src/style/ts_types.rs) (supported & excluded style properties)
4. [`crates/engine/src/shader.rs`](../../../crates/engine/src/shader.rs) & [`crates/javascript/assets.d.ts`](../../../crates/javascript/assets.d.ts) (SkSL & static asset contracts)
5. [`crates/cli/src/testing/test.d.ts`](../../../crates/cli/src/testing/test.d.ts) (`impasto:test` surface)
6. [`crates/cli/src/project/app.rs`](../../../crates/cli/src/project/app.rs) & [`crates/cli/src/main.rs`](../../../crates/cli/src/main.rs) (`app.toml` schema & CLI commands)
7. [`packages/glisse/src/index.ts`](../../../packages/glisse/src/index.ts) & `packages/` directory listing
8. [`docs/architecture/animation-architecture.md`](../../../docs/architecture/animation-architecture.md) & [`crates/javascript/src/session/player/vm/dom/motion.js`](../../../crates/javascript/src/session/player/vm/dom/motion.js) (v2 Motion & `FrameClock` contracts)
