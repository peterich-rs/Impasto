# Scrolling and gestures

Use `Scroll` for a bounded viewport with a small set of children. Give the viewport a height or place it inside a layout with a bounded height. Set `axis="horizontal"` for horizontal content.

Use `List` for a large collection. It mounts rows near the viewport and recycles row instances as you scroll. Provide a stable key and read the row accessor where the value is used.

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

Pass a controller from `createScrollController()` through `Scroll.scrollController` or `List.controller`. Read the attached viewport with `node()` and its position with `offset()`. Call `scrollTo(x, y, true)` for an animated scroll. Once the controller is bound, use `onThreshold({ axis: "y", value: 120 }, changed)` to observe threshold crossings. The returned function removes the observer.

Use `onClick` for activation. Raw pointer handlers such as `onPointerDown` and `onPointerMove` receive scene and local coordinates. `onDragBy` receives the movement delta and the event. Use `dragClaim="horizontal"` for a horizontal drag inside a vertical viewport. The `recognizers` prop can request a long press, drag, double tap, swipe, or rotation.

See the [Gallery section visibility helper](../../examples/gallery-solid/src/widgets/stocks/section-visibility.ts) for an example that combines layout notifications with scroll thresholds.
