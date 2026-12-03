import {
  ConsumedInsetsContext,
  bindNodeRef,
  scene,
  type NodeHandle,
  type WindowInsets,
  type WindowMetrics,
} from "@impasto/solid-renderer";
import { createMemo, createRenderEffect, createSignal, onCleanup, useContext, type Accessor } from "solid-js";
import { View } from "./View.tsx";
import type { ViewProps } from "./props.ts";

export type Edge = keyof WindowInsets;
export type SafeAreaViewProps = ViewProps & {
  edges?: readonly Edge[];
  /** Choice of whether the inset is inside or outside the painted box. */
  mode?: "padding" | "margin";
};

const zero: WindowInsets = { top: 0, right: 0, bottom: 0, left: 0 };
const edges: readonly Edge[] = ["top", "right", "bottom", "left"];

let metricsSubscription: { read: Accessor<WindowMetrics>; id: number; consumers: number } | undefined;

export function useWindowMetrics(): Accessor<WindowMetrics> {
  if (!metricsSubscription) {
    const [read, write] = createSignal(scene.windowMetrics());
    metricsSubscription = { read, id: scene.onWindowMetrics(write), consumers: 0 };
  }
  const current = metricsSubscription;
  current.consumers += 1;
  onCleanup(() => {
    current.consumers -= 1;
    if (current.consumers === 0) {
      scene.offWindowMetrics(current.id);
      if (metricsSubscription === current) metricsSubscription = undefined;
    }
  });
  return current.read;
}

export function useSafeAreaInsets(): Accessor<WindowInsets> {
  const metrics = useWindowMetrics();
  return () => metrics().padding;
}

export function useKeyboardHeight(): Accessor<{
  readonly height: number;
  readonly visible: boolean;
  readonly occlusion?: WindowMetrics["keyboardOcclusion"];
  readonly animation?: WindowMetrics["keyboardAnimation"];
}> {
  const metrics = useWindowMetrics();
  return createMemo(() => {
    const { viewInsets, keyboardOcclusion, keyboardAnimation } = metrics();
    return {
      height: viewInsets.bottom,
      visible: viewInsets.bottom > 0 || keyboardOcclusion !== undefined,
      occlusion: keyboardOcclusion,
      animation: keyboardAnimation,
    };
  });
}

/** A nested layout owns only the part of the requested inset its ancestors missed. */
export function useInsetConsumption(_metrics: Accessor<WindowMetrics>, requested: Accessor<WindowInsets>) {
  const parent = useContext(ConsumedInsetsContext);
  return createMemo(() => {
    const baseline = parent?.() ?? zero;
    const wanted = requested();
    const top = Math.max(baseline.top, wanted.top);
    const right = Math.max(baseline.right, wanted.right);
    const bottom = Math.max(baseline.bottom, wanted.bottom);
    const left = Math.max(baseline.left, wanted.left);
    return {
      total: { top, right, bottom, left },
      extra: {
        top: top - baseline.top,
        right: right - baseline.right,
        bottom: bottom - baseline.bottom,
        left: left - baseline.left,
      },
    };
  });
}

/** Add window insets after native class and inline style resolution. */
export function bindLayoutInset(node: NodeHandle, inset: Accessor<WindowInsets>, mode: Accessor<"padding" | "margin" | "translate">): void {
  createRenderEffect(() => ({ ...inset(), mode: mode() }), value => {
    scene.setProp(node, "layoutInset", value);
  });
}

export function SafeAreaView(props: SafeAreaViewProps): NodeHandle {
  const metrics = useWindowMetrics();
  const inset = useInsetConsumption(metrics, () => {
    const selected = props.edges ?? edges;
    const padding = metrics().padding;
    return {
      top: selected.includes("top") ? padding.top : 0,
      right: selected.includes("right") ? padding.right : 0,
      bottom: selected.includes("bottom") ? padding.bottom : 0,
      left: selected.includes("left") ? padding.left : 0,
    };
  });
  return (
    <View {...props} ref={node => {
      if (node === null) return;
      bindLayoutInset(node, () => inset().extra, () => props.mode ?? "padding");
      bindNodeRef(node, () => props.ref);
    }}>
      <ConsumedInsetsContext value={() => inset().total}>
        {props.children}
      </ConsumedInsetsContext>
    </View>
  );
}
