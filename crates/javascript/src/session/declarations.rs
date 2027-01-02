//! TypeScript declarations emitted for the built-in application modules.

use std::{collections::BTreeMap, fmt::Write};

use crate::api::MODULES;

/// Returns the seven declaration files the framework supplies to TypeScript.
pub fn type_definitions() -> BTreeMap<&'static str, String> {
    let mut files = BTreeMap::new();
    for &(module, exports) in &MODULES {
        if module == "impasto:rt" {
            let mut runtime = String::from(GLOBALS);
            runtime.push_str(
                "declare module \"impasto:rt\" {\n  import type * as T from \"impasto/types\";\n",
            );
            for &name in exports {
                let _ = writeln!(runtime, "  export const {name}: {};", runtime_type(name));
            }
            runtime.push_str("}\n");
            files.insert("impasto/globals.d.ts", runtime);
            continue;
        }
        let (path, header) = match module {
            "impasto" => (
                "impasto/index.d.ts",
                "export * from \"./types\";\nimport type * as T from \"./types\";\n",
            ),
            "impasto/motion" => (
                "impasto/motion.d.ts",
                "import type * as T from \"./types\";\n",
            ),
            "impasto/canvas" => (
                "impasto/canvas.d.ts",
                "import type * as T from \"./types\";\n",
            ),
            "impasto/debug" => (
                "impasto/debug.d.ts",
                "import type * as T from \"./types\";\n",
            ),
            _ => unreachable!("unhandled module in api::MODULES: {module}"),
        };
        let mut content = String::from(header);
        for &name in exports {
            if let Some(doc) = public_doc(name) {
                let _ = writeln!(content, "/** {doc} */");
            }
            let _ = writeln!(
                content,
                "export declare const {name}: {};",
                public_type(name)
            );
        }
        files.insert(path, content);
    }
    let types = impasto::style::ts_types::declarations() + TYPES;
    files.insert("impasto/types.d.ts", types);
    files.insert(
        "impasto/jsx-runtime.d.ts",
        "export type { JSX } from \"./types\";\n".to_owned(),
    );
    files
}

fn public_doc(name: &str) -> Option<&'static str> {
    match name {
        "onFrame" => Some(
            "Passive per-frame observer invoked before layout whenever a frame runs; does NOT schedule vsync frames on its own (pair with `requestFrame()` to keep ticking). Receives real elapsed monotonic `dtMs` since the previous active frame (falling back to the nominal refresh interval on the first frame or after lifecycle resume, with no stall clamping). Active `onFrame` subscriptions block off-thread compositor scrolling—prefer `createAnimationLoop` or `requestAnimationFrame` for demand-driven JS animations.",
        ),
        "requestFrame" => Some(
            "Requests one additional UI frame on the next vsync tick. Required to drive continuous loops paired with `onFrame()`.",
        ),
        "createFrameClock" => Some(
            "Creates a demand-driven shared frame ticker backed by a single `requestAnimationFrame` registration; sleeps at 0 FPS when empty and supports `pause()` / `resume()` / `step(dtMs)` for deterministic testing.",
        ),
        "createAnimationLoop" => Some(
            "Creates a demand-driven animation loop multiplexed onto the runtime's shared `FrameClock`, with automatic `requestFrameRate` acquisition/release, `reduceMotion` handling, `maxDtMs` clamping, and reactive owner cleanup.",
        ),
        "motionValue" => Some(
            "Creates a native Rust scalar `MotionValue` in the engine's `MotionGraph` (zero per-frame JS callbacks; supports derived math, bindings, and off-thread `CompositorProgram` execution).",
        ),
        "bindMotion" => Some(
            "Binds native `MotionValue` / `DerivedValue` nodes directly to a View or ShaderEffect (`translateX`, `translateY`, `scale`, `scaleX`, `scaleY`, `rotate`, `opacity` in `0..1`, `borderRadius`, `uniform:0..31`). Auto-cleans up on owner disposal.",
        ),
        "bindScroll" => Some(
            "Binds a Scroll node's live scroll offset directly into a native `MotionValue` without per-frame JS scroll listeners.",
        ),
        "play" => Some(
            "Starts an immutable `AnimationSpec` timeline natively on the engine clock and returns an `AnimationHandle` whose `finished` Promise resolves exactly once.",
        ),
        "invalidateCanvas" => Some(
            "Marks a single `<Canvas>` node dirty for redraw on the next frame without triggering layout or repainting sibling nodes.",
        ),
        _ => None,
    }
}

fn public_type(name: &str) -> &'static str {
    match name {
        "signal" => "<V>(value: V, options?: T.ReactiveOptions<V>) => T.Signal<V>",
        "computed" => {
            "<V>(compute: () => V | Promise<V>, options?: T.ComputedOptions<V>) => T.Accessor<V>"
        }
        "effect" => "(effect: () => void | T.Dispose) => void",
        "flush" => "T.Flush",
        "untracked" => "<V>(run: () => V) => V",
        "cleanup" => "(dispose: T.Dispose) => void",
        "resource" => "T.CreateResource",
        "selector" => {
            "<K>(source: T.Accessor<K>, equals?: (key: K, value: K) => boolean) => T.Selector<K>"
        }
        "store" => "<T extends object>(initial: T) => [T.Store<T>, T.SetStore<T>]",
        "reconcile" => "<T>(next: T, options?: T.ReconcileOptions) => T.StoreModifier<T>",
        "produce" => "<T>(fn: (draft: T) => void) => T.StoreModifier<T>",
        "unwrap" => "<T>(value: T) => T",
        "context" => "<V>(initial?: V) => T.Context<V>",
        "ErrorBoundary" => {
            "T.Component<{ children?: T.Child; fallback: (error: unknown, reset: T.Dispose) => T.Child }>"
        }
        "Loading" => "T.Component<{ children?: T.Child; fallback?: T.Child }>",
        "isPending" => "(read: () => unknown) => boolean",
        "split" => "T.SplitFn",
        "If" => {
            "<V>(props: { when: V; else?: T.Child; children?: T.Child | ((value: T.Accessor<NonNullable<V>>) => T.Child) }) => T.Child"
        }
        "Each" => {
            "<V>(props: { of: readonly V[]; key?: (item: V, index: number) => unknown; children: (item: T.Accessor<V>, index: T.Accessor<number>) => T.Child }) => T.Child"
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
        "List" => "<V, K = unknown>(props: T.ListProps<V, K>) => T.Node",
        "setTheme" => "(theme: T.Theme) => void",
        "setColorScheme" => "(scheme: T.ColorScheme) => void",
        "token" => "(name: string) => T.Accessor<string | number | undefined>",
        "colorScheme" => "() => T.ColorScheme",
        "onLayout" => "(callback: () => void) => T.Dispose",
        "onFrame" => "(callback: (dtMs: number) => void) => T.Dispose",
        "requestFrame" | "dismissKeyboard" => "() => void",
        "createFrameClock" => "(options?: T.FrameClockOptions) => T.FrameClock",
        "createAnimationLoop" => {
            "(step: T.FrameClockCallback, options?: T.AnimationLoopOptions) => T.AnimationLoop"
        }
        "createScrollController" => "() => T.ScrollController",
        "createListPool" => "(options?: { maxPerType?: number }) => T.ListPool",
        "createListStore" => "<V>(initial?: readonly V[]) => T.ListStore<V>",
        "pointerPosition" => "() => T.Point",
        "compositionCapabilities" => {
            "(kind: string) => { rectOverlay: boolean; sceneComposited: boolean; accessible: boolean; interactive: boolean }"
        }
        "windowMetrics" => "() => T.WindowMetrics",
        "platformSettings" => "() => T.PlatformSettings",
        "Path2D" => "new (source?: string | T.Path) => T.Path",
        "createOffscreenCanvas" => "(width: number, height: number) => T.OffscreenCanvas",
        "prefetchImage" => "(source: string) => Promise<void>",
        "clearImageCache" => "(scope?: \"memory\" | \"disk\" | \"all\") => Promise<void>",
        "registerShaderProgram" => "(name: string, sksl: string, frameClock?: boolean) => number",
        "onBack" => "(callback: () => boolean | void) => T.Dispose",
        "onBackGesture" => {
            "(callback: (phase: T.BackGesturePhase, value: number) => boolean | void) => T.Dispose"
        }
        "setBackEnabled" => "(enabled: boolean) => void",
        "setFrameRatePolicy" => "(policy: T.FrameRatePolicy) => void",
        "requestFrameRate" => "(policy: T.FrameRatePolicy) => T.Dispose",
        "bindKeymap" => {
            "(node: T.Node, bindings: readonly { key: string; action: string }[], handler: (action: string) => boolean | void) => T.Dispose"
        }
        "focused" => "() => T.Node | null",
        "registerTopLayer" => "(layer: T.Node | (() => T.Child)) => T.Dispose",
        "animate" => "T.AnimateFn",
        "motionValue" => "(initial?: number) => T.MotionValue",
        "add" | "sub" | "mul" | "div" => {
            "(a: T.MotionReadable | number, b: T.MotionReadable | number) => T.DerivedMotionValue"
        }
        "mod" => "(a: T.MotionReadable, divisor: number) => T.DerivedMotionValue",
        "interpolate" => {
            "(input: T.MotionReadable, config: T.InterpolateConfig) => T.DerivedMotionValue"
        }
        "diffClamp" => {
            "(input: T.MotionReadable, min: number, max: number) => T.DerivedMotionValue"
        }
        "bindMotion" => "(node: T.Node, bindings: T.MotionBindings) => T.Dispose",
        "bindScroll" => {
            "(scrollNode: T.Node, target: T.MotionValue, options?: { axis?: \"x\" | \"y\" | \"overscrollX\" | \"overscrollY\" | \"paintX\" | \"paintY\"; includeOverscroll?: boolean }) => T.Dispose"
        }
        "timing" => "T.TimingBuilder",
        "spring" => "T.SpringBuilder",
        "decay" => "(target: T.MotionValue, options?: T.DecayOptions) => T.AnimationSpec",
        "keyframes" => "T.KeyframesBuilder",
        "delay" => "(durationMs: number) => T.AnimationSpec",
        "sequence" | "parallel" => {
            "(...specs: (T.AnimationSpec | readonly T.AnimationSpec[])[]) => T.AnimationSpec"
        }
        "stagger" => {
            "(delayMs: number, specs: readonly T.AnimationSpec[], options?: T.StaggerOptions) => T.AnimationSpec"
        }
        "loop" => "(spec: T.AnimationSpec, options?: T.LoopOptions) => T.AnimationSpec",
        "play" => "(spec: T.AnimationSpec, options?: T.PlayOptions) => T.AnimationHandle",
        "createMotion" => {
            "<P extends Record<string, (...args: never[]) => T.AnimationSpec> = Record<string, never>>(presets?: P) => T.MotionKit & P"
        }
        "invalidateCanvas" => "(node: T.Node) => void",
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
declare function requestAnimationFrame(callback: (timeMs: number) => void): number;
declare function cancelAnimationFrame(handle: number): void;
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
export interface ComputedOptions<V> extends ReactiveOptions<V> { initialValue?: V }
export type Selector<K> = (key: K) => boolean;
export type Store<T> = Readonly<T>;
export interface ReconcileOptions { key?: string | null; merge?: boolean }
export interface StoreModifier<T> { readonly __storeModifier: unique symbol; readonly __value?: T }
export interface SetStore<T> {
  (value: Partial<T> | ((prev: Store<T>) => Partial<T>) | StoreModifier<T>): void;
  <K1 extends keyof T>(k1: K1, value: T[K1] | Partial<T[K1]> | ((prev: Store<T[K1]>) => T[K1]) | StoreModifier<T[K1]>): void;
  <K1 extends keyof T, K2 extends keyof T[K1]>(k1: K1, k2: K2, value: T[K1][K2] | Partial<T[K1][K2]> | ((prev: Store<T[K1][K2]>) => T[K1][K2]) | StoreModifier<T[K1][K2]>): void;
  (...args: readonly unknown[]): void;
}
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
export interface SplitFn {
  <P extends object, K1 extends readonly (keyof P)[]>(props: P, keys1: K1): [Pick<P, K1[number]>, Omit<P, K1[number]>];
  <P extends object, K1 extends readonly (keyof P)[], K2 extends readonly (keyof P)[]>(props: P, keys1: K1, keys2: K2): [Pick<P, K1[number]>, Pick<P, K2[number]>, Omit<P, K1[number] | K2[number]>];
  <P extends object, K1 extends readonly (keyof P)[], K2 extends readonly (keyof P)[], K3 extends readonly (keyof P)[]>(props: P, keys1: K1, keys2: K2, keys3: K3): [Pick<P, K1[number]>, Pick<P, K2[number]>, Pick<P, K3[number]>, Omit<P, K1[number] | K2[number] | K3[number]>];
  <P extends object, K1 extends readonly (keyof P)[], K2 extends readonly (keyof P)[], K3 extends readonly (keyof P)[], K4 extends readonly (keyof P)[]>(props: P, keys1: K1, keys2: K2, keys3: K3, keys4: K4): [Pick<P, K1[number]>, Pick<P, K2[number]>, Pick<P, K3[number]>, Pick<P, K4[number]>, Omit<P, K1[number] | K2[number] | K3[number] | K4[number]>];
  <P extends object, K1 extends readonly (keyof P)[], K2 extends readonly (keyof P)[], K3 extends readonly (keyof P)[], K4 extends readonly (keyof P)[], K5 extends readonly (keyof P)[]>(props: P, keys1: K1, keys2: K2, keys3: K3, keys4: K4, keys5: K5): [Pick<P, K1[number]>, Pick<P, K2[number]>, Pick<P, K3[number]>, Pick<P, K4[number]>, Pick<P, K5[number]>, Omit<P, K1[number] | K2[number] | K3[number] | K4[number] | K5[number]>];
}
export type Ref = ((node: Node) => void) | Signal<Node | null>;
export type StyleProp<S = ViewStyle> = S | false | null | undefined | readonly StyleProp<S>[];
export interface Point { x: number; y: number }
export interface Rect extends Point { width: number; height: number }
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
export interface KeyEvent extends RoutedEvent {
  readonly key: string;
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
export type SemanticsRole =
  | "generic"
  | "text"
  | "button"
  | "image"
  | "scroll"
  | "switch"
  | "textbox"
  | "searchbox"
  | "textarea"
  | "tablist"
  | "tab"
  | "tabpanel"
  | "checkbox"
  | "radio"
  | "radiogroup"
  | "slider"
  | "listbox"
  | "option"
  | "tree"
  | "treeitem"
  | "table"
  | "combobox"
  | "menu"
  | "menuitem"
  | "separator"
  | "dialog"
  | "alertdialog"
  | "alert"
  | "status"
  | "progressbar"
  | "list"
  | "listitem"
  | "group"
  | "spinbutton"
  | "complementary"
  | "toolbar"
  | "heading"
  | "link";
export interface ViewState {
  disabled?: boolean;
  selected?: boolean;
  checked?: boolean;
  expanded?: boolean;
  invalid?: boolean;
  indeterminate?: boolean;
  pressed?: boolean;
  busy?: boolean;
}
export type KeyboardType = "text" | "number" | "numeric" | "decimal" | "phone" | "phone-pad" | "email" | "email-address" | "url" | "password";
export type AutofillHint = "username" | "password" | "newUsername" | "newPassword" | "email" | "emailAddress";
export type OverlayPlacement =
  | "top"
  | "top-start"
  | "top-center"
  | "top-end"
  | "bottom"
  | "bottom-start"
  | "bottom-center"
  | "bottom-end"
  | "left"
  | "left-start"
  | "left-center"
  | "left-end"
  | "right"
  | "right-start"
  | "right-center"
  | "right-end";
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
  state?: ViewState;
  group?: string | boolean;
  role?: SemanticsRole;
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
  focusScope?: boolean;
  tabOrder?: number;
  onClick?: GestureHandler;
  onClickCapture?: GestureHandler;
  onSecondaryClick?: GestureHandler;
  onSecondaryClickCapture?: GestureHandler;
  onPress?: () => void;
  onRelease?: () => void;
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
  onKeyUp?: (event: KeyEvent) => void;
  onKeyUpCapture?: (event: KeyEvent) => void;
  onKeyDown?: (event: KeyEvent) => void;
  onKeyDownCapture?: (event: KeyEvent) => void;
  onScroll?: (x: number, y: number) => void;
  observeScrollOffset?: (x: number, y: number) => void;
  onLayout?: (rect: Rect & { node: number; sceneX: number; sceneY: number; contentW: number; contentH: number }) => void;
  onSizeChange?: (size: { width: number; height: number; node: number }) => void;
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
export type ScrollMotionPhase = "idle" | "dragging" | "coasting" | "settling";
export type ScrollPhysics = "bouncing" | "clamping" | ScrollPhysicsConfig;
export interface ScrollProps extends ViewProps<ScrollStyle> { axis?: "vertical" | "horizontal" | "both"; controller?: ScrollController; physics?: ScrollPhysics; onScrollPhaseChange?: (phase: ScrollMotionPhase, info: { vx: number; vy: number }) => void }
export interface InputProps extends ViewProps<InputStyle> { value?: string; placeholder?: string; multiline?: boolean; secure?: boolean; readOnly?: boolean; keyboardType?: KeyboardType; returnKeyType?: ImeAction; autofill?: AutofillHint; onChange?: (text: string) => void; onSubmit?: () => void; onImeAction?: (action: ImeAction) => boolean | void; onSelectionChange?: (start: number, end: number) => void }
export interface ImageAsset { uri: string; width: number; height: number; scales?: readonly number[] }
export interface ImageLoad { source: string; width: number; height: number }
export interface ImageLoadError { source: string; code: string; message: string }
export interface ImageProps extends ViewProps<ImageStyle> {
  source?: string | ImageAsset;
  objectFit?: "cover" | "contain" | "fill" | "none" | "scale-down";
  tintColor?: string;
  onLoad?: (event: ImageLoad) => void;
  onError?: (error: ImageLoadError) => void;
}
export interface CanvasError { name: "CanvasError"; api?: string; code: string; message: string }
export interface CanvasProps extends ViewProps { onError?: (error: CanvasError) => boolean | void; draw?: (ctx: CanvasRenderingContext2D, size: CanvasSize) => void; deferWhenOffscreen?: boolean }
export interface CanvasGradient { addColorStop(offset: number, color: string): void }
export interface CanvasPattern { setTransform(transform?: Matrix2D): void; setTransform(a: number, b: number, c: number, d: number, e: number, f: number): void }
export interface OffscreenCanvas {
  readonly id: string;
  readonly width: number;
  readonly height: number;
  getContext(kind: "2d"): CanvasRenderingContext2D;
  commit(): void;
  dispose(): void;
}
export interface CanvasRenderingContext2D extends PathCommands {
  fillStyle: string | CanvasGradient | CanvasPattern;
  strokeStyle: string | CanvasGradient | CanvasPattern;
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
  drawImage(source: string | OffscreenCanvas, dx: number, dy: number): void;
  drawImage(source: string | OffscreenCanvas, dx: number, dy: number, dw: number, dh: number): void;
  drawImage(source: string | OffscreenCanvas, sx: number, sy: number, sw: number, sh: number, dx: number, dy: number, dw: number, dh: number): void;
  isPointInPath(x: number, y: number, rule?: "nonzero" | "evenodd"): boolean;
  isPointInPath(path: Path, x: number, y: number, rule?: "nonzero" | "evenodd"): boolean;
  isPointInStroke(x: number, y: number): boolean;
  isPointInStroke(path: Path, x: number, y: number): boolean;
  fillText(text: string, x: number, y: number, maxWidth?: number): void;
  strokeText(text: string, x: number, y: number, maxWidth?: number): void;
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
  createPattern(source: string | OffscreenCanvas, repetition?: "repeat" | "repeat-x" | "repeat-y" | "no-repeat" | ""): CanvasPattern | null;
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
export interface Path extends PathCommands {
  addPath(path: Path, transform?: Matrix2D): void;
  readonly totalLength: number;
  pointAt(distance: number): { x: number; y: number; tx: number; ty: number } | null;
  trim(start: number, end: number): Path;
}
export interface VectorAsset { width: number; height: number; draw(ctx: CanvasRenderingContext2D, options?: { color?: string | readonly [number, number, number, number]; opacity?: number }): void }
export interface ShaderProps extends ViewProps { shader?: number | string; uniforms?: Uint8Array; textures?: readonly string[] }
export interface PlatformViewProps extends ViewProps { kind: string; clipPath?: string }
export interface OverlayProps extends ViewProps { anchor?: Node | null; placement?: OverlayPlacement; onPressOutside?: (event: { sceneX: number; sceneY: number }) => void; onCancel?: () => void }
/** Range sources use positional identity. Return the requested window and its total,
 * or supply itemCount and return just the rows. Reads inside queryRange are reactive.
 * followEnd sticks to the measured end until the reader scrolls away. */
export interface ListPool { maxPerType(): number; clear(): void }
export interface ListStore<V> {
  readonly length: number;
  at(index: number): V | undefined;
  snapshot(): V[];
  reset(items: readonly V[]): void;
  insert(at: number, ...items: readonly V[]): void;
  push(...items: readonly V[]): void;
  remove(at: number, count?: number): void;
  update(index: number, next: V | ((prev: V, index: number) => V)): void;
  updateMany(updates: readonly (readonly [number, V | ((prev: V, index: number) => V)] | { index: number; value: V | ((prev: V, index: number) => V) })[]): void;
  move(from: number, to: number): void;
  batch(run: () => void): void;
}
export interface ListItemAnimationConfig { enabled?: boolean; stiffness?: number; damping?: number; insert?: boolean; remove?: boolean; move?: boolean }
export type ListLayoutMode = "linear" | "masonry";
export interface ListSeparator { color: string; thickness?: number; insetStart?: number; insetEnd?: number }
export type ListSnapOption = boolean | { align?: ListAlign };
export interface ListRangeInfo { visible: { start: number; end: number }; mounted: { start: number; end: number }; prefetch: { start: number; end: number }; direction: -1 | 0 | 1 }
export interface ListViewabilityConfig { itemVisiblePercentThreshold?: number; minimumViewTimeMs?: number; waitForInteraction?: boolean }
export interface ListViewabilityInfo { viewable: readonly number[]; entered: readonly number[]; exited: readonly number[] }
export type ListProps<V, K = unknown> = ScrollProps & (
  | { items: readonly V[]; key?: (item: V, index: number) => string | number | bigint; itemCount?: never; queryRange?: never; store?: never; filter?: never }
  | { items?: never; key?: (item: V, index: number) => string | number | bigint; itemCount?: never; queryRange: (offset: number, limit: number) => { total: number; rows: readonly V[] }; store?: never; filter?: never }
  | { items?: never; key?: (item: V, index: number) => string | number | bigint; itemCount: number; queryRange: (offset: number, limit: number) => readonly V[] | { total: number; rows: readonly V[] }; store?: never; filter?: never }
  | { items?: never; key?: never; itemCount?: never; queryRange?: never; store: ListStore<V>; filter?: ((item: V, rawIndex: number) => boolean) | null }
) & {
  followEnd?: boolean;
  renderItem: (item: Accessor<V>, index: Accessor<number>, type: K) => Child;
  itemType?: (item: V, index: number) => K;
  maxPoolSizePerType?: number;
  pool?: ListPool;
  itemAnimation?: boolean | ListItemAnimationConfig;
  layoutMode?: ListLayoutMode;
  span?: (item: V, index: number) => number;
  inverted?: boolean;
  snapToItem?: ListSnapOption;
  separator?: ListSeparator;
  estimatedItemHeight?: number;
  overscan?: number;
  columns?: number;
  gap?: number;
  stickyIndices?: readonly number[];
  header?: Child;
  footer?: Child;
  empty?: Child;
  onEndReached?: () => void;
  onRangeChange?: (info: ListRangeInfo) => void;
  onPrefetch?: (info: ListRangeInfo) => void;
  viewability?: ListViewabilityConfig;
  onViewableItemsChanged?: (info: ListViewabilityInfo) => void;
  onRefresh?: () => void;
  refreshing?: boolean;
  rtl?: boolean;
};
export type ColorScheme = "light" | "dark";
export type FrameRatePolicy = "high" | "adaptive" | "60" | "30" | "24";
export type FrameClockCallback = (dtMs: number, nowMs: number) => boolean | void;
export interface FrameClockOptions { maxDtMs?: number; frameRate?: FrameRatePolicy | false }
export interface FrameClock { subscribe(callback: FrameClockCallback): Dispose; readonly running: boolean; readonly size: number; pause(): void; resume(): void; step(dtMs: number): void; dispose(): void }
export interface AnimationLoopOptions { maxDtMs?: number; frameRate?: FrameRatePolicy | false; respectReduceMotion?: boolean; clock?: FrameClock }
export interface AnimationLoop { start(): void; stop(): void; readonly running: boolean }
export type MotionEndReason = "completed" | "cancelled" | "interrupted" | "targetRemoved" | "reducedMotion" | "runtimeDisposed";
export type MotionEasing = "linear" | "easeIn" | "easeOut" | "easeInOut" | readonly [number, number, number, number];
export type ExtrapolateMode = "extend" | "clamp" | "identity";
export type StartPolicy = "firstDisplayFrame" | "absoluteTime" | "continueFromPrevious";
export interface InterpolateConfig { inputRange: readonly number[]; outputRange: readonly (number | string)[]; extrapolate?: ExtrapolateMode; extrapolateLeft?: ExtrapolateMode; extrapolateRight?: ExtrapolateMode }
export interface DerivedMotionValue {
  get(): number;
  dispose(): void;
  add(other: MotionReadable | number): DerivedMotionValue;
  sub(other: MotionReadable | number): DerivedMotionValue;
  mul(other: MotionReadable | number): DerivedMotionValue;
  div(other: MotionReadable | number): DerivedMotionValue;
  mod(divisor: number): DerivedMotionValue;
  clamp(min: number, max: number): DerivedMotionValue;
  interpolate(config: InterpolateConfig): DerivedMotionValue;
  diffClamp(min: number, max: number): DerivedMotionValue;
}
export interface MotionValue extends DerivedMotionValue {
  set(value: number): void;
  setOffset(offset: number): void;
  flattenOffset(): void;
  extractOffset(): void;
}
export type MotionReadable = MotionValue | DerivedMotionValue;
export type MotionPropKey = "translateX" | "translateY" | "scale" | "scaleX" | "scaleY" | "rotate" | "opacity" | "borderRadius" | `uniform:${number}`;
export type MotionBindings = Partial<Record<MotionPropKey, MotionReadable>>;
export type MotionTargetValue = number | string | readonly [number | string, number | string];
export type MotionTargets = Partial<Record<MotionPropKey, MotionTargetValue>>;
export interface AnimationSpec { readonly __animationSpec?: unique symbol }
export interface AnimationFinished { readonly finished: boolean; readonly reason: MotionEndReason }
export interface AnimationHandle { readonly id: number; readonly finished: Promise<AnimationFinished>; stop(): void; finish(): void }
export interface TimingOptions { duration?: number; easing?: MotionEasing; delay?: number; from?: number | string; frameRate?: number }
export interface SpringOptions { stiffness?: number; damping?: number; mass?: number; velocity?: number; restDisplacement?: number; restVelocity?: number; delay?: number; from?: number | string; frameRate?: number }
export interface DecayOptions { from?: number; velocity?: number; deceleration?: number; clamp?: readonly [number, number]; bounce?: boolean; frameRate?: number }
export type KeyframeStopInput = number | string | { offset?: number; value: number | string; easing?: MotionEasing };
export interface KeyframesOptions { duration?: number; delay?: number; frameRate?: number }
export interface StaggerOptions { from?: "first" | "last" | "center" | number }
export interface LoopOptions { iterations?: number }
export interface PlayOptions { startPolicy?: StartPolicy; frameRate?: number }
export interface AnimateOptions extends TimingOptions, SpringOptions { type?: "timing" | "spring" | "keyframes"; startPolicy?: StartPolicy }
export interface TimingBuilder {
  (target: MotionValue, to: MotionTargetValue, options?: TimingOptions): AnimationSpec;
  (node: Node, targets: MotionTargets, options?: TimingOptions): AnimationSpec;
}
export interface SpringBuilder {
  (target: MotionValue, to: MotionTargetValue, options?: SpringOptions): AnimationSpec;
  (node: Node, targets: MotionTargets, options?: SpringOptions): AnimationSpec;
}
export interface KeyframesBuilder {
  (target: MotionValue, stops: readonly KeyframeStopInput[], options?: KeyframesOptions): AnimationSpec;
  (node: Node, targets: Partial<Record<MotionPropKey, readonly KeyframeStopInput[]>>, options?: KeyframesOptions): AnimationSpec;
}
export interface AnimateFn {
  (node: Node, targets: MotionTargets, options?: AnimateOptions): AnimationHandle;
}
export interface MotionKit {
  fadeIn(node: Node, options?: TimingOptions): AnimationSpec;
  fadeOut(node: Node, options?: TimingOptions): AnimationSpec;
  scaleIn(node: Node, options?: TimingOptions & SpringOptions): AnimationSpec;
  slideIn(node: Node, options?: TimingOptions & SpringOptions & { distance?: number }): AnimationSpec;
  springPop(node: Node, options?: SpringOptions & { from?: number }): AnimationSpec;
  play(spec: AnimationSpec, options?: PlayOptions): AnimationHandle;
  animate(node: Node, targets: MotionTargets, options?: AnimateOptions): AnimationHandle;
  timing: TimingBuilder;
  spring: SpringBuilder;
  decay(target: MotionValue, options?: DecayOptions): AnimationSpec;
  keyframes: KeyframesBuilder;
  delay(durationMs: number): AnimationSpec;
  sequence(...specs: (AnimationSpec | readonly AnimationSpec[])[]): AnimationSpec;
  parallel(...specs: (AnimationSpec | readonly AnimationSpec[])[]): AnimationSpec;
  stagger(delayMs: number, specs: readonly AnimationSpec[], options?: StaggerOptions): AnimationSpec;
  loop(spec: AnimationSpec, options?: LoopOptions): AnimationSpec;
}
export type Theme = Record<string, string | number | { light: string; dark: string }>;
export interface DisplayFeature { x: number; y: number; width: number; height: number; type: "fold" | "hinge" | "cutout"; posture: "flat" | "halfOpened" | null; separating: boolean }
export interface KeyboardAnimation { durationMs: number; curve: "linear" | "ease-in-out" | "ease-in" | "ease-out" | "ios-keyboard" | "unknown" }
export interface WindowMetrics { width: number; height: number; readonly pixelWidth: number; readonly pixelHeight: number; safeAreaInsets: Insets; viewInsets: Insets; devicePixelRatio: number; displayId: number; refreshRate: number; displayFeatures: readonly DisplayFeature[]; systemGestureInsets: Insets; titlebarArea: Rect; isFullscreen: boolean; keyboardAnimation?: KeyboardAnimation; keyboardOcclusion?: Rect }
export interface PlatformSettings { colorScheme: ColorScheme; boldText: boolean; highContrast: boolean; textScale: number; reduceMotion: boolean; reduceTransparency: boolean; locale: string; direction: "ltr" | "rtl" }
export type ListAlign = "start" | "center" | "end";
export interface ScrollController { node(): Node | null; scrollTo(x: number, y: number, animated?: boolean): void; scrollToIndex(index: number, options?: { align?: ListAlign; animated?: boolean }): void; visibleRange(): { start: number; end: number } | null; offset(): { x: number; y: number }; overscroll(): { x: number; y: number }; phase(): ScrollMotionPhase; stopScroll(): void; onThreshold(options: { axis?: "x" | "y" | "overscrollX" | "overscrollY"; value: number; fromEnd?: boolean; hysteresis?: number }, cb: (passed: boolean) => void): Dispose; onPhaseChange(cb: (phase: ScrollMotionPhase, info: { vx: number; vy: number }) => void): Dispose }
export interface Debug { snapshot(maxNodes?: number): string | null; layoutIssues(): string | null; memory(): string | null; sceneRect(id: number): Rect | null; rect(node: Node): Rect; setPointerTrace(enabled: boolean, consume: boolean): void; lastPointer(): string | null; probe(x: number, y: number): string; setDebugOwned(node: Node, owned: boolean): void; nodeDetail(id: number): string }
"#;
