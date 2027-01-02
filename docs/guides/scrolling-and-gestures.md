# Scrolling and gestures

Use `Scroll` for a bounded viewport with a small set of children. Give the viewport a height or place it inside a layout with a bounded height. Set `axis="horizontal"` (or `"vertical"` / `"both"`) on `<Scroll>` and `<List>` to control scroll direction.

Use `List` for a large collection. It mounts rows near the viewport and recycles row instances as you scroll. For an array, provide a stable key and read the row accessor where the value is used.

```tsx
import { List, Text } from "impasto";

export function Results(props: { rows: readonly { id: string; title: string }[] }) {
  return (
    <List class="h-80" items={props.rows} key={row => row.id}
      estimatedItemHeight={40}
      renderItem={row => <Text class="h-10">{row().title}</Text>} />
  );
}
```

For a data source that can read a slice, pass `queryRange`. The list uses positional identity and asks for the rows in its current window, including overscan. Keep selection state keyed by record ID outside the recycled rows.

```tsx
import { List, Text } from "impasto";

type LogPage = { total: number; rows: readonly { message: string }[] };

export function Logs(props: { read: (offset: number, limit: number) => LogPage }) {
  return (
    <List class="h-80" queryRange={props.read} followEnd estimatedItemHeight={28}
      renderItem={row => <Text>{row().message}</Text>} />
  );
}
```

Return a page synchronously. A call with `limit = 0` requests only the total. Otherwise return all requested rows up to the end of the collection. If you already have a reactive `itemCount`, pass it to `List` and return just the row array. Read a revision signal inside the query to refresh a window when the data changes at the same length.

`followEnd` starts at the last row and tracks the measured end as rows arrive or change height. Scrolling away pauses following. Scroll back to the end or switch `followEnd` from false to true to resume.

Pass a controller from `createScrollController()` through `controller` on either `<Scroll>` or `<List>`. Read the attached viewport with `node()`, its scroll position with `offset()`, and its elastic stretch with `overscroll()`. Call `scrollTo(x, y, true)` for an animated scroll, `scrollToIndex(index, { align: "center", animated: true })` to jump to a virtualized `List` index, `visibleRange()` to read the currently visible `{ start, end }` item indices, or `stopScroll()` to cancel active coast, snap, or overscroll springs. Once the controller is bound, use `onThreshold({ axis: "y", value: 120 }, changed)` (or `"x"`, `"overscrollX"`, `"overscrollY"`) to observe threshold crossings. The returned function removes the observer. For scroll-linked native animations without JS per-frame callbacks, use `bindScroll` from `"impasto/motion"`.

## Virtualized list features

- **Incremental O(1) store**: Pass `store={createListStore(initialItems)}` instead of `items` or `queryRange` for `insert`, `push`, `remove`, `update`, `updateMany`, `move`, and `batch` updates. Single-item `update()`/`updateMany()` refreshes only that row without rebuilding sibling rows.
- **View types and pooled recycling**: Pass `itemType={(item, index) => ...}` so slots are recycled per type without cross-type re-renders, tune retention with `maxPoolSizePerType`, or share reusable cell subtrees across lists via `pool={createListPool({ maxPerType: 16 })}`.
- **Prefetch and viewability**: Observe mounted/prefetch windows and scroll direction (`-1 | 0 | 1`) via `onRangeChange` / `onPrefetch`. Configure item visibility thresholds (`itemVisiblePercentThreshold`, `minimumViewTimeMs`, `waitForInteraction`) via `viewability` and `onViewableItemsChanged`; range thresholds preserve compositor-thread scrolling between boundary crossings.
- **Item animations**: Enable FLIP moves, insert fade-ins, and delayed-recycle removals with `itemAnimation` (`boolean` or `{ enabled, stiffness, damping, insert, remove, move }`).
- **Multi-span grids, masonry, inverted lists, snap, and separators**: Use `columns` with `span={(item, index) => ...}` for multi-span grids or `layoutMode="masonry"` for waterfall columns with full-span barriers; set `inverted` for bottom-up chat feeds that anchor older prepends; enable `snapToItem` (`true` or `{ align }`) to snap flings to item boundaries; and draw lightweight engine `Command::Rect` dividers with `separator={{ color, thickness, insetStart, insetEnd }}` without allocating separator nodes.

Both `Scroll` and `List` default to iOS-style rubber-band overscroll when content overflows (`physics="bouncing"`, `accept: "overflow"`). Pass `physics="clamping"` or a `ScrollPhysicsConfig` object (for `overscroll`, `accept`, `band`, `decay`, `spring`, `snap`, `snapX`/`snapY`, and `chain`) to customize the behavior. Vertical `List`s with `onRefresh` automatically accept edge drags (`accept: "always"`) unless `physics.accept` is set explicitly, enabling pull-to-refresh even on short lists.

Use `onClick` for activation, `onPointerEnter` / `onPointerLeave` for hover transitions, and `onKeyDown` / `onKeyUp` (both receiving `(event: KeyEvent) => void`) for keyboard input. Raw pointer handlers such as `onPointerDown` and `onPointerMove` receive scene and local coordinates; layout and bounds callbacks expose `Rect` with `width` and `height`. Use `focusScope` and `tabOrder` on `<View>` / `<Overlay>` to control keyboard focus traversal, and `<Image onLoad={...} onError={...} />` for image lifecycle callbacks. `onDragBy` receives the movement delta and the event. Use `dragClaim="horizontal"` for a horizontal drag inside a vertical viewport. The `recognizers` prop can request a long press, drag, double tap, swipe, or rotation.

See the [Gallery section visibility helper](../../examples/gallery/src/widgets/stocks/section-visibility.ts) for an example that combines layout notifications with scroll thresholds.
