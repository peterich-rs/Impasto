import {
  cleanup,
  effect,
  onBack,
  registerTopLayer,
  signal,
  split,
  Text,
  View,
  type Child,
  type GestureEvent,
  type MotionBindings,
  type Node,
  type PointerEvent,
  type Ref,
  type StyleProp,
  type ViewProps,
  type ViewStyle,
} from "impasto";
import { bindMotion } from "impasto/motion";
import { AuroraBackdrop } from "./aurora-shell";
import { forwardNodeRef, Glass } from "./glass";
import { GlassGroup } from "./glass-group";
import { useControllable } from "./internal/controllable";
import { createMotionSpring } from "./internal/motion";
import {
  ControlSizeContext,
  DARK_INK_TOKENS,
  DialogDepthContext,
  RADIUS,
  SPACE,
  TYPOGRAPHY,
  useGlisseTheme,
  WithinGlassContext,
  type AuroraPresetName,
  type ControlSize,
} from "./internal/tokens";

export interface DialogProps extends Omit<ViewProps, "title"> {
  open?: boolean;
  defaultOpen?: boolean;
  onOpenChange?: (open: boolean) => void;
  title?: Child;
  description?: Child;
  actions?: Child;
  dismissible?: boolean;
  size?: ControlSize;
  /** Aurora preset used for the dark Floating Aurora Shell (`brandBlue` by default). */
  preset?: AuroraPresetName;
  children?: Child;
  ref?: Ref;
  style?: StyleProp<ViewStyle>;
}

const DIALOG_SPRING = [520, 42] as const;
const DIALOG_KEYS = [
  "open",
  "defaultOpen",
  "onOpenChange",
  "title",
  "description",
  "actions",
  "dismissible",
  "size",
  "preset",
  "children",
  "style",
  "ref",
  "accessibilityLabel",
] as const;

/**
 * Floating Liquid Glass / Micro-Aurora alert dialog (`radius.2xl = 22pt`, non-glass reading
 * layout + `GlassGroup(spacing=10)` Layer-4 action buttons, zero glass-on-glass).
 */
export function Dialog(props: DialogProps) {
  const [own, rest] = split(props, [...DIALOG_KEYS]);
  const { scheme, tokens, cornerShape, reduceMotion, highContrast } = useGlisseTheme();
  const depth = DialogDepthContext()();

  const [open, setOpen] = useControllable(
    () => own.open,
    own.defaultOpen ?? false,
    own.onOpenChange,
  );

  const mounted = signal(open());
  const scrimNode = signal<Node | null>(null);
  const panelNode = signal<Node | null>(null);

  const spring = createMotionSpring(open() ? 1 : 0, ...DIALOG_SPRING, reduceMotion);
  const panelScale = spring.value.interpolate({
    inputRange: [0, 1],
    outputRange: [0.92, 1],
    extrapolate: "clamp",
  });

  effect(() => {
    const node = scrimNode();
    if (!node) return;
    const unbind = bindMotion(node, { opacity: spring.value });
    cleanup(unbind);
  });

  effect(() => {
    const node = panelNode();
    if (!node) return;
    const bindings: MotionBindings = { opacity: spring.value };
    if (!reduceMotion()) bindings.scale = panelScale;
    const unbind = bindMotion(node, bindings);
    cleanup(unbind);
  });

  effect(() => {
    if (open()) {
      mounted.set(true);
      spring.set(1);
    } else if (mounted()) {
      spring.set(0, {
        restDisplacement: 0.025,
        restVelocity: 0.5,
        onComplete: (finished) => {
          if (finished && !open()) mounted.set(false);
        },
      });
    }
  });

  const isDismissible = () => own.dismissible !== false;
  const requestClose = () => {
    if (isDismissible() && open()) {
      setOpen(false);
    }
  };

  const actionList = () => {
    const a = own.actions;
    if (a == null || a === false) return [];
    return Array.isArray(a) ? a.filter((x) => x != null && x !== false) : [a];
  };
  const stackedActions = () => actionList().length >= 3;

  const disposeBack = onBack(() => {
    if (!open()) return false;
    if (isDismissible()) setOpen(false);
    return true;
  });

  const radius = RADIUS["2xl"]; // 22pt
  const isSquircle = () => cornerShape() === "squircle";

  const dialogInner = () => (
    <WithinGlassContext.Provider value={() => false}>
      <View
        style={{
          width: "100%",
          paddingTop: SPACE[6],
          paddingRight: SPACE[4],
          paddingBottom: SPACE[4],
          paddingLeft: SPACE[4],
          gap: SPACE["2_5"],
        }}
      >
        <If when={own.title != null}>
          <If
            when={typeof own.title === "string" || typeof own.title === "number"}
            else={own.title}
          >
            <Text
              style={{
                fontSize: 16,
                fontWeight: "600",
                lineHeight: 20,
                color: scheme() === "dark" ? DARK_INK_TOKENS.primary : tokens().foreground,
                textAlign: "center",
              }}
            >
              {String(own.title)}
            </Text>
          </If>
        </If>

        <If when={own.description != null}>
          <If
            when={typeof own.description === "string" || typeof own.description === "number"}
            else={own.description}
          >
            <Text
              style={{
                fontSize: TYPOGRAPHY.bodySm.fontSize,
                lineHeight: TYPOGRAPHY.bodySm.lineHeight,
                color: scheme() === "dark" ? DARK_INK_TOKENS.secondary : tokens().muted,
                textAlign: "center",
              }}
            >
              {String(own.description)}
            </Text>
          </If>
        </If>

        <If when={own.children != null}>
          <View style={{ gap: SPACE[2] }}>{own.children}</View>
        </If>

        <If when={actionList().length > 0}>
          <GlassGroup
            direction={stackedActions() ? "column" : "row"}
            spacing={SPACE["2_5"]}
            style={{
              marginTop: SPACE[2],
              justifyContent: stackedActions() ? "flex-start" : "flex-end",
              alignItems: stackedActions() ? "stretch" : "center",
            }}
          >
            {own.actions}
          </GlassGroup>
        </If>
      </View>
    </WithinGlassContext.Provider>
  );

  const disposeTop = registerTopLayer(() => (
    <If when={mounted()}>
      <DialogDepthContext.Provider value={() => depth + 1}>
        <ControlSizeContext.Provider value={() => own.size ?? "md"}>
          <View
            ref={scrimNode}
            pointerEvents={open() ? "auto" : "none"}
            role={isDismissible() ? "dialog" : "alertdialog"}
            focusable
            accessibilityLabel={
              own.accessibilityLabel ?? (typeof own.title === "string" ? own.title : "Dialog")
            }
            onPointerDown={(e: PointerEvent) => {
              e.stopPropagation();
              requestClose();
            }}
            onClick={(e: GestureEvent) => {
              e.stopPropagation();
            }}
            onKeyDown={(e) => {
              if (e.key === "Escape") {
                e.preventDefault();
                requestClose();
              }
            }}
            style={{
              position: "absolute",
              top: 0,
              right: 0,
              bottom: 0,
              left: 0,
              backgroundColor: tokens().scrim,
              alignItems: "center",
              justifyContent: "center",
              padding: SPACE[4],
            }}
          >
            <View
              {...rest}
              ref={(node) => {
                panelNode.set(node);
                forwardNodeRef(own.ref, node);
              }}
              onPointerDown={(e: PointerEvent) => e.stopPropagation()}
              onClick={(e: GestureEvent) => e.stopPropagation()}
              style={[
                {
                  width: 328,
                  maxWidth: "100%",
                  borderRadius: radius,
                  cornerSmoothing: isSquircle(),
                  borderCurve: isSquircle() ? "continuous" : "circular",
                  overflow: "hidden",
                  boxShadow:
                    scheme() === "dark"
                      ? "0px 20px 56px rgba(0, 0, 0, 0.56)"
                      : "0px 18px 48px rgba(25, 25, 35, 0.20)",
                },
                own.style,
              ]}
            >
              <If
                when={scheme() === "dark"}
                else={
                  <Glass
                    variant="regular"
                    borderRadius={radius}
                    blur={depth > 0 ? 22 : 14}
                    bend={10}
                    dispersion={0.24}
                    tint={tokens().glass}
                    style={{ width: "100%" }}
                  >
                    {dialogInner()}
                  </Glass>
                }
              >
                <View style={{ width: "100%", position: "relative" }}>
                  <AuroraBackdrop
                    preset={own.preset ?? "brandBlue"}
                    radius={radius}
                    borderWidth={highContrast() ? 1.0 : 0.75}
                  />
                  {dialogInner()}
                </View>
              </If>
            </View>
          </View>
        </ControlSizeContext.Provider>
      </DialogDepthContext.Provider>
    </If>
  ));

  cleanup(() => {
    panelScale.dispose();
    disposeBack();
    disposeTop();
  });

  return null;
}
