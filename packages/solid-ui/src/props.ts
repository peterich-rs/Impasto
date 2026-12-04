import type { PullState } from "./RefreshControl.tsx";
import type { AutoCapitalize, AutofillHint } from "@impasto/solid-renderer";
import type {
  CanvasError,
  CanvasRenderingContext2D,
  CanvasSize,
  ImageProps,
  NodeHandle,
  NodeRef,
  StyleProps,
  TextProps,
  UIChildren,
  StyleInput,
  ViewStyle,
  VectorAsset,
  VectorIconDrawOptions,
  ViewEvents,
} from "@impasto/solid-renderer";
import type { InputMask } from "./field/mask.ts";
import type { ActionName, KeyboardName } from "./field/keyboard.ts";
import type { FieldController } from "./field/controller.ts";
import type { Role } from "./semantics.ts";
import type { ScrollPhysics } from "./ScrollArea.tsx";
import type { ScrollController } from "./ScrollController.ts";
import type { ButtonSize, ButtonVariant } from "./theme.ts";

export type { ImageProps, TextProps, NodeRef, UIChildren, ViewEvents };
export type { CanvasError, CanvasRenderingContext2D, CanvasSize };

export interface CanvasController {
  invalidate(): void;
  toLocal(point: { x: number; y: number }): { x: number; y: number } | null;
}

export type CanvasProps = Omit<ViewProps, "children"> & {
  children?: never;
  /** Defaults to true. Deferred canvases draw with the latest dependencies near the viewport. */
  deferWhenOffscreen?: boolean;
  draw: (context: CanvasRenderingContext2D, size: CanvasSize) => unknown;
  controller?: (controller: CanvasController | null) => void;
  onDrawError?: (error: CanvasError) => void;
};

export interface ElementProps extends StyleProps {
  ref?: NodeRef;
}

export interface ViewProps extends ElementProps, ViewEvents {
  children?: UIChildren;
  focusable?: boolean;
  role?: Role;
  accessibilityLabel?: string;
  accessibilityHint?: string;
  accessibilityValue?: string;
  semanticsHidden?: boolean;
}

export type RowProps = ViewProps;
export type ColumnProps = ViewProps;
export type GridProps = ViewProps;
export type StackProps = ViewProps;

export interface PressableState {
  readonly hovered: boolean;
  readonly pressed: boolean;
  readonly focused: boolean;
  readonly focusVisible: boolean;
  readonly disabled: boolean;
}
export interface PressableProps extends Omit<ViewProps, "children" | "style"> {
  disabled?: boolean;
  style?: StyleInput | ((state: PressableState) => StyleInput);
  children?: UIChildren | ((state: PressableState) => UIChildren);
  /** The mount-time factory for a single host, including the provided ref. */
  asChild?: import("./primitives/slot.ts").SlotHost;
}

export type ButtonHighlight = "default" | "opacity" | "scale" | "none" | {
  hover?: ViewStyle;
  active?: ViewStyle;
  selected?: ViewStyle;
};

export type ButtonProps = Omit<
  ViewProps,
  "children" | "role" | "focusable" | "onClick" | "style"
> & {
  label?: string;
  children?: PressableProps["children"];
  style?: PressableProps["style"];
  highlight?: ButtonHighlight;
  trailingIcon?: UIChildren;
  loadingIndicator?: UIChildren;
  onClick: NonNullable<ViewEvents["onClick"]>;
  active?: boolean;
  iconOnly?: boolean;
  disabled?: boolean;
  loading?: boolean;
  variant?: ButtonVariant;
  size?: ButtonSize;
  icon?: UIChildren;
  labelProps?: StyleProps;
};

export interface IconProps extends ViewProps {
  mirror?: boolean;
  /** A vector asset provided at mount selects canvas rendering. */
  asset?: VectorAsset;
  size?: number;
  color?: VectorIconDrawOptions["color"];
}

export interface SwitchProps extends ElementProps {
  accessibilityLabel?: string;
  accessibilityHint?: string;
  accessibilityValue?: string;
  checked?: boolean;
  onChange?: (checked: boolean) => void;
  disabled?: boolean;
  onLabel?: string;
  offLabel?: string;
  label?: string;
  trackProps?: StyleProps;
  labelProps?: StyleProps;
}

export interface FieldProps extends ElementProps {
  accessibilityLabel?: string;
  accessibilityHint?: string;
  autofill?: AutofillHint;
  value?: string;
  placeholder?: string;
  onChange?: (value: string) => void;
  onSubmit?: (value: string) => void;
  /** Return true to handle this key before the field edits text. */
  onKeyDown?: (key: string) => boolean;
  multiline?: boolean;
  keyboard?: KeyboardName;
  action?: ActionName;
  secure?: boolean;
  autocorrect?: boolean;
  spellcheck?: boolean;
  autocapitalize?: AutoCapitalize;
  autoFocusNext?: boolean;
  onFocus?: () => void;
  onBlur?: () => void;
  onImeAction?: (action: ActionName) => boolean;
  maxLines?: number;
  maxLength?: number;
  disabled?: boolean;
  readOnly?: boolean;
  error?: string;
  validate?: (value: string) => string | null | undefined;
  label?: string;
  rows?: number;
  mask?: InputMask;
  transform?: (value: string) => string;
  /** Receives the field controller when the field mounts. */
  controller?: (controller: FieldController) => void;
  controlProps?: StyleProps;
  textProps?: StyleProps;
  labelProps?: StyleProps;
  errorProps?: StyleProps;
  inputRef?: NodeRef;
}

export type TextAreaProps = Omit<FieldProps, "multiline">;

export interface NavigationBarProps extends ViewProps {
  scroll?: ScrollController;
  scrollEffect?: "fade-backdrop";
  title: string;
  leading?: UIChildren;
  trailing?: UIChildren;
  titleProps?: StyleProps;
}

export interface TabItem {
  id: string;
  label: string;
}

export interface TabsProps extends ViewProps {
  variant?: "underline" | "pill" | "segmented";
  /** Horizontal ScrollArea whose pages follow the same order as tabs. */
  pager?: ScrollController;
  tabs: readonly TabItem[];
  selected: string;
  onSelect: (id: string) => void;
  titleProps?: StyleProps;
  tabProps?: StyleProps;
  panelProps?: StyleProps;
}

export interface ScrollAreaProps extends ViewProps {
  axis?: "vertical" | "horizontal" | "both";
  onOffset?: (
    offset: { x: number; y: number },
    viewport: number,
  ) => void;
  viewportRef?: NodeRef;
  contentRef?: NodeRef;
  onDragEnd?: () => void;
  onDragBy?: () => void;
  initialOffset?: { x: number; y: number };
  contentMin?: number;
  /** Controller bound for the lifetime of the mounted scroll area. */
  controller?: ScrollController;
  physics?: ScrollPhysics;
  contentProps?: StyleProps;
}

export interface VirtualListProps<T> extends ElementProps {
  items: readonly T[];
  itemKey: (item: T) => string | number;
  /** Mount-time scroll axis. */
  axis?: "vertical" | "horizontal";
  estimatedItemSize?: number;
  overscan?: number;
  children?: (item: T, index: number) => UIChildren;
  recycle?: {
    typeOf: (item: T) => string;
    render: (item: () => T, index: () => number) => UIChildren;
    poolSize?: number;
  };
  empty?: () => UIChildren;
  header?: () => UIChildren;
  footer?: () => UIChildren;
  rtl?: boolean;
  error?: string;
  onRetry?: () => void;
  skeleton?: () => UIChildren;
  onEndReached?: () => void;
  /** Distance in points from the end. Defaults to estimated overscan height. */
  endReachedDistance?: number;
  sticky?: (item: T, index: number) => boolean;
  onPin?: (key: string | null) => void;
  /** Key read at mount for restoring and saving the list's scroll offset. */
  restoreKey?: string;
  onRefresh?: () => void;
  refresh?: {
    threshold?: number;
    onRefresh: () => void | Promise<void>;
    indicator?: (state: PullState) => UIChildren;
  };
  /** Controller bound for the lifetime of the mounted list. */
  controller?: import("./VirtualList.tsx").VirtualListController;
  physics?: ScrollPhysics;
  viewportProps?: StyleProps;
  contentProps?: StyleProps;
}

export interface RecyclerProps<T> extends ElementProps {
  each: readonly T[];
  keyOf: (item: T) => string | number;
  typeOf: (item: T) => string;
  render: (item: () => T, index: () => number) => UIChildren;
  start?: number;
  poolSize?: number;
  onMounted?: (rows: { key: string; id: number; index: number }[]) => void;
}

export interface RefreshControlProps extends ElementProps {
  /** Scroll controller used for the lifetime of the mounted refresh control. */
  controller: ScrollController;
  threshold?: number;
  edge?: "start" | "end";
  onRefresh: () => void | Promise<void>;
  /** Receives handlers at mount and no-op replacements at cleanup. */
  gesture: (handlers: { onDragBy: () => void; onDragEnd: () => void }) => void;
  children?: (state: PullState) => UIChildren;
}

export interface DialogProps extends ElementProps {
  open: boolean;
  onClose: () => void;
  /** Runs after the closing animation has removed the overlay. */
  onClosed?: () => void;
  title?: string;
  initialFocus?: number;
  children?: UIChildren;
  scrimProps?: StyleProps;
  contentProps?: StyleProps;
  titleProps?: StyleProps;
}

export type SheetProps = DialogProps & {
  /** Enables a drag handle that dismisses the sheet on a downward pull. */
  dragToDismiss?: boolean;
};

export interface MenuProps extends ElementProps {
  placement?: import("@impasto/solid-renderer").AnchorPlacement;
  matchWidth?: boolean;
  open: boolean;
  anchor: import("@impasto/solid-renderer").AnchorSpec["anchor"];
  onClose: () => void;
  children?: UIChildren;
  contentProps?: StyleProps;
}

export type PopoverProps = MenuProps;

export interface TooltipProps extends ElementProps {
  open: boolean;
  anchor: number;
  text: string;
  textProps?: StyleProps;
}

export interface ToastProps extends ElementProps {
  open: boolean;
  text: string;
  durationMs?: number;
  onClose: () => void;
  onClosed?: () => void;
  textProps?: StyleProps;
}

export interface KeyboardAvoidingProps extends ViewProps {
  behavior?: "padding" | "translate" | "scroll";
  target?: NodeHandle;
  enabled?: boolean;
  extraOffset?: number;
}

export interface ErrorPageProps extends ViewProps {
  message: string;
  stack?: string;
  retry: () => void;
  onCopy?: (text: string) => void | boolean | Promise<void | boolean>;
  onBack?: () => void;
  textProps?: StyleProps;
  actionProps?: StyleProps;
}

export interface OverlayRootProps extends ViewProps {}
