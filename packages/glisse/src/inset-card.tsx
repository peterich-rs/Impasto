import {
  cleanup,
  effect,
  signal,
  split,
  Text,
  View,
  type Child,
  type GestureEvent,
  type Node,
  type Ref,
  type StyleProp,
  type ViewProps,
  type ViewStyle,
} from "impasto";
import { bindMotion } from "impasto/motion";
import { forwardNodeRef } from "./glass";
import { useControllable } from "./internal/controllable";
import { ChevronDownIcon } from "./internal/icons";
import { createMotionSpring } from "./internal/motion";
import {
  ACCENT_TOKENS,
  DARK_BORDER_TOKENS,
  DARK_INK_TOKENS,
  DARK_SURFACE_TOKENS,
  MOTION_SPEC,
  RADIUS,
  SPACE,
  TYPOGRAPHY,
  springParamsFromResponse,
  useGlisseTheme,
  WithinGlassContext,
  withAlpha,
} from "./internal/tokens";

export interface HairlineDividerProps extends ViewProps {
  /** Horizontal inset in points (defaults to `10pt`). */
  inset?: number;
  ref?: Ref;
  style?: StyleProp<ViewStyle>;
}

/** `0.5pt` hairline divider matching `darkBorder.hairlineDivider` (`components.md §4`). */
export function HairlineDivider(props: HairlineDividerProps) {
  const [own, rest] = split(props, ["inset", "style", "ref"]);
  const { scheme, tokens } = useGlisseTheme();
  const inset = () => own.inset ?? SPACE["2_5"];

  return (
    <View
      role="separator"
      {...rest}
      ref={(node) => forwardNodeRef(own.ref, node)}
      style={[
        {
          height: 0.5,
          marginHorizontal: inset(),
          backgroundColor:
            scheme() === "dark" ? DARK_BORDER_TOKENS.hairlineDivider : tokens().separator,
        },
        own.style,
      ]}
    />
  );
}

export interface InsetCardProps extends ViewProps {
  /** Corner radius override (defaults to `radius.lg = 14pt`). */
  radius?: number;
  children?: Child;
  ref?: Ref;
  style?: StyleProp<ViewStyle>;
}

/**
 * Single-layer matte dark reading card (`darkSurface.insetCard` + `0.5pt` hairline border).
 * Prevents glass-on-glass haze behind long text and resets `WithinGlassContext` so nested
 * Layer-4 glass controls retain crystal refraction (`liquid-glass.md §1`, `components.md §4`).
 */
export function InsetCard(props: InsetCardProps) {
  const [own, rest] = split(props, ["radius", "children", "style", "ref"]);
  const { scheme, tokens, cornerShape, reduceTransparency, highContrast } = useGlisseTheme();
  const radius = () => own.radius ?? RADIUS.lg;
  const isSquircle = () => cornerShape() === "squircle";

  const bg = () => {
    if (scheme() === "dark") {
      return reduceTransparency()
        ? DARK_SURFACE_TOKENS.insetCardSolid
        : DARK_SURFACE_TOKENS.insetCard;
    }
    return reduceTransparency() ? "rgba(255, 255, 255, 0.88)" : tokens().insetCard;
  };

  const border = () => {
    if (highContrast()) {
      return scheme() === "dark"
        ? DARK_BORDER_TOKENS.highContrastStroke
        : "rgba(15, 20, 32, 0.30)";
    }
    return scheme() === "dark" ? DARK_BORDER_TOKENS.cardSubtle : tokens().insetCardBorder;
  };

  return (
    <WithinGlassContext.Provider value={() => false}>
      <View
        {...rest}
        ref={(node) => forwardNodeRef(own.ref, node)}
        style={[
          {
            borderRadius: radius(),
            cornerSmoothing: isSquircle(),
            borderCurve: isSquircle() ? "continuous" : "circular",
            backgroundColor: bg(),
            borderWidth: 0.5,
            borderColor: border(),
          },
          own.style,
        ]}
      >
        {own.children}
      </View>
    </WithinGlassContext.Provider>
  );
}

export interface UnderlinedFooterStripProps extends ViewProps {
  leftLabel?: string;
  onLeftClick?: (e: GestureEvent) => void;
  statusText?: string;
  statusColor?: string;
  rightLabel?: string;
  onRightClick?: (e: GestureEvent) => void;
  showDivider?: boolean;
  ref?: Ref;
  style?: StyleProp<ViewStyle>;
}

/**
 * Three-column underlined card footer strip (`components.md §5`):
 * plain underlined links left & right + centered semantic status summary.
 */
export function UnderlinedFooterStrip(props: UnderlinedFooterStripProps) {
  const [own, rest] = split(props, [
    "leftLabel",
    "onLeftClick",
    "statusText",
    "statusColor",
    "rightLabel",
    "onRightClick",
    "showDivider",
    "style",
    "ref",
  ]);
  const { scheme, tokens } = useGlisseTheme();
  const linkColor = () =>
    scheme() === "dark" ? "rgba(255, 255, 255, 0.86)" : tokens().foreground;

  const linkButton = (label: string, onClick?: (e: GestureEvent) => void) => (
    <View
      role="button"
      focusable
      accessibilityLabel={label}
      onClick={onClick}
      hoverStyle={{ opacity: 0.72 }}
      style={{ flexShrink: 0, paddingVertical: 2 }}
    >
      <Text
        style={{
          fontSize: 11.5,
          fontWeight: "500",
          color: linkColor(),
          textDecorationLine: "underline",
          numberOfLines: 1,
        }}
      >
        {label}
      </Text>
    </View>
  );

  return (
    <View {...rest} ref={(node) => forwardNodeRef(own.ref, node)} style={own.style}>
      <If when={own.showDivider !== false}>
        <HairlineDivider />
      </If>
      <View
        style={{
          paddingHorizontal: SPACE[4],
          paddingVertical: SPACE["2_5"],
          flexDirection: "row",
          alignItems: "center",
          justifyContent: "space-between",
          gap: SPACE[2],
        }}
      >
        <If when={own.leftLabel != null}>{linkButton(own.leftLabel!, own.onLeftClick)}</If>
        <View style={{ flex: 1, minWidth: 0, alignItems: "center", justifyContent: "center" }}>
          <If when={own.statusText != null}>
            <Text
              style={{
                fontSize: TYPOGRAPHY.caption.fontSize,
                fontWeight: TYPOGRAPHY.caption.fontWeight,
                color: own.statusColor ?? ACCENT_TOKENS.emerald,
                textAlign: "center",
                numberOfLines: 1,
                textOverflow: "ellipsis",
              }}
            >
              {own.statusText!}
            </Text>
          </If>
        </View>
        <If when={own.rightLabel != null}>{linkButton(own.rightLabel!, own.onRightClick)}</If>
      </View>
    </View>
  );
}

export interface DisclosureEntry {
  title: string;
  description: string;
  dotColor?: string;
}

export interface DisclosureCardProps extends Omit<ViewProps, "title"> {
  title: string;
  subtitle?: string;
  accentColor?: string;
  icon?: Child;
  items?: readonly DisclosureEntry[];
  open?: boolean;
  defaultOpen?: boolean;
  onOpenChange?: (open: boolean) => void;
  children?: Child;
  ref?: Ref;
  style?: StyleProp<ViewStyle>;
}

const DISCLOSURE_SPRING = springParamsFromResponse(MOTION_SPEC.disclosure.duration, 0.96);

/**
 * Collapsible single-layer announcement / release-notes group card (`components.md §4`):
 * `44pt` header with `22×22` tinted icon circle, rotating `180°` chevron, and `5×5` semantic dot items.
 */
export function DisclosureCard(props: DisclosureCardProps) {
  const [own, rest] = split(props, [
    "title",
    "subtitle",
    "accentColor",
    "icon",
    "items",
    "open",
    "defaultOpen",
    "onOpenChange",
    "children",
    "style",
    "ref",
  ]);
  const { scheme, tokens, reduceMotion } = useGlisseTheme();
  const [open, setOpen] = useControllable(
    () => own.open,
    own.defaultOpen ?? true,
    own.onOpenChange,
  );
  const chevronNode = signal<Node | null>(null);
  const rotSpring = createMotionSpring(open() ? Math.PI : 0, ...DISCLOSURE_SPRING, reduceMotion);

  effect(() => {
    const node = chevronNode();
    if (!node) return;
    const unbind = bindMotion(node, { rotate: rotSpring.value });
    cleanup(unbind);
  });

  effect(() => {
    const target = open() ? Math.PI : 0;
    if (Math.abs(rotSpring.target() - target) > 0.01) {
      rotSpring.set(target);
    }
  });

  const accent = () => own.accentColor ?? ACCENT_TOKENS.blue;
  const primaryInk = () => (scheme() === "dark" ? DARK_INK_TOKENS.primary : tokens().foreground);
  const secondaryInk = () => (scheme() === "dark" ? DARK_INK_TOKENS.secondary : tokens().muted);

  return (
    <InsetCard {...rest} ref={(node) => forwardNodeRef(own.ref, node)} style={[{ overflow: "hidden" }, own.style]}>
      <View
        role="button"
        focusable
        accessibilityLabel={own.title}
        accessibilityValue={open() ? "expanded" : "collapsed"}
        onClick={() => setOpen(!open())}
        hoverStyle={{ backgroundColor: "rgba(255, 255, 255, 0.03)" }}
        style={{
          minHeight: 44,
          paddingHorizontal: SPACE[4],
          paddingVertical: SPACE[3],
          flexDirection: "row",
          alignItems: "center",
          gap: SPACE["2_5"],
        }}
      >
        <View
          style={{
            width: 22,
            height: 22,
            borderRadius: 11,
            backgroundColor: withAlpha(accent(), 0.16),
            alignItems: "center",
            justifyContent: "center",
          }}
        >
          <If
            when={own.icon != null}
            else={
              <View
                style={{
                  width: 7,
                  height: 7,
                  borderRadius: 3.5,
                  backgroundColor: accent(),
                }}
              />
            }
          >
            {own.icon}
          </If>
        </View>
        <View style={{ flex: 1, minWidth: 0, flexDirection: "row", alignItems: "center", gap: 8 }}>
          <Text
            style={{
              fontSize: TYPOGRAPHY.body.fontSize,
              fontWeight: "600",
              color: primaryInk(),
              numberOfLines: 1,
              textOverflow: "ellipsis",
            }}
          >
            {own.title}
          </Text>
          <If when={own.subtitle != null}>
            <Text style={{ fontSize: TYPOGRAPHY.caption.fontSize, color: secondaryInk() }}>
              {own.subtitle!}
            </Text>
          </If>
        </View>
        <View ref={chevronNode}>
          <ChevronDownIcon size={14} color={secondaryInk()} strokeWidth={1.8} />
        </View>
      </View>

      <If when={open()}>
        <HairlineDivider />
        <View style={{ paddingHorizontal: SPACE[4], paddingVertical: SPACE[3], gap: SPACE[3] }}>
          <If when={(own.items?.length ?? 0) > 0}>
            <Each of={own.items ?? []} key={(item) => item.title}>
              {(entry) => (
                <View style={{ flexDirection: "row", alignItems: "flex-start", gap: SPACE["2_5"] }}>
                  <View
                    style={{
                      width: 5,
                      height: 5,
                      borderRadius: 2.5,
                      marginTop: 5.5,
                      backgroundColor: entry().dotColor ?? accent(),
                      flexShrink: 0,
                    }}
                  />
                  <View style={{ flex: 1, minWidth: 0, gap: 3 }}>
                    <Text
                      style={{
                        fontSize: TYPOGRAPHY.body.fontSize,
                        fontWeight: "600",
                        color: primaryInk(),
                      }}
                    >
                      {entry().title}
                    </Text>
                    <Text
                      style={{
                        fontSize: TYPOGRAPHY.bodySm.fontSize,
                        fontWeight: TYPOGRAPHY.bodySm.fontWeight,
                        lineHeight: TYPOGRAPHY.bodySm.lineHeight,
                        color: secondaryInk(),
                      }}
                    >
                      {entry().description}
                    </Text>
                  </View>
                </View>
              )}
            </Each>
          </If>
          {own.children}
        </View>
      </If>
    </InsetCard>
  );
}
