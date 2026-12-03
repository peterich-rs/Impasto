import { createRenderEffect, createSignal, untrack, useContext } from "solid-js";
import {
  Portal,
  SubtreeVisibleContext,
  bindStyle,
  scene,
  spring,
  type NodeHandle,
  type StyleInput,
} from "@impasto/solid-renderer";
import { StyledView } from "../View.tsx";
import { DismissableLayer, FocusTrap } from "./overlay.tsx";
import type { SlotHost } from "./slot.ts";
import type { DialogProps } from "../props.ts";
import { Role } from "../semantics.ts";

type DialogRootProps = DialogProps & {
  componentStyle?: StyleInput;
  scrimComponentStyle?: StyleInput;
  asChild?: SlotHost;
};
type ModalProps = DialogRootProps & { placement?: "center" | "bottom" };

/** Retain the mounted subtree until the native exit spring settles. */
export function Modal(props: ModalProps) {
  const visible = useContext(SubtreeVisibleContext);
  let notifyClosed = false;
  const [mounted, setMounted] = createSignal(false);
  const [panel, setPanel] = createSignal<NodeHandle | null>(null);
  createRenderEffect(
    () => props.open && visible(),
    (open) => {
      if (open) {
        notifyClosed = false;
        setMounted(true);
      }
      if (!visible()) setMounted(false);
    },
  );
  createRenderEffect(
    () => ({ id: panel(), open: props.open, visible: visible() }),
    ({ id, open, visible }) => {
      if (!id || !visible) return;
      const stopFade = spring({
        id,
        prop: "opacity",
        from: open ? 0 : 255,
        to: open ? 255 : 0,
        write: (value) =>
          scene.patchStyle(id, { opacity: Math.round(value) / 255 }),
        onDone: () => {
          if (!open && !props.open) {
            notifyClosed = true;
            setMounted(false);
          }
        },
      });
      const stopSlide =
        props.placement === "bottom"
          ? spring({
              id,
              prop: "translateY",
              from: open ? 48 : 0,
              to: open ? 0 : 48,
              write: (value) => scene.patchStyle(id, { translateY: value }),
            })
          : undefined;
      return () => {
        stopFade();
        stopSlide?.();
      };
    },
  );
  createRenderEffect(panel, (id) => {
    if (!id && notifyClosed) {
      notifyClosed = false;
      props.onClosed?.();
    }
  });
  function attachPanel(id: NodeHandle | null) {
    setPanel(id);
    props.ref?.(id);
    if (id) scene.setTransitionSnapshot?.(id, true);
  }
  const asChild = untrack(() => props.asChild);
  return (
    <Portal when={mounted()}>
      <FocusTrap
        active={props.open && visible()}
        initialFocus={props.initialFocus}
        style={{ width: "100%", height: "100%" }}
      >
        <DismissableLayer
          modal
          onDismiss={props.onClose}
          class={props.scrimProps?.class}
          classList={props.scrimProps?.classList}
          componentStyle={[
            {
              justifyContent: props.placement === "bottom" ? "end" : "center",
              alignItems: props.placement === "bottom" ? "stretch" : "center",
            },
            ...[props.scrimComponentStyle].flat(),
          ]}
          style={props.scrimProps?.style}
        >
          {asChild ? (
            asChild({
              ref: (id) => {
                attachPanel(id);
                if (id !== null) {
                  bindStyle(id, {
                    defaults: [{ pointerEvents: "opaque" }, ...[props.componentStyle].flat()],
                    get style() {
                      return props.style;
                    },
                    get class() {
                      return props.class;
                    },
                    get classList() {
                      return props.classList;
                    },
                  });
                  if (props.title !== undefined) {
                    scene.setSemantics(id, Role.Generic, props.title);
                  }
                }
              },
              get children() {
                return props.children;
              },
            })
          ) : (
            <StyledView
              componentStyle={props.componentStyle}
              pointerEvents="opaque"
              accessibilityLabel={props.title}
              class={props.class}
              classList={props.classList}
              style={props.style}
              ref={attachPanel}
            >
              {props.children}
            </StyledView>
          )}
        </DismissableLayer>
      </FocusTrap>
    </Portal>
  );
}
export function Dialog(props: DialogRootProps) {
  return <Modal {...props} placement="center" />;
}
export function Sheet(props: DialogRootProps) {
  return <Modal {...props} placement="bottom" />;
}
