# Scrolling and Gestures

Impasto splits scroll interaction between the UI queue (structural changes, hit testing, gesture routing, and JavaScript callbacks) and the Raster queue (sampling eligible compositor tracks at the display refresh rate).

## Pointer Routing and Scroll Physics

Pointer events are processed sequentially on the UI queue. Pointer-down hit tests against the latest committed layout, and move/up/cancel events follow the established gesture route. Coalesced move events update scroll position from the final sample while keeping recent samples (the last 120 ms) for release velocity estimation.

- `ScrollArea` defaults to `accept: "overflow"`, scrolling only along axes with scrollable content and handing off shorter axes to outer scroll containers. Use `accept: "always"` when short content must still drag (such as pull-to-refresh).
- Over-scroll drag resistance increases with stretch distance. After a stationary touch release, a critically damped spring recovers 95% of stretch in ~216 ms (macOS trackpad rubber-banding uses a 260 pt damping scale, recovering 95% in ~198 ms). Momentum continues on the locked container until hitting an edge, where a bounded rebound spring takes over.

## API Selection (L1–L4)

Applications can combine all four tiers on the same scroll controller:

| Tier | APIs | Use Cases |
|---|---|---|
| **L1 Native scroll** | `ScrollArea`, `VirtualList`, `scrollTo`, `fling` | Offset, momentum, rubber-banding, paging snap, scrollbars, sticky headers |
| **L2 Discrete rules** | `useScrollThreshold`, `useScrollSegment`, `VirtualList.onEndReached` | Back-to-top toggles, pagination triggers, refresh readiness, section tabs |
| **L3 Continuous rules** | `bindScrollStyle`, `interpolate`, `interpolateColor`, `createScrollLink(src, dst, { factor, offset })` | Parallax, opacity, blur, background color, shader uniforms, linked viewports |
| **L4 JS callbacks** | `ScrollArea.onOffset`, `ScrollController.onOffset`, `scene.onScroll`, `onFrame`, `createScrollLink(src, dst, map)` | Arbitrary layout changes, per-frame text updates, custom algorithms |

Prefer L1–L3 when possible: L1 and L3 tracks can be sampled directly on the Raster compositor thread without waking JavaScript every frame.

## Discrete Rules

```tsx
const scroll = createScrollController();
const showTop = useScrollThreshold(scroll, { value: 300 });
const nearEnd = useScrollThreshold(scroll, { from: "end", value: 200 });
const section = useScrollSegment(scroll, () => [180, 420, 860]);
```

- Offsets and hysteresis use logical points (defaulting to the Y axis).
- `from: "end"` measures distance from the trailing edge; negative values on regular X/Y offsets also measure from the end.
- Negative `overscrollY` / `overscrollX` thresholds trigger from the leading bounce (for example, `{ axis: "overscrollY", value: -64 }`).
- Non-zero hysteresis separates entry and exit thresholds to avoid boundary chatter.
- `useScrollSegment` returns a zero-based index equal to the number of breakpoints passed.

For `VirtualList`, `onEndReached` fires once per item count when scrolling within `endReachedDistance` (defaulting to estimated row height times overscan rows). While scrolling near the edge of the mounted window, Raster notifies UI ~2 refresh intervals ahead so UI can pre-mount, shape, and record upcoming rows.

## Continuous Rules

```tsx
<View ref={(node) => {
  if (node === null) return;
  onCleanup(bindScrollStyle(node, scroll, {
    translateY: interpolate([0, 160], [0, 72]),
    scale: interpolate([0, 160], [1, 1.15]),
    opacity: interpolate([0, 160], [1, 0.6]),
    backdropBlur: interpolate([0, 160], [0, 12]),
    backgroundColor: interpolateColor([0, 160], ["#eef1ee", "#c6dbe2"]),
  }));
}} />
```

- Curve input breakpoints must be strictly increasing, with matching output lengths.
- Extrapolation clamps to endpoints by default; numeric curves accept `"extend"` to extrapolate the first/last segment.
- `rotate` uses radians, `opacity` uses `0..1`, `backdropBlur` uses logical-point standard deviation, and colors interpolate in premultiplied linear RGBA.
- Each property can be driven by one active binding at a time and reverts to its normal style when cleaned up.
- `createScrollLink` maps Y by default, or `axis: "x"` / `"both"`. Passing a mapping function falls back to L4.

Built-in controls using these primitives:

- `RefreshControl` drives its built-in indicator from overscroll rules (custom indicators can read `ready()`, `busy()`, and gesture-active `progress()`).
- `NavigationBar` accepts `scroll` and `scrollEffect="fade-backdrop"`.
- `Tabs` accepts a horizontal `pager` controller to drive its indicator.
- `Sheet` includes a drag-to-dismiss handle by default (`dragToDismiss={false}` hides it).

## Diagnosing Compositor Fallbacks

In the DevTools Performance view, each frame indicates whether it ran on the Raster compositor or fell back to UI:

- `scroll_callback`: a scroll container or linked target has a general L4 callback (`onOffset`, `scene.onScroll`, or functional `createScrollLink`).
- `global_frame_hook`: an active per-frame `onFrame` listener is registered.
- `list_window_not_settled`: a `VirtualList` mounted window is still measuring or updating.

Input, expired timers, and external updates wake UI and cancel the matching Raster frame request by `FrameToken`, writing back the most recently presented scroll offset while allowing already-submitted Raster frames to finish presenting.

## Rich text and selection

Wrap each selectable paragraph in `SelectableText`. Place paragraphs inside a common `SelectionArea` to copy a range across them. Drag with a mouse or trackpad. On touch, vertical drags continue to scroll until a long press selects a word. The handles extend the active range and scroll at the edge of the surrounding viewport.

Use `InlineBox` directly inside `Text` or `SelectableText` for a badge, icon, or interactive control. Use strings and `TextRun` objects in the same children sequence to place styled spans around a box. Give the box an `alt` value if copied text should include a label. Paragraph boundaries are copied as newlines.

```tsx
<SelectionArea>
  <SelectableText>
    Quote status: <InlineBox align="middle" alt="Live"><QuoteBadge /></InlineBox>
  </SelectableText>
  <SelectableText>Prices update through the session.</SelectableText>
</SelectionArea>
```
