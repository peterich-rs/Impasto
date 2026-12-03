import type { StyleInput } from "@impasto/solid-renderer";
import {
  createContext,
  useContext,
  createRenderEffect,
  createSignal,
  onCleanup,
  untrack,
} from "solid-js";
import {
  Anchored,
  Portal,
  PortalParentContext,
  bindStyle,
  scene,
  restoreFocus,
  takeInitialFocus,
  type NodeHandle,
} from "@impasto/solid-renderer";
import { StyledView, View, type StyledViewProps } from "../View.tsx";
import { Pressable } from "../Pressable.tsx";
import type { MenuProps, PressableProps, ViewProps } from "../props.ts";
import { registerOverlay } from "../overlay/registry.ts";
import { Role } from "../semantics.ts";
import { composeSlotRefs, type SlotHost } from "./slot.ts";

export function FocusTrap(
  props: ViewProps & {
    initialFocus?: NodeHandle;
    active?: boolean;
    asChild?: SlotHost;
  },
) {
  const [shell, setShell] = createSignal<NodeHandle | null>(null);
  createRenderEffect(
    () => ({ node: shell(), active: props.active ?? true }),
    ({ node, active }) => {
      if (!node || !active) return;
      const previous = scene.focused();
      scene.pushFocusScope(node);
      takeInitialFocus(node, props.initialFocus);
      return () => {
        if (scene.popFocusScope(node)) restoreFocus(previous);
      };
    },
  );
  const ref = composeSlotRefs(setShell, (node) => props.ref?.(node));
  return (
    <PortalParentContext value={shell}>
      {props.asChild ? (
        props.asChild({ ref, children: props.children })
      ) : (
        <View {...props} ref={ref}>
          {props.children}
        </View>
      )}
    </PortalParentContext>
  );
}

export function DismissableLayer(
  props: StyledViewProps & { onDismiss: () => void; modal?: boolean; asChild?: SlotHost },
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
  const scrim = (
    <View
      pointerEvents="box-only"
      style={{ position: "absolute", left: 0, right: 0, top: 0, bottom: 0 }}
      onClick={(e) => {
        e.stopPropagation();
        props.onDismiss();
      }}
    />
  );
  const asChild = untrack(() => props.asChild);
  if (asChild) {
    return asChild({
      ref: (id) => {
        setNode(id);
        props.ref?.(id);
        if (id !== null) {
          bindStyle(id, {
            defaults: [
              { position: "absolute", left: 0, right: 0, top: 0, bottom: 0, pointerEvents: "box-none" },
              ...[props.componentStyle].flat(),
            ],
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
        }
      },
      get children() {
        return [scrim, props.children];
      },
    });
  }
  return (
    <StyledView
      {...props}
      ref={(id) => {
        setNode(id);
        props.ref?.(id);
      }}
      pointerEvents="box-none"
      componentStyle={[
        { position: "absolute", left: 0, right: 0, top: 0, bottom: 0 },
        ...[props.componentStyle].flat(),
      ]}
    >
      {scrim}
      {props.children}
    </StyledView>
  );
}

export function Popover(
  props: MenuProps & { focusOnOpen?: boolean; componentStyle?: StyleInput; asChild?: SlotHost },
) {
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
  const asChild = untrack(() => props.asChild);
  if (asChild) {
    return (
      <Portal when={props.open && !!props.anchor}>
        <DismissableLayer onDismiss={props.onClose}>
          {asChild({
            ref: (node) => {
              focusPanel(node);
              if (node === null) return;
              bindStyle(node, {
                defaults: [{ position: "absolute", pointerEvents: "opaque" }, ...[props.componentStyle].flat()],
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
              createRenderEffect(
                () => ({
                  anchor: props.anchor,
                  placement: props.placement,
                  matchWidth: props.matchWidth,
                  flip: true,
                  shift: true,
                }),
                (spec) => scene.setAnchor(node, spec.anchor ? spec : null),
              );
            },
            get children() {
              return props.children;
            },
          })}
        </DismissableLayer>
      </Portal>
    );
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
          defaults={[{ pointerEvents: "opaque" }, ...[props.componentStyle].flat()]}
          style={props.style}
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

function MenuRoot(props: MenuProps & { componentStyle?: StyleInput }) {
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
