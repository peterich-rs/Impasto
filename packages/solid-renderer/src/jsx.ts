import type { RecognizerSpec } from "./guard.ts";
import type { StyleProps } from "./style.ts";
import type { Node } from "./tree.ts";

export type NodeRef = (node: Node | null) => void;
export type UIChildren =
  | Node
  | string
  | number
  | boolean
  | null
  | undefined
  | readonly UIChildren[]
  | (() => UIChildren);

export interface PointerEventData {
  readonly target: Node;
  readonly currentTarget: Node;
  readonly pointerId: number;
  readonly pointerType: "mouse" | "touch" | "pen" | "trackpad";
  readonly button: number;
  readonly buttons: number;
  readonly sceneX: number;
  readonly sceneY: number;
  readonly localX: number;
  readonly localY: number;
  readonly shiftKey: boolean;
  readonly ctrlKey: boolean;
  readonly altKey: boolean;
  readonly metaKey: boolean;
  stopPropagation(): void;
  preventDefault(): void;
}
type PointerHandler = (event: PointerEventData) => void;
type PointerHandlers = Partial<Record<
  | "onPointerDown" | "onPointerDownCapture" | "onPointerMove" | "onPointerMoveCapture"
  | "onPointerUp" | "onPointerUpCapture" | "onPointerCancel" | "onPointerCancelCapture"
  | "onPointerEnter" | "onPointerLeave" | "onClickCapture" | "onSecondaryClickCapture",
  PointerHandler
>>;
export type KeyEventData = Pick<PointerEventData, "target" | "currentTarget" | "stopPropagation" | "preventDefault"> & { readonly key: string };
export type BehaviorProps = {
  focusGroup?: {orientation: "horizontal" | "vertical" | "both"; loop?: boolean};
  pointerEvents?: import("./style.gen.ts").PaintStyle["pointerEvents"];
  group?: boolean | string;
  state?: { disabled?: boolean; selected?: boolean; checked?: boolean; expanded?: boolean; invalid?: boolean };
};

type Children = { children?: unknown };
export type ClickEvent = {
  onClick?: PointerHandler;
  onPress?: () => void;
  onRelease?: () => void;
};
export type FocusEvent = {
  focusable?: boolean;
  onFocus?: () => void;
  onBlur?: () => void;
  onKey?: (key: string) => void;
  onKeyUp?: (key: string, event: KeyEventData) => void;
  onKeyUpCapture?: (key: string, event: KeyEventData) => void;
  onKeyDown?: (event: KeyEventData) => void;
  onKeyDownCapture?: (event: KeyEventData) => void;
  onText?: (text: string) => void;
  onTextReplaced?: (
    text: string,
    anchor: number,
    caret: number,
    composeFrom: number,
    composeTo: number,
  ) => void;
  onLink?: (link: number) => void;
  onComposing?: (text: string | null) => void;
};
export type DragEvent = {
  onDragBegin?: () => void;
  onDragBy?: (dx: number, dy: number) => void;
  onDragEnd?: (vx: number, vy: number) => void;
};
export type HoverEvent = { onHover?: () => void; onLeave?: () => void };
export type SecondaryEvent = { onSecondaryClick?: PointerHandler };
export type ZoomEvent = { onZoom?: (scale: number, x: number, y: number) => void };
export type GestureEvent = {
  recognizers?: RecognizerSpec;
  onLongPress?: () => void;
  onDoubleTap?: () => void;
};
export type WheelEvent = {
  onWheel?: (dx: number, dy: number, event: PointerEventData) => void;
  onWheelCapture?: (dx: number, dy: number, event: PointerEventData) => void;
};
export type ViewEvents = BehaviorProps & PointerHandlers & ClickEvent &
  FocusEvent &
  DragEvent &
  HoverEvent &
  SecondaryEvent &
  ZoomEvent &
  GestureEvent &
  WheelEvent;
export type HostProps = Children & StyleProps & ViewEvents & { ref?: NodeRef };

export namespace JSX {
  export type Element = Node;
  export type ElementType = (props: any) => unknown;
  export interface IntrinsicElements {}
  export interface ElementChildrenAttribute {
    children: unknown;
  }
  export interface IntrinsicAttributes {
    ref?: NodeRef;
  }
}

declare global {
  namespace JSX {
    interface IntrinsicElements {}
    interface ElementChildrenAttribute {
      children: unknown;
    }
    interface IntrinsicAttributes {
      ref?: NodeRef;
    }
    type Element = Node;
    type ElementType = (props: any) => unknown;
  }
}
