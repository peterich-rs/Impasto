import { scene, type NodeHandle } from "@impasto/solid-renderer";
import { createMemo } from "solid-js";
import { Role } from "../semantics.ts";
import { View } from "../View.tsx";

export interface HandlePoint { x: number; y: number }

export const selectionControlHeight = 44;
const targetSize = selectionControlHeight;
const clamp = (value: number, min: number, max: number) => Math.min(max, Math.max(min, value));

export function SelectionHandle(props: {
  point: HandlePoint | null;
  leading: boolean;
  android: boolean;
  color: string;
  down: (point: HandlePoint, pointer: string) => void;
  begin: () => void;
  move: () => void;
  end: () => void;
}): NodeHandle {
  const geometry = createMemo(() => {
    const point = props.point ?? { x: 0, y: 0 };
    const { width, height } = scene.metrics();
    const x = clamp(point.x - targetSize / 2, 0, Math.max(0, width - targetSize));
    const y = clamp(point.y - (props.leading ? 38 : 6), 0, Math.max(0, height - targetSize));
    const diameter = props.android ? 16 : 12;
    const center = clamp(point.x - x, diameter / 2, targetSize - diameter / 2);
    const stem = clamp(point.y - y - (props.leading ? 10 : 0), 0, targetSize - 10);
    const knob = clamp(stem + (props.leading ? -diameter + 2 : 8), 0, targetSize - diameter);
    return { x, y, center, stem, knob, diameter };
  });
  return <View
    role={Role.Button} accessibilityLabel={props.leading ? "Selection start" : "Selection end"}
    pointerEvents="box-only" recognizers={{ drag: "free", dragPointers: "all" }}
    style={{
      display: props.point ? "flex" : "none",
      position: "absolute", width: targetSize, height: targetSize, zIndex: props.leading ? 2 : 1,
      left: geometry().x, top: geometry().y,
    }}
    onPointerDown={event => props.down({ x: event.sceneX, y: event.sceneY }, String(event.pointerId))}
    onDragBegin={props.begin} onDragBy={props.move} onDragEnd={props.end}
  >
    <View style={{
      pointerEvents: "none", position: "absolute", left: geometry().center - 1,
      top: geometry().stem, width: 2, height: 10, backgroundColor: props.color,
    }} />
    <View style={{
      pointerEvents: "none", position: "absolute",
      left: geometry().center - geometry().diameter / 2, top: geometry().knob,
      width: geometry().diameter, height: geometry().diameter, backgroundColor: props.color,
      borderRadius: geometry().diameter / 2,
      borderRadii: props.android ? (props.leading ? [8, 8, 1, 8] : [1, 8, 8, 8]) : undefined,
    }} />
  </View>;
}
