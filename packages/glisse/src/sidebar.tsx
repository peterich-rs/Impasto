import {
  bindKeymap,
  cleanup,
  context,
  effect,
  onBack,
  Overlay,
  registerTopLayer,
  signal,
  split,
  Text,
  View,
  windowMetrics,
  type Accessor,
  type Child,
  type GestureEvent,
  type Node,
  type PointerEvent,
  type Ref,
  type StyleProp,
  type ViewProps,
  type ViewStyle,
} from "impasto";
import { bindMotion } from "impasto/motion";
import { Button, type ButtonProps } from "./button";
import { forwardNodeRef, Glass } from "./glass";
import { useControllable } from "./internal/controllable";
import { ChevronRightIcon, SidebarIcon } from "./internal/icons";
import { createLayoutSpring, createMotionSpring } from "./internal/motion";
import {
  DARK_BORDER_TOKENS,
  DARK_INK_TOKENS,
  RADIUS,
  TYPOGRAPHY,
  useGlisseTheme,
  WithinGlassContext,
} from "./internal/tokens";
import { ScrollArea } from "./scroll-area";

export type SidebarCollapsible = "offcanvas" | "icon" | "none";

export interface SidebarContextValue {
  state: "expanded" | "collapsed";
  open: boolean;
  setOpen: (open: boolean) => void;
  openMobile: boolean;
  setOpenMobile: (open: boolean) => void;
  isMobile: boolean;
  toggleSidebar: () => void;
}

interface InternalSidebarContext {
  state: Accessor<"expanded" | "collapsed">;
  open: Accessor<boolean>;
  setOpen: (open: boolean) => void;
  openMobile: Accessor<boolean>;
  setOpenMobile: (open: boolean) => void;
  isMobile: Accessor<boolean>;
  toggleSidebar: () => void;
}

const SidebarCtx = context<InternalSidebarContext | null>(null);
const SidebarModeCtx = context<Accessor<SidebarCollapsible>>(() => "offcanvas");
const SidebarSelectionCtx = context<{
  value: Accessor<string | null>;
  select: (v: string) => void;
} | null>(null);
const SidebarGroupOpenCtx = context<Accessor<boolean>>(() => true);
const SidebarGroupToggleCtx = context<(() => void) | null>(null);
const SidebarGroupCollapsibleCtx = context<Accessor<boolean>>(() => false);
const SidebarMenuItemOpenCtx = context<Accessor<boolean>>(() => false);
const SidebarMenuItemToggleCtx = context<(() => void) | null>(null);
const SidebarMenuItemCollapsibleCtx = context<Accessor<boolean>>(() => false);
const SidebarRowHoveredCtx = context<Accessor<boolean>>(() => false);

/** Returns the sidebar's live state and toggle/open controls anywhere inside a `SidebarProvider`. */
export function useSidebar(): SidebarContextValue {
  const ctx = SidebarCtx();
  if (!ctx) {
    throw new Error("useSidebar must be used inside a SidebarProvider");
  }
  return {
    get state() {
      return ctx.state();
    },
    get open() {
      return ctx.open();
    },
    setOpen: ctx.setOpen,
    get openMobile() {
      return ctx.openMobile();
    },
    setOpenMobile: ctx.setOpenMobile,
    get isMobile() {
      return ctx.isMobile();
    },
    toggleSidebar: ctx.toggleSidebar,
  };
}

export interface SidebarProviderProps extends ViewProps {
  defaultOpen?: boolean;
  open?: boolean;
  onOpenChange?: (open: boolean) => void;
  shortcut?: string | false;
  breakpoint?: number;
  children?: Child;
  ref?: Ref;
  style?: StyleProp<ViewStyle>;
}

const DEFAULT_SIDEBAR_WIDTH = 224;
const SIDEBAR_RAIL = 54;
const SIDEBAR_INSET = 10;

const PROVIDER_KEYS = [
  "defaultOpen",
  "open",
  "onOpenChange",
  "shortcut",
  "breakpoint",
  "children",
  "style",
  "ref",
] as const;

/** Holds a `Sidebar` and `SidebarInset`, managing responsive state and keyboard shortcut toggling. */
export function SidebarProvider(props: SidebarProviderProps) {
  const [own, rest] = split(props, [...PROVIDER_KEYS]);
  const rootNode = signal<Node | null>(null);
  const openMobile = signal(false);

  const [open, setOpen] = useControllable(
    () => own.open,
    own.defaultOpen ?? true,
    own.onOpenChange,
  );

  const isMobile = () => windowMetrics().width < (own.breakpoint ?? 768);
  const state = (): "expanded" | "collapsed" => (open() ? "expanded" : "collapsed");

  const toggleSidebar = () => {
    if (isMobile()) {
      openMobile.update((v) => !v);
    } else {
      setOpen(!open());
    }
  };

  effect(() => {
    const node = rootNode();
    const key = own.shortcut === undefined ? "b" : own.shortcut;
    if (!node || key === false || !key) return;
    const k = key.toLowerCase();
    const dispose = bindKeymap(
      node,
      [
        { key: `meta+${k}`, action: "toggle-sidebar" },
        { key: `ctrl+${k}`, action: "toggle-sidebar" },
      ],
      (action) => {
        if (action === "toggle-sidebar") {
          toggleSidebar();
          return true;
        }
        return false;
      },
    );
    cleanup(dispose);
  });

  const ctxValue: InternalSidebarContext = {
    state,
    open,
    setOpen,
    openMobile,
    setOpenMobile: (value: boolean) => openMobile.set(value),
    isMobile,
    toggleSidebar,
  };

  return (
    <SidebarCtx.Provider value={ctxValue}>
      <View
        {...rest}
        ref={(node) => {
          rootNode.set(node);
          forwardNodeRef(own.ref, node);
        }}
        style={[
          {
            flex: 1,
            flexDirection: "row",
            minHeight: 0,
            minWidth: 0,
            position: "relative",
          },
          own.style,
        ]}
      >
        {own.children}
      </View>
    </SidebarCtx.Provider>
  );
}

export interface SidebarProps extends Omit<ViewProps, "defaultValue"> {
  /** Which edge the sidebar sits on (`"start"` or `"end"`). */
  side?: "start" | "end";
  /** Collapse behavior: `"offcanvas"`, `"icon"` (icon rail), or `"none"`. */
  collapsible?: SidebarCollapsible;
  /** Expanded panel width in points (defaults to `224`; Spec settings uses `180`). */
  width?: number;
  /** Controlled active item value. */
  value?: string | null;
  defaultValue?: string | null;
  onValueChange?: (value: string) => void;
  children?: Child;
  ref?: Ref;
  style?: StyleProp<ViewStyle>;
}

const SIDEBAR_KEYS = [
  "side",
  "collapsible",
  "width",
  "value",
  "defaultValue",
  "onValueChange",
  "children",
  "style",
  "ref",
] as const;

/**
 * Floating translucent Liquid Glass sidebar (`separatesTint`, `radius.xl = 16pt`, inset `10pt`,
 * concentric `radius.xs = 8pt` active items, `0.5pt` hairline separators).
 */
export function Sidebar(props: SidebarProps) {
  const [own, rest] = split(props, [...SIDEBAR_KEYS]);
  const { scheme, tokens, cornerShape, reduceMotion } = useGlisseTheme();
  const ctx = SidebarCtx();
  if (!ctx) {
    throw new Error("Sidebar must be used inside a SidebarProvider");
  }

  const [selected, setSelected] = useControllable<string | null>(
    () => own.value,
    own.defaultValue ?? null,
    (v) => {
      if (v !== null) own.onValueChange?.(v);
    },
  );

  const sidebarW = () => own.width ?? DEFAULT_SIDEBAR_WIDTH;
  const mode = (): SidebarCollapsible => own.collapsible ?? "offcanvas";
  const side = () => own.side ?? "start";
  const isEnd = () => side() === "end";

  const targetWidth = () => {
    if (ctx.isMobile()) return 0;
    if (mode() === "none") return sidebarW() + SIDEBAR_INSET * 2;
    if (ctx.open()) return sidebarW() + SIDEBAR_INSET * 2;
    return mode() === "icon" ? SIDEBAR_RAIL + SIDEBAR_INSET * 2 : 0;
  };

  const animWidth = signal(targetWidth());
  const widthSpring = createLayoutSpring(
    targetWidth(),
    440,
    38,
    (v) => animWidth.set(Math.max(0, v)),
    reduceMotion,
  );
  let sawDesktop = !ctx.isMobile();

  effect(() => {
    const mobile = ctx.isMobile();
    const goal = targetWidth();
    if (!mobile && !sawDesktop) {
      sawDesktop = true;
      widthSpring.set(goal, true);
      return;
    }
    sawDesktop = !mobile;
    if (Math.abs(widthSpring.target() - goal) > 0.5) {
      widthSpring.set(goal);
    }
  });

  const mobileMounted = signal(false);
  const mobileScrimNode = signal<Node | null>(null);
  const mobilePanelNode = signal<Node | null>(null);
  const mobileSpring = createMotionSpring(0, 440, 38, reduceMotion);

  effect(() => {
    const node = mobileScrimNode();
    if (!node) return;
    const unbind = bindMotion(node, { opacity: mobileSpring.value });
    cleanup(unbind);
  });

  effect(() => {
    const node = mobilePanelNode();
    if (!node) return;
    const offX = (isEnd() ? 1 : -1) * (sidebarW() + 24);
    const drawerX = mobileSpring.value.interpolate({
      inputRange: [0, 1],
      outputRange: [offX, 0],
      extrapolate: "clamp",
    });
    const unbind = bindMotion(node, { translateX: drawerX });
    cleanup(() => {
      unbind();
      drawerX.dispose();
    });
  });

  effect(() => {
    if (ctx.isMobile() && ctx.openMobile()) {
      mobileMounted.set(true);
      mobileSpring.set(1);
    } else if (mobileMounted()) {
      mobileSpring.set(0, {
        restDisplacement: 0.025,
        restVelocity: 0.5,
        onComplete: (finished) => {
          if (finished && !(ctx.isMobile() && ctx.openMobile())) {
            mobileMounted.set(false);
          }
        },
      });
    }
  });

  const disposeBack = onBack(() => {
    if (ctx.isMobile() && ctx.openMobile()) {
      ctx.setOpenMobile(false);
      return true;
    }
    return false;
  });

  const selectionCtx = {
    value: selected,
    select: (v: string) => {
      setSelected(v);
      if (ctx.isMobile()) ctx.setOpenMobile(false);
    },
  };

  const panelGlass = (isMobileDrawer: boolean) => (
    <Glass
      variant="regular"
      borderRadius={RADIUS.xl}
      blur={6}
      bend={10}
      dispersion={0.28}
      separatesTint
      tint={tokens().sidebarGlass}
      rimShine={scheme() === "dark" ? 0.44 : 0.70}
      sheen={0}
      style={{
        flex: 1,
        width: "100%",
        boxShadow:
          scheme() === "dark"
            ? "0px 10px 30px rgba(0, 0, 0, 0.45)"
            : "0px 10px 28px rgba(25, 25, 35, 0.14)",
      }}
    >
      <View
        style={{
          flex: 1,
          minHeight: 0,
          width: isMobileDrawer ? sidebarW() : undefined,
        }}
      >
        {own.children}
      </View>
    </Glass>
  );

  const disposeTop = registerTopLayer(() => (
    <If when={mobileMounted()}>
      <SidebarCtx.Provider value={ctx}>
        <SidebarModeCtx.Provider value={() => "offcanvas"}>
          <SidebarSelectionCtx.Provider value={selectionCtx}>
            <View
              ref={mobileScrimNode}
              pointerEvents={ctx.openMobile() ? "auto" : "none"}
              onPointerDown={(e: PointerEvent) => {
                e.stopPropagation();
                ctx.setOpenMobile(false);
              }}
              onClick={(e: GestureEvent) => e.stopPropagation()}
              onKeyDown={(e) => {
                if (e.key === "Escape") {
                  e.preventDefault();
                  ctx.setOpenMobile(false);
                }
              }}
              style={{
                position: "absolute",
                top: 0,
                right: 0,
                bottom: 0,
                left: 0,
                flexDirection: "row",
                justifyContent: isEnd() ? "flex-end" : "flex-start",
                padding: SIDEBAR_INSET,
                backgroundColor: tokens().scrim,
              }}
            >
              <View
                ref={mobilePanelNode}
                onPointerDown={(e: PointerEvent) => e.stopPropagation()}
                onClick={(e: GestureEvent) => e.stopPropagation()}
                style={{
                  width: sidebarW(),
                  height: "100%",
                  borderRadius: RADIUS.xl,
                  cornerSmoothing: cornerShape() === "squircle",
                }}
              >
                {panelGlass(true)}
              </View>
            </View>
          </SidebarSelectionCtx.Provider>
        </SidebarModeCtx.Provider>
      </SidebarCtx.Provider>
    </If>
  ));

  cleanup(() => {
    widthSpring.stop();
    disposeBack();
    disposeTop();
  });

  const isCollapsedOffcanvas = () => !ctx.open() && mode() === "offcanvas";
  const slotWidth = () => (ctx.isMobile() ? 0 : animWidth());
  const panelTranslateX = () => {
    if (mode() !== "offcanvas") return 0;
    const missing = sidebarW() + SIDEBAR_INSET * 2 - slotWidth();
    return isEnd() ? missing : -missing;
  };

  return (
    <If when={!ctx.isMobile()}>
      <SidebarModeCtx.Provider value={mode}>
        <SidebarSelectionCtx.Provider value={selectionCtx}>
          <View
            role="complementary"
            {...rest}
            ref={(node) => forwardNodeRef(own.ref, node)}
            style={[
              {
                width: slotWidth(),
                flexShrink: 0,
                overflow: "hidden",
                padding: slotWidth() > 4 ? SIDEBAR_INSET : 0,
                opacity: isCollapsedOffcanvas() && slotWidth() < 4 ? 0 : 1,
              },
              own.style,
            ]}
          >
            <If when={slotWidth() > 4}>
              <View
                style={{
                  flex: 1,
                  minHeight: 0,
                  width: mode() === "icon" && !ctx.open() ? SIDEBAR_RAIL : sidebarW(),
                  translate: `${panelTranslateX()}px 0px` as `${number}px ${number}px`,
                }}
              >
                {panelGlass(false)}
              </View>
            </If>
          </View>
        </SidebarSelectionCtx.Provider>
      </SidebarModeCtx.Provider>
    </If>
  );
}

/** A clear glass button that toggles the enclosing `Sidebar`. */
export function SidebarTrigger(props: ButtonProps) {
  const [own, rest] = split(props, ["onClick", "icon", "accessibilityLabel", "size"]);
  const ctx = SidebarCtx();
  const { tokens } = useGlisseTheme();

  return (
    <Button
      size={own.size ?? "sm"}
      accessibilityLabel={own.accessibilityLabel ?? "Toggle Sidebar"}
      icon={own.icon ?? <SidebarIcon size={16} color={tokens().foreground} />}
      onClick={(e) => {
        own.onClick?.(e);
        if (!e.defaultPrevented) {
          ctx?.toggleSidebar();
        }
      }}
      {...rest}
    />
  );
}

/** Main content area beside the `Sidebar`. */
export function SidebarInset(props: ViewProps) {
  const [own, rest] = split(props, ["children", "style", "ref"]);
  return (
    <View
      {...rest}
      ref={(node) => forwardNodeRef(own.ref, node)}
      style={[{ flex: 1, minWidth: 0, minHeight: 0 }, own.style]}
    >
      {own.children}
    </View>
  );
}

/** Header pinned at the top of the `Sidebar`. */
export function SidebarHeader(props: ViewProps) {
  const [own, rest] = split(props, ["children", "style", "ref"]);
  return (
    <View
      {...rest}
      ref={(node) => forwardNodeRef(own.ref, node)}
      style={[{ paddingHorizontal: 12, paddingTop: 12, paddingBottom: 8, gap: 8 }, own.style]}
    >
      {own.children}
    </View>
  );
}

/** Footer pinned at the bottom of the `Sidebar` (resets `WithinGlassContext` for native footer cards). */
export function SidebarFooter(props: ViewProps) {
  const [own, rest] = split(props, ["children", "style", "ref"]);
  return (
    <WithinGlassContext.Provider value={() => false}>
      <View
        {...rest}
        ref={(node) => forwardNodeRef(own.ref, node)}
        style={[{ padding: 10, gap: 6 }, own.style]}
      >
        {own.children}
      </View>
    </WithinGlassContext.Provider>
  );
}

/** Scrollable region inside the `Sidebar` between its header and footer. */
export function SidebarContent(props: ViewProps) {
  const [own, rest] = split(props, ["children", "style", "ref"]);
  return (
    <ScrollArea
      style={[{ flex: 1, minHeight: 0 }, own.style]}
      ref={(node) => forwardNodeRef(own.ref, node)}
      {...rest}
    >
      <View style={{ paddingHorizontal: 8, paddingVertical: 6, gap: 10 }}>{own.children}</View>
    </ScrollArea>
  );
}

/** `0.5pt` hairline separator between sidebar sections. */
export function SidebarSeparator(props: ViewProps) {
  const [own, rest] = split(props, ["style", "ref"]);
  const { scheme, tokens } = useGlisseTheme();
  return (
    <View
      role="separator"
      {...rest}
      ref={(node) => forwardNodeRef(own.ref, node)}
      style={[
        {
          height: 0.5,
          marginVertical: 4,
          marginHorizontal: 10,
          backgroundColor:
            scheme() === "dark" ? DARK_BORDER_TOKENS.hairlineDivider : tokens().separator,
        },
        own.style,
      ]}
    />
  );
}

export interface SidebarGroupProps extends ViewProps {
  collapsible?: boolean;
  defaultOpen?: boolean;
  open?: boolean;
  onOpenChange?: (open: boolean) => void;
}

const GROUP_KEYS = ["collapsible", "defaultOpen", "open", "onOpenChange", "children", "style", "ref"] as const;

/** A section of the sidebar, optionally collapsible via its `SidebarGroupLabel`. */
export function SidebarGroup(props: SidebarGroupProps) {
  const [own, rest] = split(props, [...GROUP_KEYS]);
  const [open, setOpen] = useControllable(
    () => own.open,
    own.defaultOpen ?? true,
    own.onOpenChange,
  );
  const isCollapsible = () => Boolean(own.collapsible);
  const toggle = () => {
    if (isCollapsible()) setOpen(!open());
  };

  return (
    <SidebarGroupCollapsibleCtx.Provider value={isCollapsible}>
      <SidebarGroupOpenCtx.Provider value={open}>
        <SidebarGroupToggleCtx.Provider value={toggle}>
          <View
            {...rest}
            ref={(node) => forwardNodeRef(own.ref, node)}
            style={[{ position: "relative", gap: 2 }, own.style]}
          >
            {own.children}
          </View>
        </SidebarGroupToggleCtx.Provider>
      </SidebarGroupOpenCtx.Provider>
    </SidebarGroupCollapsibleCtx.Provider>
  );
}

/** Heading for a `SidebarGroup`. Acts as a toggle button when the group is `collapsible`. */
export function SidebarGroupLabel(props: ViewProps) {
  const [own, rest] = split(props, ["children", "style", "ref", "onClick"]);
  const { tokens } = useGlisseTheme();
  const sidebar = SidebarCtx();
  const mode = SidebarModeCtx();
  const collapsible = SidebarGroupCollapsibleCtx();
  const open = SidebarGroupOpenCtx();
  const toggle = SidebarGroupToggleCtx();
  const hovered = signal(false);

  const iconOnlyCollapsed = () =>
    Boolean(sidebar && !sidebar.open() && mode() === "icon" && !sidebar.isMobile());

  return (
    <If when={!iconOnlyCollapsed()}>
      <View
        role={collapsible() ? "button" : undefined}
        focusable={collapsible()}
        onPointerEnter={() => hovered.set(true)}
        onPointerLeave={() => hovered.set(false)}
        onClick={(e) => {
          toggle?.();
          own.onClick?.(e);
        }}
        {...rest}
        ref={(node) => forwardNodeRef(own.ref, node)}
        style={[
          {
            height: 26,
            paddingHorizontal: 10,
            paddingRight: 28,
            flexDirection: "row",
            alignItems: "center",
            justifyContent: "flex-start",
            gap: 6,
            borderRadius: RADIUS.xs,
          },
          own.style,
        ]}
      >
        <If
          when={typeof own.children === "string" || typeof own.children === "number"}
          else={own.children}
        >
          <Text
            style={{
              fontSize: TYPOGRAPHY.caption.fontSize,
              fontWeight: "600",
              color: tokens().muted,
              numberOfLines: 1,
              textOverflow: "ellipsis",
            }}
          >
            {String(own.children)}
          </Text>
        </If>
        <If when={collapsible() && hovered()}>
          <View style={{ rotate: open() ? "90deg" : "0deg" }}>
            <ChevronRightIcon size={12} color={tokens().muted} />
          </View>
        </If>
      </View>
    </If>
  );
}

/** Small action button placed inside a `SidebarGroup` heading. */
export function SidebarGroupAction(props: ViewProps) {
  const [own, rest] = split(props, ["children", "style", "ref", "onClick"]);
  const { tokens } = useGlisseTheme();
  const sidebar = SidebarCtx();
  const mode = SidebarModeCtx();
  const iconOnlyCollapsed = () =>
    Boolean(sidebar && !sidebar.open() && mode() === "icon" && !sidebar.isMobile());

  return (
    <If when={!iconOnlyCollapsed()}>
      <View
        role="button"
        focusable
        onClick={own.onClick}
        {...rest}
        ref={(node) => forwardNodeRef(own.ref, node)}
        hoverStyle={{ backgroundColor: tokens().hover }}
        style={[
          {
            position: "absolute",
            right: 6,
            top: 2,
            width: 22,
            height: 22,
            borderRadius: 6,
            alignItems: "center",
            justifyContent: "center",
          },
          own.style,
        ]}
      >
        {own.children}
      </View>
    </If>
  );
}

/** Content container inside a `SidebarGroup`, hidden when the group is collapsed. */
export function SidebarGroupContent(props: ViewProps) {
  const [own, rest] = split(props, ["children", "style", "ref"]);
  const open = SidebarGroupOpenCtx();
  return (
    <If when={open()}>
      <View {...rest} ref={(node) => forwardNodeRef(own.ref, node)} style={[{ gap: 2 }, own.style]}>
        {own.children}
      </View>
    </If>
  );
}

/** List of `SidebarMenuItem` rows. */
export function SidebarMenu(props: ViewProps) {
  const [own, rest] = split(props, ["children", "style", "ref"]);
  return (
    <View
      role="list"
      {...rest}
      ref={(node) => forwardNodeRef(own.ref, node)}
      style={[{ gap: 2 }, own.style]}
    >
      {own.children}
    </View>
  );
}

export interface SidebarMenuItemProps extends ViewProps {
  collapsible?: boolean;
  defaultOpen?: boolean;
  open?: boolean;
  onOpenChange?: (open: boolean) => void;
}

const MENU_ITEM_KEYS = ["collapsible", "defaultOpen", "open", "onOpenChange", "children", "style", "ref"] as const;

/** One row in a `SidebarMenu`, optionally holding a collapsible `SidebarMenuSub`. */
export function SidebarMenuItem(props: SidebarMenuItemProps) {
  const [own, rest] = split(props, [...MENU_ITEM_KEYS]);
  const [open, setOpen] = useControllable(
    () => own.open,
    own.defaultOpen ?? false,
    own.onOpenChange,
  );
  const rowHovered = signal(false);
  const isCollapsible = () => Boolean(own.collapsible);
  const toggle = () => {
    if (isCollapsible()) setOpen(!open());
  };

  return (
    <SidebarMenuItemCollapsibleCtx.Provider value={isCollapsible}>
      <SidebarMenuItemOpenCtx.Provider value={open}>
        <SidebarMenuItemToggleCtx.Provider value={toggle}>
          <SidebarRowHoveredCtx.Provider value={rowHovered}>
            <View
              {...rest}
              ref={(node) => forwardNodeRef(own.ref, node)}
              onPointerEnter={() => rowHovered.set(true)}
              onPointerLeave={() => rowHovered.set(false)}
              style={[{ position: "relative", gap: 2 }, own.style]}
            >
              {own.children}
            </View>
          </SidebarRowHoveredCtx.Provider>
        </SidebarMenuItemToggleCtx.Provider>
      </SidebarMenuItemOpenCtx.Provider>
    </SidebarMenuItemCollapsibleCtx.Provider>
  );
}

export interface SidebarMenuButtonProps extends ViewProps {
  isActive?: boolean;
  value?: string;
  size?: "sm" | "default" | "lg";
  tooltip?: Child;
  render?: Child;
}

const MENU_BTN_KEYS = [
  "isActive",
  "value",
  "size",
  "tooltip",
  "render",
  "children",
  "style",
  "ref",
  "onClick",
  "onKeyDown",
  "accessibilityLabel",
] as const;

/** Interactive button for a `SidebarMenuItem` row with concentric `radius.xs = 8pt` selection. */
export function SidebarMenuButton(props: SidebarMenuButtonProps) {
  const [own, rest] = split(props, [...MENU_BTN_KEYS]);
  const { scheme, tokens, cornerShape } = useGlisseTheme();
  const sidebar = SidebarCtx();
  const mode = SidebarModeCtx();
  const selection = SidebarSelectionCtx();
  const itemCollapsible = SidebarMenuItemCollapsibleCtx();
  const itemOpen = SidebarMenuItemOpenCtx();
  const toggleItem = SidebarMenuItemToggleCtx();

  const btnNode = signal<Node | null>(null);
  const hovered = signal(false);

  const iconOnlyCollapsed = () =>
    Boolean(sidebar && !sidebar.open() && mode() === "icon" && !sidebar.isMobile());

  const active = () => {
    if (own.isActive !== undefined) return own.isActive;
    if (own.value !== undefined && selection) return selection.value() === own.value;
    return false;
  };

  const rowHeight = () => {
    if (own.size === "sm") return 28;
    if (own.size === "lg") return 44;
    return 32;
  };

  const activate = (e: GestureEvent) => {
    if (own.value !== undefined && selection) {
      selection.select(own.value);
    }
    if (itemCollapsible()) {
      toggleItem?.();
    }
    own.onClick?.(e);
  };

  const labelFallback = () => {
    if (own.accessibilityLabel) return own.accessibilityLabel;
    if (typeof own.children === "string") return own.children;
    if (iconOnlyCollapsed() && typeof own.tooltip === "string") return own.tooltip;
    return undefined;
  };

  return (
    <View
      role="button"
      focusable
      accessibilityLabel={labelFallback()}
      state={{ selected: active() }}
      {...rest}
      ref={(node) => {
        btnNode.set(node);
        forwardNodeRef(own.ref, node);
      }}
      onPointerEnter={() => hovered.set(true)}
      onPointerLeave={() => hovered.set(false)}
      onClick={activate}
      onKeyDown={(e) => {
        if (itemCollapsible() && e.key === "ArrowRight" && !itemOpen()) {
          e.preventDefault();
          toggleItem?.();
        } else if (itemCollapsible() && e.key === "ArrowLeft" && itemOpen()) {
          e.preventDefault();
          toggleItem?.();
        } else if (e.key === "Enter" || e.key === " ") {
          e.preventDefault();
          activate(e);
        }
        own.onKeyDown?.(e);
      }}
      style={[
        {
          height: rowHeight(),
          paddingHorizontal: iconOnlyCollapsed() ? 0 : 10,
          width: iconOnlyCollapsed() ? 34 : "100%",
          alignSelf: iconOnlyCollapsed() ? "center" : "auto",
          borderRadius: RADIUS.xs,
          cornerSmoothing: cornerShape() === "squircle",
          flexDirection: "row",
          alignItems: "center",
          justifyContent: iconOnlyCollapsed() ? "center" : "flex-start",
          gap: 8,
          backgroundColor: active()
            ? tokens().selection
            : hovered()
              ? tokens().hover
              : "transparent",
          borderWidth: active() ? 0.5 : 0,
          borderColor:
            active() && scheme() === "dark" ? DARK_BORDER_TOKENS.cardSubtle : "transparent",
          overflow: "hidden",
        },
        own.style,
      ]}
    >
      <If when={own.render != null} else={own.children}>
        {own.render}
      </If>

      <If when={itemCollapsible() && !iconOnlyCollapsed()}>
        <View style={{ marginLeft: "auto", rotate: itemOpen() ? "90deg" : "0deg" }}>
          <ChevronRightIcon size={12} color={tokens().muted} />
        </View>
      </If>

      {/* Tooltip popover when collapsed to icon rail */}
      <If when={iconOnlyCollapsed() && hovered() && own.tooltip != null}>
        <Overlay anchor={btnNode()} placement="right" style={{ paddingLeft: 8 }}>
          <Glass
            variant="regular"
            borderRadius={RADIUS.sm}
            blur={12}
            separatesTint
            tint={tokens().surface}
            style={{ paddingHorizontal: 10, paddingVertical: 5 }}
          >
            <If
              when={typeof own.tooltip === "string" || typeof own.tooltip === "number"}
              else={own.tooltip}
            >
              <Text style={{ fontSize: 12, fontWeight: "500", color: tokens().foreground }}>
                {String(own.tooltip)}
              </Text>
            </If>
          </Glass>
        </Overlay>
      </If>
    </View>
  );
}

export interface SidebarMenuActionProps extends ViewProps {
  showOnHover?: boolean;
}

/** Small action button at the far end of a `SidebarMenuItem`. */
export function SidebarMenuAction(props: SidebarMenuActionProps) {
  const [own, rest] = split(props, ["showOnHover", "children", "style", "ref", "onClick"]);
  const { tokens } = useGlisseTheme();
  const rowHovered = SidebarRowHoveredCtx();

  return (
    <If when={!own.showOnHover || rowHovered()}>
      <View
        role="button"
        focusable
        onClick={(e) => {
          e.stopPropagation();
          own.onClick?.(e);
        }}
        {...rest}
        ref={(node) => forwardNodeRef(own.ref, node)}
        hoverStyle={{ backgroundColor: tokens().hover }}
        style={[
          {
            position: "absolute",
            right: 6,
            top: 5,
            width: 22,
            height: 22,
            borderRadius: 6,
            alignItems: "center",
            justifyContent: "center",
          },
          own.style,
        ]}
      >
        {own.children}
      </View>
    </If>
  );
}

/** Count badge at the far end of a `SidebarMenuItem` row. */
export function SidebarMenuBadge(props: ViewProps) {
  const [own, rest] = split(props, ["children", "style", "ref"]);
  const { scheme, tokens } = useGlisseTheme();
  const sidebar = SidebarCtx();
  const mode = SidebarModeCtx();
  const iconOnlyCollapsed = () =>
    Boolean(sidebar && !sidebar.open() && mode() === "icon" && !sidebar.isMobile());

  return (
    <If when={!iconOnlyCollapsed()}>
      <View
        pointerEvents="none"
        {...rest}
        ref={(node) => forwardNodeRef(own.ref, node)}
        style={[
          {
            position: "absolute",
            right: 8,
            top: 7,
            height: 18,
            minWidth: 18,
            paddingHorizontal: 6,
            borderRadius: 9,
            alignItems: "center",
            justifyContent: "center",
            backgroundColor:
              scheme() === "dark" ? "rgba(255, 255, 255, 0.10)" : tokens().within,
          },
          own.style,
        ]}
      >
        <If
          when={typeof own.children === "string" || typeof own.children === "number"}
          else={own.children}
        >
          <Text
            style={{
              fontSize: TYPOGRAPHY.micro.fontSize,
              fontWeight: TYPOGRAPHY.micro.fontWeight,
              color: scheme() === "dark" ? DARK_INK_TOKENS.secondary : tokens().muted,
            }}
          >
            {String(own.children)}
          </Text>
        </If>
      </View>
    </If>
  );
}

/** Indented nested list of sub-items under a `SidebarMenuItem`. */
export function SidebarMenuSub(props: ViewProps) {
  const [own, rest] = split(props, ["children", "style", "ref"]);
  const { scheme, tokens } = useGlisseTheme();
  const sidebar = SidebarCtx();
  const mode = SidebarModeCtx();
  const collapsible = SidebarMenuItemCollapsibleCtx();
  const open = SidebarMenuItemOpenCtx();
  const iconOnlyCollapsed = () =>
    Boolean(sidebar && !sidebar.open() && mode() === "icon" && !sidebar.isMobile());

  return (
    <If when={!iconOnlyCollapsed() && (!collapsible() || open())}>
      <View
        role="list"
        {...rest}
        ref={(node) => forwardNodeRef(own.ref, node)}
        style={[
          {
            marginLeft: 18,
            paddingLeft: 10,
            borderLeftWidth: 0.5,
            borderColor:
              scheme() === "dark" ? DARK_BORDER_TOKENS.hairlineDivider : tokens().separator,
            gap: 2,
          },
          own.style,
        ]}
      >
        {own.children}
      </View>
    </If>
  );
}

/** One item inside a `SidebarMenuSub`. */
export function SidebarMenuSubItem(props: ViewProps) {
  const [own, rest] = split(props, ["children", "style", "ref"]);
  return (
    <View {...rest} ref={(node) => forwardNodeRef(own.ref, node)} style={own.style}>
      {own.children}
    </View>
  );
}

export interface SidebarMenuSubButtonProps extends ViewProps {
  isActive?: boolean;
  value?: string;
  render?: Child;
}

const SUB_BTN_KEYS = [
  "isActive",
  "value",
  "render",
  "children",
  "style",
  "ref",
  "onClick",
  "accessibilityLabel",
] as const;

/** Button inside a `SidebarMenuSubItem`. */
export function SidebarMenuSubButton(props: SidebarMenuSubButtonProps) {
  const [own, rest] = split(props, [...SUB_BTN_KEYS]);
  const { tokens } = useGlisseTheme();
  const selection = SidebarSelectionCtx();
  const hovered = signal(false);

  const active = () => {
    if (own.isActive !== undefined) return own.isActive;
    if (own.value !== undefined && selection) return selection.value() === own.value;
    return false;
  };

  return (
    <View
      role="button"
      focusable
      accessibilityLabel={
        own.accessibilityLabel ?? (typeof own.children === "string" ? own.children : undefined)
      }
      state={{ selected: active() }}
      {...rest}
      ref={(node) => forwardNodeRef(own.ref, node)}
      onPointerEnter={() => hovered.set(true)}
      onPointerLeave={() => hovered.set(false)}
      onClick={(e) => {
        if (own.value !== undefined && selection) {
          selection.select(own.value);
        }
        own.onClick?.(e);
      }}
      style={[
        {
          height: 28,
          paddingHorizontal: 8,
          borderRadius: RADIUS.xs,
          flexDirection: "row",
          alignItems: "center",
          gap: 8,
          backgroundColor: active()
            ? tokens().selection
            : hovered()
              ? tokens().hover
              : "transparent",
        },
        own.style,
      ]}
    >
      <If when={own.render != null} else={own.children}>
        {own.render}
      </If>
    </View>
  );
}

export { WithinGlassContext };
