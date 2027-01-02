# Scrolling, Virtualized `<List>`, Bounce Physics & Controllers

Canonical sources:
- Scrolling guide: [`docs/guides/scrolling-and-gestures.md`](../../../../docs/guides/scrolling-and-gestures.md)
- TS declarations: [`crates/javascript/src/session/declarations.rs`](../../../../crates/javascript/src/session/declarations.rs)
- Engine list driver: [`crates/engine/src/tree/list/driver/mod.rs`](../../../../crates/engine/src/tree/list/driver/mod.rs)
- Scroll physics: [`crates/engine/src/motion/mod.rs`](../../../../crates/engine/src/motion/mod.rs)
- QuickJS list & store bindings: [`crates/javascript/src/session/player/vm/dom/list/`](../../../../crates/javascript/src/session/player/vm/dom/list/), [`crates/javascript/src/session/player/vm/dom/list/store.rs`](../../../../crates/javascript/src/session/player/vm/dom/list/store.rs)
- Live examples: [`examples/gallery/src/pages/stocks.tsx`](../../../../examples/gallery/src/pages/stocks.tsx), [`examples/showcase/src/demos/lists.tsx`](../../../../examples/showcase/src/demos/lists.tsx)

---

## 1. `<Scroll>` vs `<List>`

- Use **`<Scroll>`** (`axis?: "vertical" | "horizontal" | "both"`, `scrollController`, `physics`) for a bounded viewport with a small fixed set of children. Always bound its height (e.g. `flex: 1, minHeight: 0` or explicit height).
- Use **`<List>`** for collections, feeds, grids, carousels, sticky sections, pull-to-refresh, or chat histories. All virtualization, sticky headers, pull-to-refresh, multi-span/masonry grids, recycling pools, and chat inversion live on `<List>` (there are no separate `VirtualList`, `Sliver`, `RefreshControl`, or `Sticky` components).

---

## 2. `<List>` Data Source Modes (4 Mutually Exclusive Forms)

1. **`items` + optional `key`**:
   ```tsx
   <List
     items={rows()}
     key={(row) => row.id}
     estimatedItemHeight={72}
     renderItem={(row, index) => <RowView item={row()} index={index()} />}
   />
   ```
   Always provide a stable `key` for array sources and read `row()` / `index()` inside JSX or `computed`.
2. **`queryRange: (offset, limit) => { total: number; rows: readonly V[] }`**:
   Positional identity for sliceable/paginated data sources. `limit = 0` queries total count. Reactive reads inside `queryRange` trigger refreshes when data changes at the same length.
3. **`itemCount: number` + `queryRange: (offset, limit) => readonly V[] | { total, rows }`**:
   Use when total count is already tracked separately.
4. **`store: ListStore<V>` via `createListStore(initial?)`** (incremental $O(1)$ mutations):
   - Methods: `.length`, `.at(i)`, `.snapshot()`, `.reset(items)`, `.insert(at, ...items)`, `.push(...items)`, `.remove(at, count?)`, `.update(i, nextOrFn)`, `.updateMany(updates)`, `.move(from, to)`, `.batch(run)`.
   - Single-item `update()` / `updateMany()` refreshes only affected slots without rebuilding sibling rows.

---

## 3. Advanced `<List>` Features

- **Typed cell recycling & cross-list pools**:
  - `itemType={(item, index) => kind}` keeps separate recycle buckets per view type (`renderItem={(item, index, type) => ...}`).
  - `maxPoolSizePerType?: number` tunes per-type retention.
  - `pool={createListPool({ maxPerType: 24 })}` shares reusable cell subtrees across sibling/tabbed lists (`.maxPerType()`, `.clear()`).
- **Layout modes & geometry**:
  - `estimatedItemHeight`, `overscan`, `horizontal`, `gap`, `rtl`.
  - Multi-column & multi-span grids: `columns={2}` + `span={(item, index) => ...}`.
  - Waterfall masonry: `layoutMode="masonry"` with full-span barriers via `span`.
  - Bottom-up chat feeds: `inverted` anchors older prepends; `followEnd` tracks measured end until the user scrolls away.
- **Chrome, lightweight separators & sticky headers**:
  - `header?: Child`, `footer?: Child`, `empty?: Child`. Use `footer` (instead of an external spacer below `<List>`) so rows scroll cleanly beneath floating bottom bars/glass capsules.
  - `separator={{ color, thickness?, insetStart?, insetEnd? }}` renders dividers as lightweight engine `Command::Rect` ops with **zero extra DOM nodes**.
  - `stickyIndices?: readonly number[]` pins section headers at the viewport top.
- **Pull-to-refresh, snapping & item animations**:
  - `onRefresh?: () => void`, `refreshing?: boolean`. Vertical lists with `onRefresh` automatically set `physics.accept = "always"` unless explicitly overridden, enabling pull-to-refresh even on short lists.
  - `snapToItem?: boolean | { align?: "start" | "center" | "end" }`.
  - `itemAnimation?: boolean | { enabled?, stiffness?, damping?, insert?, remove?, move? }` (FLIP moves, insert fade-ins, delayed-recycle removals).
  - **Best practice for high-frequency live-sorted lists**: Keep `itemAnimation` enabled for discrete user edits (e.g., watchlist add/remove), and disable it on high-frequency (e.g., 5Hz) continuously re-sorting leaderboards so spring durations do not pile up across ticks.
- **Scroll anchoring contract**:
  - When resting at the top edge (`offset <= HEIGHT_EPS`) of a non-inverted `<List>`, the viewport stays pinned to `0.0` across prepends and reorders.
  - When scrolled into the middle (`offset > HEIGHT_EPS`), or on an `inverted` list, `<List>` anchors to the visible item to preserve reading position.
- **Range, prefetch & viewability** (preserves compositor-thread scrolling between boundary crossings):
  - `onEndReached?: () => void`
  - `onRangeChange` / `onPrefetch`: receives `{ visible, mounted, prefetch, direction: -1 | 0 | 1 }`.
  - `viewability={{ itemVisiblePercentThreshold?, minimumViewTimeMs?, waitForInteraction? }}` + `onViewableItemsChanged={({ viewable, entered, exited }) => ...}`.

---

## 4. `ScrollController`, Compositor Thresholds & Scroll-Linked Motion

Created via `createScrollController()` and bound via `<Scroll scrollController={c}>` or `<List controller={c}>`:

- `node(): Node | null`
- `scrollTo(x, y, animated?)` (animated uses spring stiffness `250`, damping `30`)
- `scrollToIndex(index, { align?: "start" | "center" | "end", animated?: boolean }?)`
- `visibleRange(): { start: number; end: number } | null`
- `offset(): { x: number; y: number }`
- `overscroll(): { x: number; y: number }`
- `stopScroll()` — cancels active coast, snap, or overscroll springs
- `onThreshold({ axis?: "x"|"y"|"overscrollX"|"overscrollY", value: number, fromEnd?: boolean, hysteresis?: number }, cb: (passed: boolean) => void): Dispose` — runs on compositor thresholds without JS per-frame scroll listeners (use this for back-to-top buttons, sticky bars, and near-viewport section pausing as in [`examples/gallery/src/widgets/stocks/section-visibility.ts`](../../../../examples/gallery/src/widgets/stocks/section-visibility.ts)).
- **Continuous scroll-linked animations**: Use `bindScroll(scrollNode, scrollMotionValue, { axis: "y" })` + `interpolate` / `diffClamp` + `bindMotion(...)` instead of `onScroll` signal writes — see [animation-and-motion.md](animation-and-motion.md).

---

## 5. iOS Bounce Physics

Both `<Scroll>` and `<List>` default to `physics="bouncing"` with `accept: "overflow"`. Pass `"clamping"` or a `ScrollPhysicsConfig` object:

- `overscroll`: `"rubber" | "clamp"`
- `accept`: `"content" | "always" | "never" | "overflow"`
- `decay`: `{ tau: number }` (default `500` ms) or `{ rate: number }` (e.g. `0.998` iOS normal)
- `band`: `{ linear: number }` or `{ curve: number; maxDimension?: number }` (default asymptotic `c = 0.55`; trackpad phased wheel adapts to `c = 0.35, maxDimension = 260`, spring `576/48`)
- `spring`: `{ stiffness, damping }` (default `484` / `44`, critically damped)
- `snap`: `{ stiffness, damping }` (default `220` / `30`), `snapX` / `snapY`: `{ interval, align? } | null`
- `chain`: `boolean` (default `true`, nested scroll chaining)

For horizontal drags inside a vertical scroll viewport (e.g., interactive chart crosshairs), set `dragClaim="horizontal"` on the inner view.
