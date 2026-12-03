import {
  ConsumedInsetsContext,
  bindNodeRef,
  isDescendant,
  onFrame,
  scene,
  timing,
  type AnimationHandle,
  type EasingName,
  type NodeHandle,
  type WindowMetrics,
} from "@impasto/solid-renderer";
import { createRenderEffect, createSignal, onCleanup } from "solid-js";
import { View } from "./View.tsx";
import { bindLayoutInset, useInsetConsumption, useWindowMetrics } from "./SafeArea.tsx";
import type { KeyboardAvoidingProps } from "./props.ts";

function keyboardEasing(curve: NonNullable<WindowMetrics["keyboardAnimation"]>["curve"]): EasingName {
  switch (curve) {
    case "linear":
      return "linear";
    case "ease-in":
      return "ease-in";
    case "ease-out":
      return "ease-out";
    case "ease-in-out":
      return "ease-in-out";
    case "ios-keyboard":
      return [0.38, 0.70, 0.125, 1.0] as const;
    default:
      return "ease-out";
  }
}

export function KeyboardAvoidingView(props: KeyboardAvoidingProps): NodeHandle {
  const [root, setRoot] = createSignal<NodeHandle>(0);
  const [animating, setAnimating] = createSignal(false);
  const metrics = useWindowMetrics();
  const behavior = () => props.behavior ?? "padding";
  const activeBottom = () => {
    const height = metrics().viewInsets.bottom;
    return props.enabled === false || height <= 0
      ? 0
      : Math.max(0, height + (props.extraOffset ?? 0));
  };
  const inset = useInsetConsumption(metrics, () => ({
    top: 0, right: 0, left: 0, bottom: behavior() === "scroll" ? 0 : activeBottom(),
  }));

  let prevBottom = 0;
  let activeAnim: AnimationHandle | undefined;
  let animMeta: { from: number; to: number; start: number; durationMs: number } | undefined;
  const currentTranslate = () => {
    if (!animMeta) return -prevBottom;
    const progress = animMeta.durationMs > 0
      ? Math.min(1, Math.max(0, (performance.now() - animMeta.start) / animMeta.durationMs))
      : 1;
    return animMeta.from + (animMeta.to - animMeta.from) * progress;
  };
  const clearTranslateMotion = (node: NodeHandle) => {
    activeAnim?.cancel();
    activeAnim = undefined;
    animMeta = undefined;
    if (node && scene.hasNode(node)) {
      scene.patchStyle(node, { translateY: null });
    }
    setAnimating(false);
  };
  onCleanup(() => {
    activeAnim?.cancel();
    activeAnim = undefined;
    animMeta = undefined;
  });

  createRenderEffect(
    () => [root(), behavior(), inset().extra.bottom] as const,
    ([node, mode, bottom]) => {
      if (!node) return;
      if (mode !== "translate") {
        if (activeAnim || animating()) clearTranslateMotion(node);
        prevBottom = 0;
        return;
      }
      if (bottom === prevBottom) return;
      const rawFromY = activeAnim ? currentTranslate() : -prevBottom;
      const fromY = rawFromY === 0 ? 0 : rawFromY;
      activeAnim?.cancel();
      activeAnim = undefined;
      animMeta = undefined;
      prevBottom = bottom;
      const anim = metrics().keyboardAnimation;
      const reduceMotion = !!scene.settings?.().reduceMotion;
      if (anim && anim.durationMs > 0 && !reduceMotion) {
        setAnimating(true);
        const toY = bottom === 0 ? 0 : -bottom;
        animMeta = { from: fromY, to: toY, start: performance.now(), durationMs: anim.durationMs };
        const handle = timing({
          id: node,
          prop: "translateY",
          from: fromY,
          to: toY,
          durationMs: anim.durationMs,
          easing: keyboardEasing(anim.curve),
        });
        activeAnim = handle;
        void handle.finished.then((status) => {
          if (activeAnim !== handle) return;
          activeAnim = undefined;
          animMeta = undefined;
          if (status === "finished" && scene.hasNode(node)) {
            scene.patchStyle(node, { translateY: null });
            setAnimating(false);
          }
        });
      } else if (animating()) {
        clearTranslateMotion(node);
      }
    },
  );
  createRenderEffect(
    () => [root(), props.enabled, props.target, behavior(), activeBottom(), metrics()] as const,
    ([ancestor, enabled, target, mode, bottom, snapshot]) => {
      if (!ancestor || enabled === false || mode !== "scroll" || (!bottom && !snapshot.keyboardOcclusion)) return;
      let stop: (() => void) | undefined;
      const reveal = () => {
        stop?.();
        stop = undefined;
        const node = target ?? scene.focused();
        if (!node || !scene.hasNode(node) || !isDescendant(ancestor, node)) return;
        const scroll = scene.scrollAncestor(node);
        if (!scroll || !isDescendant(ancestor, scroll)) return;
        const rect = scene.sceneRect(node);
        const obstruction = snapshot.keyboardOcclusion;
        const dockedTop = bottom > 0 ? snapshot.height - bottom : Infinity;
        const intersects = obstruction !== undefined
          && rect.x + rect.w > obstruction.x && rect.x < obstruction.x + obstruction.width
          && rect.y + rect.h > obstruction.y && rect.y < obstruction.y + obstruction.height;
        const limit = intersects ? Math.min(dockedTop, obstruction.y) : dockedTop;
        if (rect.y + rect.h <= limit) return;
        const offset = scene.scrollOffset(scroll);
        scene.scrollTo(scroll, offset.x, offset.y + rect.y + rect.h - limit, 220, 28);
      };
      const scheduleReveal = () => {
        if (stop !== undefined) return;
        stop = onFrame(reveal);
        scene.requestFrame();
      };
      scheduleReveal();
      const subscription = target === undefined ? scene.onFocusChange(scheduleReveal) : undefined;
      return () => {
        stop?.();
        if (subscription !== undefined) scene.offFocusChange(subscription);
      };
    },
  );
  return (
    <View {...props}
      ref={node => {
        setRoot(node ?? 0);
        if (node === null) return;
        bindLayoutInset(node, () => ({
          top: 0, right: 0, left: 0, bottom: animating() ? 0 : inset().extra.bottom,
        }), () => behavior() === "translate" ? "translate" : "padding");
        bindNodeRef(node, () => props.ref);
      }}>
      <ConsumedInsetsContext value={() => inset().total}>
        {props.children}
      </ConsumedInsetsContext>
    </View>
  );
}
