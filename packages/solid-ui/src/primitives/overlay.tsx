import {
  createContext,
  useContext,
  createRenderEffect,
  createSignal,
  onCleanup,
} from "solid-js";
import {
  Anchored,
  Portal,
  PortalParentContext,
  scene,
  restoreFocus,
  takeInitialFocus,
  type NodeHandle,
} from "@impasto/solid-renderer";
import { View } from "../View.tsx";
import { Pressable } from "../Pressable.tsx";
import type { MenuProps, PressableProps, ViewProps } from "../props.ts";
import { registerOverlay } from "../overlay/registry.ts";
import { Role } from "../semantics.ts";

export function FocusTrap(props: ViewProps & { initialFocus?: NodeHandle }) {
  const previous = scene.focused();
  const [shell, setShell] = createSignal<NodeHandle | null>(null);
  createRenderEffect(shell, (node) => {
    if (!node) return;
    scene.pushFocusScope(node);
    takeInitialFocus(node, props.initialFocus);
    return () => {
      if (scene.popFocusScope(node)) restoreFocus(previous);
    };
  });
  return (
    <PortalParentContext value={shell}>
      <View
        {...props}
        ref={(node) => {
          setShell(node);
          props.ref?.(node);
        }}
      >
        {props.children}
      </View>
    </PortalParentContext>
  );
}

export function DismissableLayer(
  props: ViewProps & { onDismiss: () => void; modal?: boolean },
) {
  const [node, setNode] = createSignal<NodeHandle | null>(null);
  createRenderEffect(
    () => !!props.modal,
    (modal) => registerOverlay({ modal, close: () => props.onDismiss() }),
  );
  createRenderEffect(node, (id) => {
    if (!id) return;
    const keymap = scene.bindKeymap(
      id,
      [{ key: "Escape", action: "dismiss" }],
      () => props.onDismiss(),
    );
    return () => scene.unbindKeymap(keymap);
  });
  return (
    <View
      {...props}
      ref={(id) => {
        setNode(id);
        props.ref?.(id);
      }}
      pointerEvents="box-none"
      style={[
        { position: "absolute", left: 0, right: 0, top: 0, bottom: 0 },
        ...[props.style].flat(),
      ]}
    >
      <View
        pointerEvents="box-only"
        style={{ position: "absolute", left: 0, right: 0, top: 0, bottom: 0 }}
        onClick={(e) => {
          e.stopPropagation();
          props.onDismiss();
        }}
      />
      {props.children}
    </View>
  );
}

export function Popover(props: MenuProps & { focusOnOpen?: boolean }) {
  function focusPanel(node: NodeHandle | null) {
    props.ref?.(node);
    if (!node) return;
    const previous = scene.focused();
    let mounted = true;
    const handles: number[] = [];
    if (typeof props.anchor === "number" && props.anchor) {
      handles.push(
        scene.bindKeymap(
          props.anchor,
          [
            { key: "Escape", action: "dismiss" },
            { key: "Down", action: "enter" },
          ],
          (action) => {
            if (action === "enter") takeInitialFocus(node);
            else props.onClose();
          },
        ),
      );
    }
    queueMicrotask(() => {
      if (mounted && props.focusOnOpen !== false) takeInitialFocus(node);
    });
    onCleanup(() => {
      mounted = false;
      for (const id of handles) scene.unbindKeymap(id);
      if (props.focusOnOpen !== false) restoreFocus(previous);
    });
  }
  return (
    <Portal when={props.open && !!props.anchor}>
      <DismissableLayer onDismiss={props.onClose}>
        <Anchored
          anchor={props.anchor}
          placement={props.placement}
          matchWidth={props.matchWidth}
          flip
          shift
          ref={focusPanel}
          style={[{ pointerEvents: "opaque" }, ...[props.style].flat()]}
          class={props.class}
          classList={props.classList}
        >
          <View {...props.contentProps}>{props.children}</View>
        </Anchored>
      </DismissableLayer>
    </Portal>
  );
}

interface MenuState {
  register(node: NodeHandle, label: () => string): void;
  typeahead(text: string): boolean;
}
const MenuContext = createContext<MenuState>();

function MenuRoot(props: MenuProps) {
  const items = new Map<NodeHandle, () => string>();
  let prefix = "";
  let last = -Infinity;
  const state: MenuState = {
    register(node, label) {
      items.set(node, label);
      onCleanup(() => items.delete(node));
    },
    typeahead(text) {
      if (text.length !== 1 || !text.trim()) return false;
      const now = performance.now();
      prefix = (now - last < 700 ? prefix : "") + text.toLowerCase();
      last = now;
      const entries = [...items].filter(([node]) => scene.isFocusable(node));
      const start = entries.findIndex(([node]) => node === scene.focused()) + 1;
      for (let i = 0; i < entries.length; i++) {
        const [node, label] = entries[(start + i) % entries.length]!;
        if (label().toLowerCase().startsWith(prefix)) {
          scene.focus(node);
          return true;
        }
      }
      return false;
    },
  };
  return (
    <Popover {...props}>
      <MenuContext value={state}>
        <View
          role={Role.Menu}
          focusGroup={{ orientation: "vertical", loop: true }}
          onKeyDown={(event) => {
            if (state.typeahead(event.key)) {
              event.stopPropagation();
              event.preventDefault();
            }
          }}
        >
          {props.children}
        </View>
      </MenuContext>
    </Popover>
  );
}

function Item(props: PressableProps & { label: string }) {
  const menu = useContext(MenuContext);
  if (!menu) throw new Error("Menu.Item requires Menu.Root");
  return (
    <Pressable
      {...props}
      role={Role.MenuItem}
      accessibilityLabel={props.accessibilityLabel ?? props.label}
      ref={(node) => {
        if (node) menu.register(node, () => props.label);
        props.ref?.(node);
      }}
      onText={(text) => {
        if (!menu.typeahead(text)) props.onText?.(text);
      }}
    >
      {props.children ?? props.label}
    </Pressable>
  );
}
export const Menu = /* @__PURE__ */ Object.assign(MenuRoot, {
  Root: MenuRoot,
  Item,
});
