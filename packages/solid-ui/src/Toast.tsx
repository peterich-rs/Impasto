import { createTrackedEffect, onCleanup, untrack } from "solid-js";
import {
  directionFor,
  scene,
  overlayParent,
  removeNode,
  spring,
} from "@impasto/solid-renderer";
import { colorBytes } from "./colors.ts";
import { nodeId } from "./scene-ext.ts";
import type { ToastProps } from "./props.ts";
import { Role } from "./semantics.ts";
import { createNodeRef, createStyleTarget } from "./target.ts";
import { useTheme } from "./use-theme.ts";

/**
 * Non-modal message. No scrim and no focus scope. Closes after `durationMs`.
 * Leave runs in reverse and removes the shell only after it finishes.
 */
export function Toast(props: ToastProps): null {
  const theme = useTheme();
  const panelStyle = createStyleTarget(() => props, () => ({
    position: "absolute", bottom: theme().space.l, right: theme().space.l,
    padding: theme().space.m, maxWidth: "90%", pointerEvents: "none",
    backgroundColor: colorBytes(theme().color.surface), borderRadius: theme().shape.m,
  }));
  const textStyle = createStyleTarget(() => props.textProps, () => ({
    fontSize: theme().typography.body.size, color: colorBytes(theme().color.text),
    fontWeight: theme().typography.body.weight, writingDirection: directionFor(theme().locale),
  }));
  const panelRef = createNodeRef(() => props.ref);
  let panel = 0;
  let label = 0;
  let openedAt = 0;
  let closing = false;
  let stopSlide = () => {};
  function slide(leaving: boolean, onDone?: () => void): void {
    stopSlide();
    if (panel === 0) {
      onDone?.();
      return;
    }
    let left = 2;
    let finished = false;
    const done = () => {
      left -= 1;
      if (left === 0) {
        finished = true;
        onDone?.();
      }
    };
    const stopFade = spring({
      id: panel,
      prop: "opacity",
      from: leaving ? 255 : 0,
      to: leaving ? 0 : 255,
      retarget: true,
      write: (value) =>
        scene.patchStyle(panel, {
          opacity: Math.round(value) / 255,
        }),
      onDone: onDone ? done : undefined,
    });
    const stopPanel = spring({
      id: panel,
      prop: "translateY",
      from: leaving ? 0 : 24,
      to: leaving ? 24 : 0,
      retarget: true,
      write: (value) =>
        scene.patchStyle(panel, {
          translateY: value,
        }),
      onDone: onDone ? done : undefined,
    });
    if (finished) return;
    stopSlide = () => {
      stopFade();
      stopPanel();
    };
  }
  function dismiss(): void {
    stopSlide();
    panelRef.clear();
    panelStyle.detach();
    textStyle.detach();
    if (panel !== 0) removeNode(panel);
    panel = 0;
    label = 0;
    closing = false;
  }
  function ensure(): void {
    if (panel !== 0) return;
    const overlay = nodeId(overlayParent());
    panel = scene.createElement("view");
    label = scene.createElement("text", { value: props.text });
    scene.insert(overlay, panel, 0);
    scene.insert(panel, label, 0);
    panelStyle.attach(panel);
    textStyle.attach(label);
    panelRef.attach(panel);
  }
  function beginClose(): void {
    if (closing) return;
    closing = true;
    if (panel === 0) {
      props.onClosed?.();
      return;
    }
    slide(true, () => {
      dismiss();
      props.onClosed?.();
    });
  }
  createTrackedEffect(() => {
    if (!props.open) {
      untrack(beginClose);
      return;
    }
    untrack(() => {
      if (panel === 0 || closing) {
        openedAt = performance.now();
        closing = false;
        ensure();
        slide(false);
      }
    });
    const remaining = (props.durationMs ?? 3000) - (performance.now() - openedAt);
    const timer = setTimeout(() => props.onClose(), Math.max(0, remaining));
    onCleanup(() => clearTimeout(timer));
  });
  createTrackedEffect(() => {
    if (props.open && label !== 0) {
      scene.setText(label, props.text);
      scene.setSemantics(panel, Role.Text, props.text, undefined, undefined, undefined,
        undefined, undefined, undefined, undefined, undefined, { live: "polite" });
    }
  });
  onCleanup(dismiss);
  return null;
}
