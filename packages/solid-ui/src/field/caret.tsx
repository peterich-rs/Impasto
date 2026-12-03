import { View as HostView } from "@impasto/solid-renderer/host";
import { scene, type UIChildren } from "@impasto/solid-renderer";
import type { Accessor } from "solid-js";

export function CaretLayer(props: {
  rects: Accessor<{ x: number; y: number; w: number; h: number }[]>;
  caretX: Accessor<number>;
  caretY: Accessor<number>;
  caretH: Accessor<number>;
  showCaret: Accessor<boolean>;
  accent: Accessor<string>;
}): UIChildren {
  return (
    <>
      {props.rects().map((rect) => (
        <HostView style={{
          position: "absolute", top: 0, left: 0, pointerEvents: "none",
          translateX: rect.x, translateY: rect.y, width: rect.w, height: rect.h,
          backgroundColor: `${props.accent()}66`,
        }} />
      ))}
      <HostView
        ref={(node) => {
          if (node !== null) scene.setRepaintBoundary?.(node, true);
        }}
        style={{
          position: "absolute", top: 0, left: 0, pointerEvents: "none",
          translateX: props.caretX(), translateY: props.caretY(),
          width: 2, height: props.caretH(),
          backgroundColor: props.showCaret() ? props.accent() : "transparent",
        }}
      />
    </>
  );
}
