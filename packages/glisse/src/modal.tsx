import {
  cleanup,
  context,
  effect,
  onBack,
  registerTopLayer,
  signal,
  split,
  Text,
  View,
  windowMetrics,
  type Accessor,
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
import { Button, type ButtonProps } from "./button";
import { forwardNodeRef, Glass } from "./glass";
import { GlassGroup } from "./glass-group";
import { useControllable } from "./internal/controllable";
import { CrossIcon } from "./internal/icons";
import { createMotionSpring } from "./internal/motion";
import {
  ControlSizeContext,
  DARK_INK_TOKENS,
  DialogDepthContext,
  RADIUS,
  SPACE,
  useGlisseTheme,
  WithinGlassContext,
  type AuroraPresetName,
  type ControlSize,
} from "./internal/tokens";
import { ScrollArea } from "./scroll-area";

interface ModalContextValue {
  close: () => void;
  titleText: Accessor<string | undefined>;
  markCustomHeader: () => void;
  markCustomBody: () => void;
  markCustomFooter: () => void;
}

const ModalContext = context<ModalContextValue | null>(null);

function useModal(part: string): ModalContextValue {
  const ctx = ModalContext();
  if (!ctx) {
    throw new Error(`${part} must be used inside a Modal`);
  }
  return ctx;
}

/** The bar across the top of a `Modal`, which `ModalBody` scrolls under. */
export function ModalHeader(props: ViewProps) {
  const [own, rest] = split(props, ["children", "style", "ref"]);
  const modal = useModal("ModalHeader");
  modal.markCustomHeader();
  return (
    <View
      {...rest}
      ref={(node) => forwardNodeRef(own.ref, node)}
      style={[
        {
          minHeight: 48,
          paddingHorizontal: SPACE[4],
          paddingTop: SPACE[3],
          paddingBottom: SPACE[2],
          flexDirection: "row",
          alignItems: "center",
          gap: SPACE["2_5"],
        },
        own.style,
      ]}
    >
      {own.children}
    </View>
  );
}

/** What the modal is for, shown in its header. */
export function ModalTitle(props: ViewProps) {
  const [own, rest] = split(props, ["children", "style", "ref"]);
  useModal("ModalTitle");
  const { scheme, tokens } = useGlisseTheme();
  return (
    <View
      {...rest}
      ref={(node) => forwardNodeRef(own.ref, node)}
      style={[{ flex: 1, minWidth: 0, justifyContent: "center" }, own.style]}
    >
      <If
        when={typeof own.children === "string" || typeof own.children === "number"}
        else={own.children}
      >
        <Text
          style={{
            fontSize: 16,
            fontWeight: "600",
            color: scheme() === "dark" ? DARK_INK_TOKENS.primary : tokens().foreground,
            numberOfLines: 1,
            textOverflow: "ellipsis",
          }}
        >
          {String(own.children)}
        </Text>
      </If>
    </View>
  );
}

/** What sits in the modal header's far corner (such as a Done button). */
export function ModalAction(props: ViewProps) {
  const [own, rest] = split(props, ["children", "style", "ref"]);
  useModal("ModalAction");
  return (
    <View
      {...rest}
      ref={(node) => forwardNodeRef(own.ref, node)}
      style={[{ alignItems: "center", justifyContent: "center" }, own.style]}
    >
      {own.children}
    </View>
  );
}

/** A circular `28×28` clear glass button that closes its enclosing `Modal`. */
export function ModalClose(props: ButtonProps) {
  const [own, rest] = split(props, ["children", "icon", "onClick", "accessibilityLabel", "size"]);
  const modal = useModal("ModalClose");
  const { scheme, tokens } = useGlisseTheme();
  const isCross = () => own.children == null && own.icon == null;

  return (
    <Button
      size={own.size ?? "sm"}
      accessibilityLabel={own.accessibilityLabel ?? (isCross() ? "Close" : undefined)}
      icon={
        isCross() ? (
          <CrossIcon
            size={11}
            color={scheme() === "dark" ? "rgba(255, 255, 255, 0.86)" : tokens().foreground}
            strokeWidth={2.0}
          />
        ) : (
          own.icon
        )
      }
      onClick={(e) => {
        own.onClick?.(e);
        if (!e.defaultPrevented) {
          modal.close();
        }
      }}
      {...rest}
    >
      {own.children}
    </Button>
  );
}

/** Scrollable content body inside a `Modal`. */
export function ModalBody(props: ViewProps) {
  const [own, rest] = split(props, ["children", "style", "ref"]);
  const modal = useModal("ModalBody");
  modal.markCustomBody();
  return (
    <ScrollArea
      style={[{ flexShrink: 1 }, own.style]}
      ref={(node) => forwardNodeRef(own.ref, node)}
      {...rest}
    >
      <View style={{ padding: SPACE[5], gap: SPACE[3] }}>{own.children}</View>
    </ScrollArea>
  );
}

/** Footer bar along the bottom edge of a `Modal` wrapped in `GlassGroup(spacing=10)`. */
export function ModalFooter(props: ViewProps) {
  const [own, rest] = split(props, ["children", "style", "ref"]);
  const modal = useModal("ModalFooter");
  modal.markCustomFooter();
  return (
    <GlassGroup
      spacing={SPACE["2_5"]}
      {...rest}
      ref={(node) => forwardNodeRef(own.ref, node)}
      style={[
        {
          justifyContent: "flex-end",
          alignItems: "center",
          paddingHorizontal: SPACE[5],
          paddingTop: SPACE[2],
          paddingBottom: SPACE[4],
        },
        own.style,
      ]}
    >
      {own.children}
    </GlassGroup>
  );
}

export interface ModalProps extends Omit<ViewProps, "title"> {
  open?: boolean;
  defaultOpen?: boolean;
  onOpenChange?: (open: boolean) => void;
  title?: Child;
  closeButton?: boolean;
  action?: Child;
  footer?: Child;
  dismissible?: boolean;
  size?: ControlSize;
  /** Aurora preset for dark Floating Aurora Shell mode. */
  preset?: AuroraPresetName;
  children?: Child;
  ref?: Ref;
  style?: StyleProp<ViewStyle>;
}

const MODAL_SPRING = [520, 42] as const;
const MODAL_KEYS = [
  "open",
  "defaultOpen",
  "onOpenChange",
  "title",
  "closeButton",
  "action",
  "footer",
  "dismissible",
  "size",
  "preset",
  "children",
  "style",
  "ref",
  "accessibilityLabel",
] as const;

function ModalRoot(props: ModalProps) {
  const [own, rest] = split(props, [...MODAL_KEYS]);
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
  const hasCustomHeader = signal(false);
  const hasCustomBody = signal(false);
  const hasCustomFooter = signal(false);

  const spring = createMotionSpring(open() ? 1 : 0, ...MODAL_SPRING, reduceMotion);
  const panelScale = spring.value.interpolate({
    inputRange: [0, 1],
    outputRange: [0.94, 1],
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

  const modalCtx: ModalContextValue = {
    close: () => {
      if (open()) setOpen(false);
    },
    titleText: () => (typeof own.title === "string" ? own.title : undefined),
    markCustomHeader: () => hasCustomHeader.set(true),
    markCustomBody: () => hasCustomBody.set(true),
    markCustomFooter: () => hasCustomFooter.set(true),
  };

  const showClose = () => own.closeButton !== false;
  const showShorthandHeader = () =>
    !hasCustomHeader() && (own.title != null || showClose() || own.action != null);

  const disposeBack = onBack(() => {
    if (!open()) return false;
    if (isDismissible()) setOpen(false);
    return true;
  });

  const radius = RADIUS["2xl"]; // 22pt
  const isSquircle = () => cornerShape() === "squircle";

  const modalInner = () => (
    <WithinGlassContext.Provider value={() => false}>
      <View style={{ width: "100%", maxHeight: Math.max(240, windowMetrics().height - 64) }}>
        <If when={showShorthandHeader()}>
          <View
            style={{
              minHeight: 48,
              paddingHorizontal: SPACE[4],
              paddingTop: SPACE[3],
              paddingBottom: SPACE[2],
              flexDirection: "row",
              alignItems: "center",
              gap: SPACE["2_5"],
            }}
          >
            <If when={showClose() && own.action != null}>
              <ModalClose />
            </If>
            <If when={own.title != null} else={<View style={{ flex: 1 }} />}>
              <ModalTitle>{own.title}</ModalTitle>
            </If>
            <If when={own.action != null}>
              <ModalAction>{own.action}</ModalAction>
            </If>
            <If when={showClose() && own.action == null}>
              <ModalClose />
            </If>
          </View>
        </If>

        <If
          when={hasCustomBody() || hasCustomHeader() || hasCustomFooter()}
          else={
            <ScrollArea style={{ flexShrink: 1 }}>
              <View style={{ padding: SPACE[5], gap: SPACE[3] }}>{own.children}</View>
            </ScrollArea>
          }
        >
          {own.children}
        </If>

        <If when={!hasCustomFooter() && own.footer != null}>
          <GlassGroup
            spacing={SPACE["2_5"]}
            style={{
              justifyContent: "flex-end",
              alignItems: "center",
              paddingHorizontal: SPACE[5],
              paddingTop: SPACE[2],
              paddingBottom: SPACE[4],
            }}
          >
            {own.footer}
          </GlassGroup>
        </If>
      </View>
    </WithinGlassContext.Provider>
  );

  const disposeTop = registerTopLayer(() => (
    <If when={mounted()}>
      <DialogDepthContext.Provider value={() => depth + 1}>
        <ControlSizeContext.Provider value={() => own.size}>
          <ModalContext.Provider value={modalCtx}>
            <View
              ref={scrimNode}
              pointerEvents={open() ? "auto" : "none"}
              role="dialog"
              focusable
              accessibilityLabel={
                own.accessibilityLabel ?? (typeof own.title === "string" ? own.title : "Modal")
              }
              onPointerDown={(e: PointerEvent) => {
                e.stopPropagation();
                requestClose();
              }}
              onClick={(e: GestureEvent) => e.stopPropagation()}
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
                    width: Math.min(456, Math.max(240, windowMetrics().width - 32)),
                    maxHeight: Math.max(240, windowMetrics().height - 64),
                    borderRadius: radius,
                    cornerSmoothing: isSquircle(),
                    borderCurve: isSquircle() ? "continuous" : "circular",
                    overflow: "hidden",
                    boxShadow:
                      scheme() === "dark"
                        ? "0px 20px 56px rgba(0, 0, 0, 0.56)"
                        : "0px 18px 50px rgba(25, 25, 35, 0.20)",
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
                      blur={18}
                      bend={10}
                      dispersion={0.24}
                      tint={tokens().glass}
                      style={{ width: "100%", maxHeight: Math.max(240, windowMetrics().height - 64) }}
                    >
                      {modalInner()}
                    </Glass>
                  }
                >
                  <View
                    style={{
                      width: "100%",
                      maxHeight: Math.max(240, windowMetrics().height - 64),
                      position: "relative",
                    }}
                  >
                    <AuroraBackdrop
                      preset={own.preset ?? "brandBlue"}
                      radius={radius}
                      borderWidth={highContrast() ? 1.0 : 0.75}
                    />
                    {modalInner()}
                  </View>
                </If>
              </View>
            </View>
          </ModalContext.Provider>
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

/**
 * Floating Aurora / Liquid Glass panel supporting shorthand props (`title`, `closeButton`,
 * `action`, `footer`) and compound parts (`Modal.Header`, `Modal.Title`, `Modal.Action`,
 * `Modal.Close`, `Modal.Body`, `Modal.Footer`).
 */
export const Modal = Object.assign(ModalRoot, {
  Header: ModalHeader,
  Title: ModalTitle,
  Action: ModalAction,
  Close: ModalClose,
  Body: ModalBody,
  Footer: ModalFooter,
});
