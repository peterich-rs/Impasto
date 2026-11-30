import { createRenderEffect, createSignal, useContext } from "solid-js";
import {
  Portal,
  SubtreeVisibleContext,
  scene,
  spring,
  type NodeHandle,
} from "@impasto/solid-renderer";
import { View } from "../View.tsx";
import { DismissableLayer, FocusTrap } from "./overlay.tsx";
import type { DialogProps } from "../props.ts";

type ModalProps = DialogProps & { placement?: "center" | "bottom" };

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
  return (
    <Portal when={mounted()}>
      <FocusTrap
        initialFocus={props.initialFocus}
        style={{ width: "100%", height: "100%" }}
      >
        <DismissableLayer
          modal
          onDismiss={props.onClose}
          class={props.scrimProps?.class}
          classList={props.scrimProps?.classList}
          style={[
            {
              justifyContent: props.placement === "bottom" ? "end" : "center",
              alignItems: props.placement === "bottom" ? "stretch" : "center",
            },
            ...[props.scrimProps?.style].flat(),
          ]}
        >
          <View
            pointerEvents="opaque"
            accessibilityLabel={props.title}
            class={props.class}
            classList={props.classList}
            style={props.style}
            ref={(id) => {
              setPanel(id);
              props.ref?.(id);
              if (id) scene.setTransitionSnapshot?.(id, true);
            }}
          >
            {props.children}
          </View>
        </DismissableLayer>
      </FocusTrap>
    </Portal>
  );
}
export function Dialog(props: DialogProps) {
  return <Modal {...props} placement="center" />;
}
export function Sheet(props: DialogProps) {
  return <Modal {...props} placement="bottom" />;
}
