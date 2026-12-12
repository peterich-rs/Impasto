//! TypeScript declarations emitted for the built-in application modules.

use std::{collections::BTreeMap, fmt::Write};

use impasto_api::{IMPASTO_EXPORTS, IMPASTO_RT_EXPORTS};

/// Returns the four declaration files the framework supplies to TypeScript.
pub fn type_definitions() -> BTreeMap<&'static str, String> {
    let mut index =
        String::from("export * from \"./types\";\nimport type * as T from \"./types\";\n");
    for &name in IMPASTO_EXPORTS {
        let _ = writeln!(index, "export declare const {name}: {};", public_type(name));
    }
    let mut runtime = String::from(GLOBALS);
    runtime.push_str(
        "declare module \"impasto:rt\" {\n  import type * as T from \"impasto/types\";\n",
    );
    for &name in IMPASTO_RT_EXPORTS {
        let _ = writeln!(runtime, "  export const {name}: {};", runtime_type(name));
    }
    runtime.push_str("}\n");
    let types = style::ts_types::declarations() + TYPES;
    BTreeMap::from([
        ("impasto/index.d.ts", index),
        ("impasto/types.d.ts", types),
        (
            "impasto/jsx-runtime.d.ts",
            "export type { JSX } from \"./types\";\n".to_owned(),
        ),
        ("impasto/globals.d.ts", runtime),
    ])
}

fn public_type(name: &str) -> &'static str {
    match name {
        "signal" => "<V>(value: V, options?: T.ReactiveOptions<V>) => T.Signal<V>",
        "computed" => "<V>(compute: () => V, options?: T.ReactiveOptions<V>) => T.Accessor<V>",
        "effect" => "(effect: () => void | T.Dispose) => void",
        "flush" => "T.Flush",
        "untracked" => "<V>(run: () => V) => V",
        "cleanup" => "(dispose: T.Dispose) => void",
        "resource" => "T.CreateResource",
        "context" => "<V>(initial?: V) => T.Context<V>",
        "ErrorBoundary" => {
            "T.Component<{ children?: T.Child; fallback: (error: unknown, reset: T.Dispose) => T.Child }>"
        }
        "split" => {
            "<P extends object, K extends keyof P>(props: P, ...keys: K[][]) => Partial<P>[]"
        }
        "mount" => "(app: () => T.Child) => T.Dispose",
        "View" | "Stack" => "(props: T.ViewProps) => T.Node",
        "Text" => "(props: T.TextProps) => T.Node",
        "Scroll" => "(props: T.ScrollProps) => T.Node",
        "Image" => "(props: T.ImageProps) => T.Node",
        "Overlay" => "(props: T.OverlayProps) => T.Node",
        "Input" => "(props: T.InputProps) => T.Node",
        "Canvas" => "(props: T.CanvasProps) => T.Node",
        "ShaderEffect" => "(props: T.ShaderProps) => T.Node",
        "PlatformView" => "(props: T.PlatformViewProps) => T.Node",
        "List" => "<V>(props: T.ListProps<V>) => T.Node",
        "setTheme" => "(theme: T.Theme) => void",
        "setColorScheme" => "(scheme: T.ColorScheme) => void",
        "token" => "(name: string) => T.Accessor<string | number | undefined>",
        "colorScheme" => "() => T.ColorScheme",
        "onLayout" => "(callback: () => void) => T.Dispose",
        "onFrame" => "(callback: (dtMs: number) => void) => T.Dispose",
        "requestFrame" | "dismissKeyboard" => "() => void",
        "createScrollController" => "() => T.ScrollController",
        "pointerPosition" => "() => T.Point",
        "compositionCapabilities" => {
            "(kind: string) => { rectOverlay: boolean; sceneComposited: boolean; accessible: boolean; interactive: boolean }"
        }
        "windowMetrics" => "() => T.WindowMetrics",
        "platformSettings" => "() => T.PlatformSettings",
        "Path2D" => "new (source?: string | T.Path) => T.Path",
        "prefetchImage" => "(source: string) => Promise<void>",
        "clearImageCache" => "(scope?: \"memory\" | \"disk\" | \"all\") => Promise<void>",
        "registerShaderProgram" => "(name: string, sksl: string, frameClock?: boolean) => number",
        "onBack" => "(callback: () => boolean | void) => T.Dispose",
        "onBackGesture" => {
            "(callback: (phase: T.BackGesturePhase, value: number) => boolean | void) => T.Dispose"
        }
        "setBackEnabled" => "(enabled: boolean) => void",
        "bindKeymap" => {
            "(node: T.Node, bindings: readonly { key: string; action: string }[], handler: (action: string) => boolean | void) => T.Dispose"
        }
        "focused" => "() => T.Node | null",
        "registerTopLayer" => "(layer: T.Node | (() => T.Child)) => T.Dispose",
        "animate" => {
            "(node: T.Node, property: string, from: number, to: number, stiffness: number, damping: number, retarget?: boolean) => number"
        }
        "stopAnimation" => "(animation: number) => void",
        "debug" => "T.Debug",
        _ => "never",
    }
}

fn runtime_type(name: &str) -> &'static str {
    match name {
        "list" => "typeof import(\"impasto\").List",
        "element" => "(tag: string, ...props: unknown[]) => T.Node",
        "text" => "(value: unknown) => T.Node",
        "append" => "(parent: T.Node, child: T.Node, ...children: T.Node[]) => T.Node",
        "insert" => "(parent: T.Node, child: T.Child, before?: T.Node) => void",
        "prop" => "(node: T.Node, key: string, value: unknown) => void",
        "bindProp" => {
            "(node: T.Node, key: string, read: () => unknown, ...bindings: (string | (() => unknown))[]) => void"
        }
        "spread" => {
            "(node: T.Node, props: object | (() => object), skipChildren?: boolean, multiple?: boolean) => void"
        }
        "component" => "<P>(component: T.Component<P>, props: P) => T.Child",
        "cond" => {
            "(when: () => unknown, yes: () => T.Child, no?: () => T.Child) => T.Accessor<T.Child>"
        }
        "each" => {
            "<V>(items: T.Accessor<readonly V[]>, render: (item: T.Accessor<V>, index: T.Accessor<number>) => T.Child, key?: (item: V, index: number) => unknown) => T.Accessor<T.Child>"
        }
        "merge" => "(...sources: object[]) => object",
        "setup" => "(app: () => T.Child) => T.Dispose",
        "metaUrl" => "(path: string) => string",
        "ref" => "(reference: T.Ref, node: T.Node, name?: string) => boolean",
        "font" => "(family: string, uri: string) => void",
        "vector" => {
            "(width: number, height: number, operations: readonly unknown[], sharedStroke?: unknown, strokeOnly?: boolean) => T.VectorAsset"
        }
        "compileHotFactory" => "(filename: string, body: string) => Function",
        _ => "never",
    }
}

const GLOBALS: &str = r#"
declare namespace JSX {
  type Element = import("impasto").Child;
  interface ElementChildrenAttribute { children: unknown }
  interface IntrinsicElements {}
}
declare function If<V>(props: { when: V; else?: import("impasto").Child; children?: import("impasto").Child | ((value: import("impasto").Accessor<NonNullable<V>>) => import("impasto").Child) }): import("impasto").Child;
declare function Each<V>(props: { of: readonly V[]; key?: (item: V, index: number) => unknown; children: (item: import("impasto").Accessor<V>, index: import("impasto").Accessor<number>) => import("impasto").Child }): import("impasto").Child;
"#;

const TYPES: &str = r#"
export type Accessor<V> = () => V;
export type Dispose = () => void;
export type BackGesturePhase = "start" | "progress" | "cancel" | "commit";
export interface Flush {
  (): void;
  <V>(run: () => V): V;
}
export interface Signal<V> extends Accessor<V> {
  set(value: V): void;
  update(update: (previous: V) => V): void;
}
export interface ReactiveOptions<V> { equals?: false | ((previous: V, next: V) => boolean) }
export interface Resource<V> extends Accessor<V | undefined> {
  loading(): boolean;
  error(): unknown;
  state(): "unresolved" | "pending" | "ready" | "refreshing" | "errored";
  refetch(): void;
  mutate(value: V): V;
}
export interface CreateResource {
  <V>(fetch: (info: { signal: AbortSignal; refetching: boolean }) => V | Promise<V>, options?: { initialValue?: V }): Resource<V>;
  <K, V>(key: K | Accessor<K>, fetch: (key: K, info: { signal: AbortSignal; refetching: boolean }) => V | Promise<V>, options?: { initialValue?: V }): Resource<V>;
}
export interface Context<V> extends Accessor<V> { Provider: Component<{ value: V; children?: Child }> }
export type Child = Node | string | number | boolean | null | undefined | readonly Child[] | (() => Child);
export declare namespace JSX {
  type Element = Child;
  interface ElementChildrenAttribute { children: unknown }
  interface IntrinsicElements {}
}
export type Component<P> = (props: P) => Child;
export type Ref = ((node: Node) => void) | Signal<Node | null>;
export type StyleProp<S = ViewStyle> = S | false | null | undefined | readonly StyleProp<S>[];
export interface Point { x: number; y: number }
export interface Rect extends Point { width: number; height: number; w: number; h: number }
export interface Insets { top: number; right: number; bottom: number; left: number }
export interface RoutedEvent {
  readonly target: number;
  readonly currentTarget: number;
  readonly localX: number;
  readonly localY: number;
  readonly defaultPrevented: boolean;
  stopPropagation(): void;
  preventDefault(): void;
}
export interface PointerEvent extends RoutedEvent {
  readonly pointerId: number;
  readonly pointerType: "mouse" | "touch" | "pen" | "trackpad";
  readonly button: -1 | 0 | 1 | 2;
  readonly buttons: number;
  readonly sceneX: number;
  readonly sceneY: number;
  readonly cancelled: boolean;
  readonly shiftKey: boolean;
  readonly ctrlKey: boolean;
  readonly altKey: boolean;
  readonly metaKey: boolean;
}
export type GestureEvent = RoutedEvent | PointerEvent;
type GesturePosition = Pick<PointerEvent, "target" | "currentTarget" | "pointerId" | "localX" | "localY" | "sceneX" | "sceneY" | "cancelled">;
export interface SwipeEvent extends GesturePosition {
  readonly pointerType: PointerEvent["pointerType"];
  readonly direction: "left" | "right" | "up" | "down";
  readonly vx: number;
  readonly vy: number;
}
export interface RotateEvent extends GesturePosition {
  readonly pointerType: "touch";
  readonly angle: number;
  readonly delta: number;
  readonly phase: "begin" | "change" | "end" | "cancel";
}
export type ImeAction = "none" | "done" | "next" | "search" | "go" | "send" | "previous" | "newline";
type PointerHandler = (event: PointerEvent) => void;
type GestureHandler = (event: GestureEvent) => void;
type DeltaHandler = (dx: number, dy: number, event: GestureEvent) => void;
export interface Node {
  focus(): void;
  blur(): void;
  rect(): Rect;
  sceneRect(): Rect | null;
  toLocal(point: Point): Point | null;
  scrollTo(x: number, y: number, animated?: boolean): void;
  fling(vx: number, vy: number): void;
  selectAll(): void;
  clearSelection(): void;
  copySelection(): string | null;
  getText(): string | null;
  textLength(): number;
  caretAt(point: Point): number;
  wordRange(unit: number): { start: number; end: number };
  selectionRects(start: number, end: number): Rect[];
  copyTextRange(start: number, end: number): string;
  setText(text: string): void;
  setSelection(start: number, end: number): void;
}
export interface ViewProps<S = ViewStyle> {
  children?: Child;
  ref?: Ref;
  class?: string;
  classList?: Readonly<Record<string, boolean>>;
  style?: StyleProp<S>;
  hoverStyle?: StyleProp<S>;
  activeStyle?: StyleProp<S>;
  focusStyle?: StyleProp<S>;
  focusVisibleStyle?: StyleProp<S>;
  disabledStyle?: StyleProp<S>;
  selectedStyle?: StyleProp<S>;
  checkedStyle?: StyleProp<S>;
  state?: Readonly<Record<string, boolean>>;
  group?: string | boolean;
  role?: string;
  accessibilityLabel?: string;
  accessibilityHint?: string;
  accessibilityValue?: string;
  testID?: string;
  repaintBoundary?: boolean;
  focusable?: boolean;
  selectionArea?: boolean;
  inlineAlign?: "baseline" | "middle" | "top" | "bottom";
  inlineAlt?: string;
  pointerEvents?: ViewStyle["pointerEvents"];
  recognizers?: {
    tap?: boolean;
    drag?: "free" | "horizontal" | "vertical";
    longPress?: boolean;
    dragPointers?: string;
    longPressPointers?: string;
    doubleTapMs?: number;
    swipe?: boolean | { minDistance?: number; minVelocity?: number; directions?: string | readonly string[] };
    rotate?: boolean;
  };
  layoutInset?: Partial<Insets> & { mode?: "padding" | "margin" | "translate" };
  accessibilityElementsHidden?: boolean;
  hitSlop?: number | Partial<Insets>;
  dragClaim?: "none" | "horizontal" | "free";
  focusGroup?: { orientation?: "horizontal" | "vertical" | "both"; loop?: boolean };
  onClick?: GestureHandler;
  onClickCapture?: GestureHandler;
  onSecondaryClick?: GestureHandler;
  onSecondaryClickCapture?: GestureHandler;
  onPress?: () => void;
  onRelease?: () => void;
  onHover?: GestureHandler;
  onLeave?: GestureHandler;
  onPointerEnter?: GestureHandler;
  onPointerLeave?: GestureHandler;
  onPointerEnterCapture?: GestureHandler;
  onPointerLeaveCapture?: GestureHandler;
  onPointerDown?: PointerHandler;
  onPointerMove?: PointerHandler;
  onPointerUp?: PointerHandler;
  onPointerCancel?: PointerHandler;
  onPointerDownCapture?: PointerHandler;
  onPointerMoveCapture?: PointerHandler;
  onPointerUpCapture?: PointerHandler;
  onPointerCancelCapture?: PointerHandler;
  onDragBegin?: GestureHandler;
  onDragBy?: DeltaHandler;
  onDragEnd?: DeltaHandler;
  onWheel?: DeltaHandler;
  onWheelCapture?: DeltaHandler;
  onLongPress?: GestureHandler;
  onDoubleTap?: GestureHandler;
  onZoom?: (scale: number, x: number, y: number) => void;
  onSwipe?: (event: SwipeEvent) => void;
  onRotate?: (event: RotateEvent) => void;
  onFocus?: () => void;
  onBlur?: () => void;
  onKey?: (key: string) => boolean | void;
  onKeyUp?: (key: string, event: RoutedEvent) => void;
  onKeyUpCapture?: (key: string, event: RoutedEvent) => void;
  onKeyDown?: (event: RoutedEvent & { key: string }) => void;
  onKeyDownCapture?: (event: RoutedEvent & { key: string }) => void;
  onScroll?: (x: number, y: number) => void;
  observeScrollOffset?: (x: number, y: number) => void;
  onLayout?: (rect: Rect & { node: number; sceneX: number; sceneY: number; contentW: number; contentH: number }) => void;
  onText?: (text: string) => void;
  onComposing?: (text: string | null) => void;
  onTextReplaced?: (text: string, start?: number, end?: number, composeStart?: number, composeEnd?: number) => void;
  onLink?: (link: number) => void;
}
export interface TextProps extends ViewProps<TextStyle> { value?: string | number; selectable?: boolean }
export interface ScrollSnapGrid { interval: number; align?: "start" | "center" | "end" }
export interface ScrollPhysicsConfig {
  decay?: { tau: number } | { rate: number };
  band?: { linear: number } | { curve: number; maxDimension?: number };
  overscroll?: "rubber" | "clamp";
  spring?: { stiffness: number; damping: number };
  snap?: { stiffness: number; damping: number };
  snapX?: ScrollSnapGrid | null;
  snapY?: ScrollSnapGrid | null;
  chain?: boolean;
  accept?: "content" | "always" | "never" | "overflow";
}
export type ScrollPhysics = "bouncing" | "clamping" | ScrollPhysicsConfig;
export interface ScrollProps extends ViewProps<ScrollStyle> { axis?: "vertical" | "horizontal" | "both"; scrollController?: ScrollController; physics?: ScrollPhysics }
export interface InputProps extends ViewProps<InputStyle> { value?: string; placeholder?: string; multiline?: boolean; secure?: boolean; readOnly?: boolean; keyboardType?: string; returnKeyType?: string; autofill?: string; onChange?: (text: string) => void; onSubmit?: () => void; onImeAction?: (action: ImeAction) => boolean | void; onSelectionChange?: (start: number, end: number) => void }
export interface ImageAsset { uri: string; width: number; height: number; scales?: readonly number[] }
export interface ImageLoad { source: string; width: number; height: number }
export interface ImageLoadError { source: string; code: string; message: string }
export interface ImageProps extends ViewProps<ImageStyle> {
  source?: string | ImageAsset;
  objectFit?: "cover" | "contain" | "fill" | "none" | "scale-down";
  tintColor?: string;
  onLoad?: (event: ImageLoad) => void;
  onError?: (error: ImageLoadError) => void;
  onImageLoad?: (event: ImageLoad) => void;
  onImageError?: (error: ImageLoadError) => void;
}
export interface CanvasError { name: "CanvasError"; api?: string; code: string; message: string }
export interface CanvasProps extends ViewProps { onError?: (error: CanvasError) => boolean | void; draw?: (ctx: CanvasRenderingContext2D, size: CanvasSize) => void; deferWhenOffscreen?: boolean }
export interface CanvasGradient { addColorStop(offset: number, color: string): void }
export interface CanvasRenderingContext2D extends PathCommands {
  fillStyle: string | CanvasGradient;
  strokeStyle: string | CanvasGradient;
  lineWidth: number;
  lineCap: "butt" | "round" | "square";
  lineJoin: "miter" | "round" | "bevel";
  lineDashOffset: number;
  miterLimit: number;
  globalAlpha: number;
  globalCompositeOperation: "source-over" | "destination-over" | "destination-out" | "multiply" | "screen" | "lighter" | "xor";
  font: string;
  textAlign: "start" | "end" | "left" | "right" | "center";
  textBaseline: "top" | "middle" | "bottom" | "alphabetic" | "ideographic";
  direction: "inherit" | "ltr" | "rtl";
  imageSmoothingEnabled: boolean;
  readonly canvas: Pick<CanvasSize, "width" | "height">;
  save(): void;
  restore(): void;
  beginPath(): void;
  fill(rule?: "nonzero" | "evenodd"): void;
  fill(path: Path, rule?: "nonzero" | "evenodd"): void;
  stroke(path?: Path): void;
  clip(rule?: "nonzero" | "evenodd"): void;
  clip(path: Path, rule?: "nonzero" | "evenodd"): void;
  fillRect(x: number, y: number, width: number, height: number): void;
  strokeRect(x: number, y: number, width: number, height: number): void;
  clearRect(x: number, y: number, width: number, height: number): void;
  drawImage(source: string, dx: number, dy: number): void;
  drawImage(source: string, dx: number, dy: number, dw: number, dh: number): void;
  drawImage(source: string, sx: number, sy: number, sw: number, sh: number, dx: number, dy: number, dw: number, dh: number): void;
  isPointInPath(x: number, y: number, rule?: "nonzero" | "evenodd"): boolean;
  isPointInPath(path: Path, x: number, y: number, rule?: "nonzero" | "evenodd"): boolean;
  isPointInStroke(x: number, y: number): boolean;
  isPointInStroke(path: Path, x: number, y: number): boolean;
  fillText(text: string, x: number, y: number, maxWidth?: number): void;
  measureText(text: string): { width: number; fontBoundingBoxAscent: number; fontBoundingBoxDescent: number };
  polyline(points: Float64Array): void;
  lineSegments(points: Float64Array): void;
  fillRects(rects: Float64Array): void;
  translate(x: number, y: number): void;
  rotate(radians: number): void;
  scale(x: number, y: number): void;
  transform(a: number, b: number, c: number, d: number, x: number, y: number): void;
  setTransform(a: number, b: number, c: number, d: number, x: number, y: number): void;
  resetTransform(): void;
  getTransform(): Matrix2D;
  setLineDash(segments: readonly number[]): void;
  getLineDash(): number[];
  createLinearGradient(x0: number, y0: number, x1: number, y1: number): CanvasGradient;
  createRadialGradient(x0: number, y0: number, r0: number, x1: number, y1: number, r1: number): CanvasGradient;
  createConicGradient(angle: number, x: number, y: number): CanvasGradient;
}
export interface CanvasSize { width: number; height: number; pixelRatio: number; textScale: number; reduceMotion: boolean }
export interface PathCommands {
  moveTo(x: number, y: number): void;
  lineTo(x: number, y: number): void;
  closePath(): void;
  rect(x: number, y: number, width: number, height: number): void;
  roundRect(x: number, y: number, width: number, height: number, radii?: number | readonly number[]): void;
  arc(x: number, y: number, radius: number, start: number, end: number, counterclockwise?: boolean): void;
  arcTo(x1: number, y1: number, x2: number, y2: number, radius: number): void;
  ellipse(x: number, y: number, rx: number, ry: number, rotation: number, start: number, end: number, counterclockwise?: boolean): void;
  bezierCurveTo(x1: number, y1: number, x2: number, y2: number, x: number, y: number): void;
  quadraticCurveTo(x1: number, y1: number, x: number, y: number): void;
}
export interface Matrix2D { a: number; b: number; c: number; d: number; e: number; f: number }
export interface Path extends PathCommands { addPath(path: Path, transform?: Matrix2D): void }
export interface VectorAsset { width: number; height: number; draw(ctx: CanvasRenderingContext2D, options?: { color?: string | readonly [number, number, number, number]; opacity?: number }): void }
export interface ShaderProps extends ViewProps { shader?: number | string; uniforms?: Uint8Array; textures?: readonly string[] }
export interface PlatformViewProps extends ViewProps { kind: string; clipPath?: string }
export interface OverlayProps extends ViewProps { anchor?: Node | null; placement?: string; onPressOutside?: (event: { sceneX: number; sceneY: number }) => void; onCancel?: () => void }
export interface ListProps<V> extends ScrollProps { items: readonly V[]; key?: (item: V, index: number) => string | number | bigint; renderItem: (item: Accessor<V>, index: Accessor<number>) => Child; estimatedItemHeight?: number; overscan?: number; horizontal?: boolean; columns?: number; gap?: number; stickyIndices?: readonly number[]; controller?: ScrollController; header?: Child; footer?: Child; empty?: Child; onEndReached?: () => void; onRefresh?: () => void; refreshing?: boolean; rtl?: boolean }
export type ColorScheme = "light" | "dark";
export type Theme = Record<string, string | number | { light: string; dark: string }>;
export interface DisplayFeature { x: number; y: number; width: number; height: number; type: "fold" | "hinge" | "cutout"; posture: "flat" | "halfOpened" | null; separating: boolean }
export interface KeyboardAnimation { durationMs: number; curve: "linear" | "ease-in-out" | "ease-in" | "ease-out" | "ios-keyboard" | "unknown" }
export interface WindowMetrics { width: number; height: number; readonly pixelWidth: number; readonly pixelHeight: number; scale: number; safeAreaInsets: Insets; viewInsets: Insets; padding: Insets; devicePixelRatio: number; displayId: number; refreshRate: number; displayFeatures: readonly DisplayFeature[]; systemGestureInsets: Insets; keyboardAnimation?: KeyboardAnimation; keyboardOcclusion?: Rect }
export interface PlatformSettings { colorScheme: ColorScheme; brightness: ColorScheme; boldText: boolean; highContrast: boolean; textScale: number; reduceMotion: boolean; reduceTransparency: boolean; locale: string; direction: "ltr" | "rtl" }
export interface ScrollController { node(): Node | null; scrollTo(x: number, y: number, animated?: boolean): void; offset(): { x: number; y: number }; overscroll(): { x: number; y: number }; stopScroll(): void; onThreshold(options: { axis?: "x" | "y" | "overscrollX" | "overscrollY"; value: number; fromEnd?: boolean; hysteresis?: number }, cb: (passed: boolean) => void): Dispose }
export interface Debug { snapshot(maxNodes?: number): string | null; layoutIssues(): string | null; memory(): string | null; sceneRect(id: number): Rect | null; rect(node: Node): Rect; setPointerTrace(enabled: boolean, consume: boolean): void; lastPointer(): string | null; probe(x: number, y: number): string; setDebugOwned(node: Node, owned: boolean): void; nodeDetail(id: number): string }
"#;
