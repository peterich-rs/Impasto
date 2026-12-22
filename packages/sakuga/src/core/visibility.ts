import { cleanup, effect, onLayout, signal, type Node, type ScrollController } from "impasto";

/** Track vertical visibility without running JS on every scroll frame. */
export function useScrollVisibility(
  target: () => Node | null,
  controller: () => ScrollController | undefined,
  margin: number,
): () => boolean {
  const bounds = signal<{ enter: number; exit: number } | null>(null);
  const entered = signal(false);
  const exited = signal(false);

  effect(() => {
    const scroll = controller();
    const node = target();
    if (!scroll || !node) return;
    const measure = () => {
      const viewport = scroll.node()?.sceneRect();
      const box = node.sceneRect();
      if (!viewport || !box) return;
      const top = Math.round(box.y - viewport.y + scroll.offset().y);
      const enter = top - viewport.height - margin;
      const exit = top + box.height + margin;
      bounds.update((prev) => prev?.enter === enter && prev.exit === exit ? prev : { enter, exit });
    };
    cleanup(onLayout(measure));
    measure();
  });

  effect(() => {
    const scroll = controller();
    const range = bounds();
    if (!scroll || !range) return;
    cleanup(scroll.onThreshold({ value: range.enter, hysteresis: 24 }, entered.set));
    cleanup(scroll.onThreshold({ value: range.exit, hysteresis: 24 }, exited.set));
  });

  return () => !controller() || (entered() && !exited());
}
