import "@impasto/solid-renderer/jsx";
import "./theme-bind.ts";
export { Canvas } from "./Canvas.tsx";
export type { CanvasController, CanvasProps } from "./props.ts";
export type {
  CanvasComposite,
  CanvasError,
  CanvasGradient,
  CanvasRenderingContext2D,
  CanvasSize,
  FillRule,
  Matrix2D,
  TextMetrics,
} from "@impasto/solid-renderer";
export { Path2D } from "@impasto/solid-renderer";
export { Button } from "./Button.tsx";
export type { ButtonHighlight, ButtonProps } from "./props.ts";
export { Column } from "./Column.tsx";
export type { ColumnProps } from "./props.ts";
export { RepaintBoundary, View } from "./View.tsx";
export { ExternalTexture, type ExternalTextureProps } from "./ExternalTexture.tsx";
export { GpuView, type GpuViewProps } from "./GpuView.tsx";
export {
  ShaderEffect, createShaderProgram, shaderBackdropTexture,
  type ShaderEffectController, type ShaderEffectProps, type ShaderProgram,
} from "./ShaderEffect.tsx";
export { PlatformView, type PlatformViewProps } from "./PlatformView.tsx";
export type { ViewProps } from "./props.ts";
export { Spinner, type SpinnerProps } from "./Spinner.tsx";
export { Stack } from "./Stack.tsx";
export type { StackProps } from "./props.ts";
export { Grid } from "./Grid.tsx";
export type { GridProps } from "./props.ts";
export { Masonry, type MasonryProps } from "./Masonry.tsx";
export { Pressable } from "./Pressable.tsx";
export type { PressableProps } from "./props.ts";
export { Image, type ImageProps } from "./Image.tsx";
export {
  clearImageCache,
  prefetchImage,
  type ImageAsset,
  type ImageCacheScope,
  type ImageErrorCode,
  type ImageErrorEvent,
  type ImageLoadEvent,
} from "@impasto/solid-renderer";
export { Dialog } from "./Dialog.tsx";
export {
  ErrorPage,
  installErrorHooks,
  messageOf,
  reportError,
  stackOf,
  useErrorHandler,
} from "./errors.tsx";
export { Field } from "./Field.tsx";
export type { FieldController } from "./field/controller.ts";
export { Text, InlineBox, type InlineBoxProps, type TextProps } from "@impasto/solid-renderer";
export { TextArea } from "./TextArea.tsx";
export { Icon } from "./Icon.tsx";
export { SafeAreaView, useWindowMetrics, useSafeAreaInsets, useKeyboardHeight } from "./SafeArea.tsx";
export type { Edge, SafeAreaViewProps } from "./SafeArea.tsx";
export { KeyboardAvoidingView } from "./KeyboardAvoidingView.tsx";
export { Menu, Popover } from "./Menu.tsx";
export { NavigationBar } from "./NavigationBar.tsx";
export { OverlayRoot, useOverlay } from "./overlay/OverlayRoot.tsx";
export { Row } from "./Row.tsx";
export type {
  DialogProps,
  ElementProps,
  ErrorPageProps,
  FieldProps,
  IconProps,
  KeyboardAvoidingProps,
  MenuProps,
  NavigationBarProps,
  OverlayRootProps,
  PopoverProps,
  RecyclerProps,
  RefreshControlProps,
  RowProps,
  ScrollAreaProps,
  SheetProps,
  SwitchProps,
  TabsProps,
  TextAreaProps,
  ToastProps,
  TooltipProps,
  VirtualListProps,
} from "./props.ts";
export {
  ScrollArea,
  bouncing,
  clamping,
  type ScrollPhysics,
} from "./ScrollArea.tsx";
export {
  createScrollController,
  createScrollLink,
} from "./ScrollController.ts";
export type { ScrollController, ScrollLinkOptions } from "./ScrollController.ts";
export { consumeScrollOverflow } from "./ScrollGroup.tsx";
export { NestedScrollView, type NestedScrollViewProps } from "./NestedScrollView.tsx";
export { bindScrollStyle, interpolate, interpolateColor, type ScrollStyleBindings, type ScrollCurve, type ScrollColorCurve } from "./scroll-style.ts";
export { useScrollThreshold, useScrollSegment, type ScrollThresholdOptions } from "./scroll-rules.ts";
export { RefreshControl, type PullState } from "./RefreshControl.tsx";
export { Sheet } from "./Sheet.tsx";
export { Switch } from "./Switch.tsx";
export { Tabs } from "./Tabs.tsx";
export { Toast } from "./Toast.tsx";
export { Tooltip } from "./Tooltip.tsx";
export { Recycler } from "./Recycler.tsx";
export { VirtualList, VirtualGrid, createVirtualListController, type VirtualListController, type VirtualGridProps } from "./VirtualList.tsx";
export { Role } from "./semantics.ts";
export { autoFocus, bindFocusRing, useFocus } from "./focus.ts";
export { t, messagesFor } from "./i18n.ts";
export { decimal, phone, currency } from "./field/mask.ts";
export { useTheme, type ThemeOverrides } from "./use-theme.ts";
export { ThemeProvider, type ThemeProviderProps } from "./ThemeProvider.tsx";
export { defineRecipe, defineSlotRecipe, type VariantSelection } from "./recipe.ts";
export { extendThemeTokens } from "./theme-bind.ts";
export {
  createTheme,
  currentLocale,
  installThemePort,
  minTarget,
  resolveTheme,
  setDensity,
  type ButtonSize,
  type ButtonVariant,
  type Density,
  type Palette,
  type PlatformSnapshot,
  type Shape,
  type Theme,
  type ThemePort,
  type Typography,
} from "./theme.ts";

export type { NodeRef, UIChildren, ViewEvents, StyleProps, StyleInput, ViewStyle } from "@impasto/solid-renderer";

export {
  ColorFilter, EdgeBorder, HighlightBorder, ImageColorFilter, InsetShadow, Ripple, Shimmer, Vibrancy,
  type ColorFilterProps, type ColorMatrix, type EdgeBorderProps, type HighlightBorderProps,
  type ImageColorFilterProps, type InsetShadowProps, type MaterialColor, type RippleProps,
  type ShimmerProps, type VibrancyProps,
} from "./Materials.tsx";

export { SelectableText, type SelectableTextProps } from "./SelectableText.tsx";
export {
  Checkbox,
  RadioGroup,
  Slider,
  Select,
  Combobox,
  type CheckboxProps,
  type RadioItemProps,
  type SliderProps,
  type SelectProps,
  type ComboboxProps,
  type Choice,
} from "./styled-forms.tsx";
export { SplitPane } from "./primitives/split-pane.tsx";
export { ListBox, Tree, VirtualTable } from "./primitives/collection.tsx";
export { SelectionArea, type SelectionAreaProps } from "./selection/SelectionArea.tsx";
export type { SelectionAction } from "./selection/context.ts";

export { BottomTabBar, type BottomTabBarProps, type BottomTabItem } from "./BottomTabBar.tsx";
export { Scaffold, type ScaffoldProps } from "./Scaffold.tsx";
export {
  Avatar, Badge, Card, Divider, ProgressBar,
  type AvatarProps, type BadgeProps, type CardProps, type DividerProps, type ProgressBarProps,
} from "./visual-controls.tsx";
export { ToastProvider, createToastManager, useToast, type ToastId, type ToastMessage } from "./ToastProvider.tsx";
export { ViewPager, createViewPagerController, type ViewPagerProps, type ViewPagerController } from "./ViewPager.tsx";
