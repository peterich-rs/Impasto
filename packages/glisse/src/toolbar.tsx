import {
  cleanup,
  effect,
  signal,
  split,
  Text,
  View,
  type Child,
  type Node,
  type PointerEvent,
  type Ref,
  type StyleProp,
  type ViewProps,
  type ViewStyle,
} from "impasto";
import { forwardNodeRef, Glass } from "./glass";
import { createPressController } from "./internal/press";
import { updateSizeSignal } from "./internal/size";
import {
  GLASS_SPEC,
  GlassText,
  TYPOGRAPHY,
  useGlisseTheme,
} from "./internal/tokens";

export interface ToolbarItem {
  /** Names the button: shown beside or in place of its icon, and used for accessibility. */
  label: string;
  icon?: Child;
  onSelect?: () => void;
  href?: string;
  target?: string;
  onNavigate?: (href: string) => void;
  disabled?: boolean;
  pressed?: boolean;
}

/**
 * A group of buttons sharing one clear Liquid Glass capsule, any custom element
 * (title, search field, segmented control), or `"spacer"`.
 */
export type ToolbarEntry = readonly ToolbarItem[] | Child | "spacer";

export interface ToolbarProps extends ViewProps {
  items: readonly ToolbarEntry[];
  ref?: Ref;
  style?: StyleProp<ViewStyle>;
}

export interface ToolbarTitleProps extends Omit<ViewProps, "title"> {
  title: Child;
  subtitle?: Child;
  ref?: Ref;
  style?: StyleProp<ViewStyle>;
}

/**
 * Window header title (`16pt semibold`) with optional muted subtitle (`11pt`).
 */
export function ToolbarTitle(props: ToolbarTitleProps) {
  const [own, rest] = split(props, ["title", "subtitle", "style", "ref"]);
  const { tokens } = useGlisseTheme();

  return (
    <View
      {...rest}
      ref={(node) => forwardNodeRef(own.ref, node)}
      style={[{ minWidth: 0, paddingHorizontal: 4, justifyContent: "center" }, own.style]}
    >
      <If
        when={typeof own.title === "string" || typeof own.title === "number"}
        else={own.title}
      >
        <GlassText
          style={{
            fontSize: 16,
            fontWeight: "600",
            color: tokens().foreground,
            numberOfLines: 1,
            textOverflow: "ellipsis",
          }}
        >
          {String(own.title)}
        </GlassText>
      </If>
      <If when={own.subtitle != null && own.subtitle !== false}>
        <If
          when={typeof own.subtitle === "string" || typeof own.subtitle === "number"}
          else={own.subtitle}
        >
          <Text
            style={{
              fontSize: TYPOGRAPHY.caption.fontSize,
              fontWeight: "400",
              color: tokens().muted,
              numberOfLines: 1,
              textOverflow: "ellipsis",
            }}
          >
            {String(own.subtitle)}
          </Text>
        </If>
      </If>
    </View>
  );
}

function isToolbarGroup(entry: ToolbarEntry): entry is readonly ToolbarItem[] {
  return (
    Array.isArray(entry) &&
    entry.every(
      (item) =>
        item != null &&
        typeof item === "object" &&
        "label" in item &&
        typeof (item as ToolbarItem).label === "string",
    )
  );
}

function ToolbarGroup(props: { items: readonly ToolbarItem[] }) {
  const { scheme, tokens, reduceMotion } = useGlisseTheme();
  const groupSize = signal({ width: 80, height: 28 });
  const groupNode = signal<Node | null>(null);

  const press = createPressController({
    active: () => true,
    size: groupSize,
    reducedMotion: reduceMotion,
  });

  effect(() => {
    const node = groupNode();
    if (!node) return;
    cleanup(press.bindTransform(node));
  });

  const single = () => props.items.length === 1;

  return (
    <View
      ref={groupNode}
      role="group"
      onSizeChange={(size) => updateSizeSignal(groupSize, size)}
      onPointerEnter={() => press.onHover()}
      onPointerLeave={() => press.onLeave()}
      onPointerDown={(e: PointerEvent) => press.onPointerDown(e)}
      onPointerMove={(e: PointerEvent) => press.onPointerMove(e)}
      onPointerUp={(e: PointerEvent) => press.onPointerUp(e)}
      onPointerCancel={(e: PointerEvent) => press.onPointerCancel(e)}
      onPress={() => press.onPress()}
      onRelease={() => press.onRelease()}
      style={{
        alignSelf: "center",
        borderRadius: 14,
      }}
    >
      <Glass
        variant="default"
        shape="capsule"
        rimMode="along"
        within={false}
        borderRadius={14}
        tint={tokens().fieldGlass}
        solidFallback={scheme() === "dark" ? "rgba(255, 255, 255, 0.08)" : "rgba(244, 246, 250, 0.94)"}
        pressed={press.pressed()}
        pointerX={press.pointerX()}
        pointerY={press.pointerY()}
        glowMotion={press.glow}
        blur={3}
        saturation={tokens().fieldSaturate}
        gain={tokens().fieldGain}
        bend={10}
        dispersion={0.34}
        rimShine={tokens().fieldShine}
        sheen={0}
        style={{
          height: 28,
          paddingHorizontal: single() ? 0 : 3,
          flexDirection: "row",
          alignItems: "center",
          gap: 3,
        }}
      >
        <Each of={props.items} key={(_, idx) => idx}>
          {(item) => {
            const hovered = signal(false);
            const active = signal(false);
            const isDisabled = () => Boolean(item().disabled);
            const isPressed = () => Boolean(item().pressed) || active();
            const hasIcon = () => item().icon != null;
            const height = () => (single() ? 28 : 24);
            const radius = () => (single() ? 14 : 12);

            const bg = () => {
              if (isPressed() && !isDisabled()) return tokens().selection;
              if (hovered() && !isDisabled()) return tokens().hover;
              return "transparent";
            };

            const activate = () => {
              if (isDisabled()) return;
              const cur = item();
              cur.onSelect?.();
              if (cur.href) cur.onNavigate?.(cur.href);
            };

            return (
              <View
                role="button"
                focusable={!isDisabled()}
                accessibilityLabel={item().label}
                state={{
                  selected: Boolean(item().pressed),
                  disabled: isDisabled(),
                }}
                onPointerEnter={() => hovered.set(true)}
                onPointerLeave={() => {
                  hovered.set(false);
                  active.set(false);
                }}
                onPress={() => {
                  if (!isDisabled()) active.set(true);
                }}
                onRelease={() => active.set(false)}
                onClick={activate}
                onKeyDown={(e) => {
                  if (!isDisabled() && (e.key === "Enter" || e.key === " ")) {
                    e.preventDefault();
                    press.triggerKeyPress();
                    activate();
                  }
                }}
                style={{
                  minWidth: 28,
                  height: height(),
                  borderRadius: radius(),
                  paddingHorizontal: single() && !hasIcon() ? 12 : 8,
                  flexDirection: "row",
                  alignItems: "center",
                  justifyContent: "center",
                  backgroundColor: bg(),
                  opacity: isDisabled() ? 0.45 : 1,
                }}
              >
                <If
                  when={hasIcon()}
                  else={
                    <GlassText
                      style={{
                        fontSize: TYPOGRAPHY.body.fontSize,
                        fontWeight: TYPOGRAPHY.body.fontWeight,
                        color: tokens().foreground,
                      }}
                    >
                      {item().label}
                    </GlassText>
                  }
                >
                  <View style={{ alignItems: "center", justifyContent: "center" }}>
                    {item().icon}
                  </View>
                </If>
              </View>
            );
          }}
        </Each>
      </Glass>
    </View>
  );
}

const TOOLBAR_KEYS = ["items", "style", "ref", "onKeyDown"] as const;

/**
 * Window header bar (`52pt` height, `10pt` `GlassGroup` spacing) whose action capsules
 * float directly in clear Liquid Glass over the backdrop without a heavy frosted wrapper.
 */
export function Toolbar(props: ToolbarProps) {
  const [own, rest] = split(props, [...TOOLBAR_KEYS]);
  let rootRef: Node | null = null;

  return (
    <View
      role="toolbar"
      focusGroup={{ orientation: "horizontal", loop: true }}
      {...rest}
      ref={(node) => {
        rootRef = node;
        forwardNodeRef(own.ref, node);
      }}
      onKeyDown={(e) => {
        own.onKeyDown?.(e);
        void rootRef;
      }}
      style={[
        {
          minHeight: 52,
          flexDirection: "row",
          alignItems: "center",
          gap: GLASS_SPEC.groupSpacing,
          minWidth: 0,
        },
        own.style,
      ]}
    >
      <Each of={own.items ?? []} key={(_, idx) => idx}>
        {(entry) => {
          const val = () => entry();
          return (
            <If
              when={val() !== "spacer"}
              else={<View style={{ flex: 1, minWidth: 8 }} />}
            >
              <If
                when={isToolbarGroup(val())}
                else={
                  <View style={{ minWidth: 0, justifyContent: "center" }}>
                    {val() as Child}
                  </View>
                }
              >
                <ToolbarGroup items={val() as readonly ToolbarItem[]} />
              </If>
            </If>
          );
        }}
      </Each>
    </View>
  );
}
