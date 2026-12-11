import { signal, cleanup, effect, onLayout, type Node, createScrollController } from "impasto";

const margin = 48;

export function trackStockSections() {
  const controller = createScrollController();
  return {
    controller,
    section() {
      let node: Node | null = null;
      const bounds = signal<{ enter: number; exit: number } | null>(null);
      const entered = signal(true);
      const exited = signal(false);
      cleanup(onLayout(() => {
        const viewport = controller.node();
        if (!node || !viewport) return;
        const view = viewport.sceneRect();
        const box = node.sceneRect();
        if (!view || !box) return;
        const top = Math.round(box.y - view.y + controller.offset().y);
        const enter = Math.max(0, top - view.height - margin);
        const exit = top + Math.round(box.height) + margin;
        bounds.update(previous =>
          previous?.enter === enter && previous.exit === exit ? previous : { enter, exit });
      }));
      effect(() => {
        const next = bounds();
        if (!next) return;
        cleanup(controller.onThreshold({ value: next.enter }, entered.set));
        cleanup(controller.onThreshold({ value: next.exit }, exited.set));
      });
      return {
        visible: () => bounds() === null || (entered() && !exited()),
        ref(next: Node) { node = next; bounds.set(null); },
      };
    },
  };
}
