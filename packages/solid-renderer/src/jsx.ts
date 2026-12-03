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
  readonly cancelled?: boolean;
  readonly shiftKey: boolean;
  readonly ctrlKey: boolean;
  readonly altKey: boolean;
  readonly metaKey: boolean;
  stopPropagation(): void;
  preventDefault(): void;
  readonly defaultPrevented: boolean;
}
type PointerHandler = (event: PointerEventData) => void;
type PointerHandlers = Partial<Record<
  | "onPointerDown" | "onPointerDownCapture" | "onPointerMove" | "onPointerMoveCapture"
  | "onPointerUp" | "onPointerUpCapture" | "onPointerCancel" | "onPointerCancelCapture"
  | "onPointerEnter" | "onPointerLeave" | "onClickCapture" | "onSecondaryClickCapture",
  PointerHandler
>>;
export type KeyEventData = Pick<PointerEventData, "target" | "currentTarget" | "stopPropagation" | "preventDefault" | "defaultPrevented"> & { readonly key: string };
export type BehaviorProps = {
  focusGroup?: {orientation: "horizontal" | "vertical" | "both"; loop?: boolean};
  hitSlop?: number | Partial<import("./scene.ts").WindowInsets>;
  dragClaim?: "none" | "horizontal" | "free";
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
  onDragBegin?: (event: PointerEventData) => void;
  onDragBy?: (dx: number, dy: number, event: PointerEventData) => void;
  onDragEnd?: (vx: number, vy: number, event: PointerEventData) => void;
};
export type HoverEvent = { onHover?: PointerHandler; onLeave?: PointerHandler };
export type SecondaryEvent = { onSecondaryClick?: PointerHandler };
export type ZoomEvent = { onZoom?: (scale: number, x: number, y: number) => void };
export type SwipeEventData = Pick<
  PointerEventData,
  "target" | "currentTarget" | "pointerId" | "pointerType" | "sceneX" | "sceneY" | "localX" | "localY" | "cancelled"
> & {
  readonly direction: "left" | "right" | "up" | "down";
  readonly vx: number;
  readonly vy: number;
};

export type RotateEventData = Pick<
  PointerEventData,
  "target" | "currentTarget" | "pointerId" | "pointerType" | "sceneX" | "sceneY" | "localX" | "localY" | "cancelled"
> & {
  readonly angle: number;
  readonly delta: number;
  readonly phase: "begin" | "change" | "end" | "cancel";
};

export type GestureEvent = {
  recognizers?: RecognizerSpec;
  onLongPress?: PointerHandler;
  onDoubleTap?: PointerHandler;
  onSwipe?: (event: SwipeEventData) => void;
  onRotate?: (event: RotateEventData) => void;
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
