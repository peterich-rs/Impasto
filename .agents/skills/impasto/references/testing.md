# Testing Impasto Apps (`impasto:test`)

Canonical sources:
- Test API declarations: [`crates/cli/src/testing/test.d.ts`](../../../../crates/cli/src/testing/test.d.ts)
- JS test harness: [`crates/cli/src/testing/test.js`](../../../../crates/cli/src/testing/test.js)
- Rust runner & GPU snapshots: [`crates/cli/src/testing/mod.rs`](../../../../crates/cli/src/testing/mod.rs), [`crates/cli/src/testing/snapshots.rs`](../../../../crates/cli/src/testing/snapshots.rs), [`crates/cli/src/testing/gallery_gpu.rs`](../../../../crates/cli/src/testing/gallery_gpu.rs)
- Example suites: [`examples/gallery/tests/quotes.interactions.test.ts`](../../../../examples/gallery/tests/quotes.interactions.test.ts), [`examples/gallery/tests/quotes.engine.test.ts`](../../../../examples/gallery/tests/quotes.engine.test.ts)

---

## 1. Running Tests

```sh
impasto --project examples/gallery test                             # Headless QuickJS + Taffy suite
impasto --project examples/gallery test tests/quotes.engine.test.ts # Single test file
impasto --project examples/gallery test -k "watchlist"              # Filter by test name
impasto --project examples/gallery test --gpu                       # Headless Skia RGBA8 PNG snapshots
impasto --project examples/gallery test --gpu --update-snapshots    # Regenerate PNG goldens
impasto test --framework                                            # All built-in package TS suites
```

---

## 2. `"impasto:test"` API Reference

### Registration & Lifecycle
- `describe(name: string, register: () => void)`
- `test(name: string, run: () => void | Promise<void>)`
  - Automatically unmounts trees created via `screen.mount(...)` and calls `clockReset` after each test case.
  - If a test file mounts an app at module top level (e.g., `import "../src/quotes.tsx"`), subsequent `test()` cases share that mounted app state — navigate back to a clean root screen before ending a test that pushes routes.

### Assertions
- **`assert`**: `fail`, `ok`, `equal` (`Object.is`), `notEqual`, `deepEqual` (handles `Map`, `Set`, `Date`, cycles), `match`, `doesNotMatch`, `throws`, `doesNotThrow`, `rejects`.
- **`expect(actual)`**: `.toBe()`, `.toEqual()`, `.toBeTruthy()`, `.toBeFalsy()`, `.toBeLessThan()`, `.toBeGreaterThan()`, `.toBeVisible()` (asserts `screen.rect(node)` has `width > 0 && height > 0`).

### Frames & Virtual Clock
- `advanceFrames(count = 1, stepMs = 16): Promise<void>` (also available on `screen.advanceFrames`)
- `clock.install(): Promise<void>`
- `clock.advance(milliseconds: number): Promise<void>`

### Screen Queries, Viewport & GPU Snapshots (`screen`)
- `screen.mount(render: () => Child): Promise<void>`
- `screen.viewport(width, height, scale = 1, insets?: { safeLeft/Top/Right/Bottom, keyboardLeft/Top/Right/Bottom }): Promise<void>`
- `screen.byRole(role: string, opts?: { name?: string }): Promise<NodeId>`
- `screen.byLabel(label: string): Promise<NodeId>`
- `screen.byText(text: string): Promise<NodeId>`
- `screen.nodes(role?: string, label?: string): Promise<{ id: NodeId; label: string }[]>`
- `screen.rect(node: NodeId | Node): (Rect & { w: number; h: number }) | null`
- `screen.imageObservations(): Promise<readonly { node: NodeId; generation: number; source: string }[]>`
- `screen.snapshot(name: string): Promise<void>` — exact headless Skia RGBA8 PNG comparison (requires `--gpu`; writes `<name>.actual.png` on mismatch).

### Synthetic Input & Events (`fire`)
- Pointer & gestures: `fire.click(node)`, `fire.focus(node)`, `fire.wheel(node, dx, dy)`, `fire.drag(node, dx, dy)`, `fire.swipe(node, dx, dy, durationMs = 40)`, `fire.rotate(node, angleRad, steps = 4)`, `fire.pointer(phase: "down"|"move"|"up"|"cancel", { kind?: "mouse"|"touch"|"pen"|"trackpad", id?: number, x, y })`.
- Navigation: `fire.back(phase?: "start"|"progress"|"cancel"|"commit", value?: number): Promise<boolean>`.
- Text, IME & selection (**note: no generic `fire.key` helper**): `fire.replaceText(node, text)`, `fire.imeCompose(node, text, start, end)`, `fire.imeAction(action, client?)`, `fire.selection("copy" | "selectAll")`, `fire.readClipboard(): Promise<string | null>`.
- Images: `fire.imageStatus(target: NodeId | string, status: { status: "loaded", width, height } | { status: "missing" } | { status: "failed", code, message? }): Promise<number>`.

### Performance Tracing & Fixtures
- `trace(work: () => void | Promise<void>): Promise<Counters>` returning `{ createdNodes, ffiBatches, ffiCalls, styleResolves, repaintBoundariesDirtied, updates, sets, layoutPasses, textShapings, pointers, edits }`.
- `import { readText } from "impasto:test/fixtures"` — reads UTF-8 fixture files confined to the project root.

---

## 3. Verifying Solid2 Fine-Grained Reactivity & Memory Hygiene

- **Isolation test pattern**: Mount two `effect()` observers reading disjoint `store` properties (or disjoint keys in a lookup map), mutate one inside `flush(...)`, advance 2 frames, and assert the unrelated observer count did not increment.
- **Hot-reload & leak gates**: Run `just gallery-tests` to exercise 24-cycle QuickJS heap + reactive slot leak detection (`repeated_stock_navigation_releases_reactive_nodes_and_quickjs_heap`) and live in-memory component patching (`gallery_patch_preserves_the_tab_scroll_and_focused_field`).
