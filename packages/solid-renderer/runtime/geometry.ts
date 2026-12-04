import {
  batch,
  createContext,
  useContext,
  createRenderEffect,
  createSignal,
  type Accessor,
} from "solid-js";
import {
  bindNodeRef,
  bindStyle,
  insert,
  overlayParent,
  removeNode,
  spread,
} from "@impasto/solid-renderer";
import { scene } from "./scene.ts";
import type { AnchorSpec, NodeHandle, NodeRect, StyleEnvironment, WindowInsets } from "../src/scene.ts";
import type { StyleInput } from "../src/style.ts";
import type { HostProps, UIChildren } from "../src/jsx.ts";

export const PortalParentContext = createContext<Accessor<NodeHandle | null>>();
/** Native style environment inherited by portals opened under a scoped ThemeProvider. */
export const PortalEnvironmentContext = createContext<Accessor<StyleEnvironment | null> | null>(null);
/** Tests native ancestry, including for nodes mounted through a portal. */
export function isDescendant(ancestor: NodeHandle, node: NodeHandle): boolean {
  for (let current = node; current !== 0; current = scene.parent(current)) {
    if (current === ancestor) return true;
  }
  return false;
}

/** Physical window insets already applied by the current layout parent. */
export const ConsumedInsetsContext = createContext<Accessor<WindowInsets> | null>(null);

/** Mount into a native parent under the caller's reactive owner. */
export function Portal(props: {
  target?: NodeHandle;
  when?: boolean;
  children?: UIChildren;
}): null {
  const inherited = useContext(PortalParentContext);
  const envAccessor = useContext(PortalEnvironmentContext);
  createRenderEffect(() => props.when !== false, (mounted) => {
    if (!mounted) return;
    const layer = scene.createElement("stack", {
      style: {
        position: "absolute",
        left: 0,
        top: 0,
        pointerEvents: "box-none",
        width: "100%",
        height: "100%",
      },
    });
    scene.setComponentStyle(layer, {
      gridTemplateColumns: "minmax(0, 1fr)",
      gridTemplateRows: "minmax(0, 1fr)",
    });
    if (envAccessor) {
      createRenderEffect(
        () => envAccessor(),
        (env) => {
          scene.setNodeStyleEnvironment(layer, env);
        },
      );
    }
    createRenderEffect(
      () => props.target ?? inherited?.() ?? overlayParent(),
      (parent) => scene.insertNode(parent, layer, 0),
    );
    insert(layer, () => ConsumedInsetsContext({
      value: null,
      get children() { return props.children; },
    }));
    return () => removeNode(layer);
  });
  return null;
}

const anchoredProps = new Set([
  "anchor",
  "placement",
  "flip",
  "shift",
  "matchWidth",
  "boundary",
  "offsetX",
  "offsetY",
  "children",
  "ref",
  "style",
  "defaults",
  "class",
  "classList",
]);

export function Anchored(props: AnchorSpec & HostProps & { defaults?: StyleInput }): NodeHandle {
  const panel = scene.createElement("view");
  bindStyle(panel, {
    get defaults() { return [{ position: "absolute" as const }, ...[props.defaults].flat()]; },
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
  spread(
    panel,
    () =>
      Object.fromEntries(
        Object.keys(props)
          .filter((key) => !anchoredProps.has(key))
          .map((key) => [key, props[key as keyof typeof props]]),
      ),
    true,
  );
  bindNodeRef(panel, () => props.ref);
  createRenderEffect(
    () => ({
      anchor: props.anchor,
      placement: props.placement,
      flip: props.flip,
      shift: props.shift,
      matchWidth: props.matchWidth,
      boundary: props.boundary,
      offsetX: props.offsetX,
      offsetY: props.offsetY,
    }),
    (spec) => scene.setAnchor(panel, spec.anchor ? spec : null),
  );
  insert(panel, () => props.children);
  return panel;
}

const listeners = new Map<NodeHandle, Set<(rect: NodeRect) => void>>();
const latest = new Map<NodeHandle, NodeRect>();
const empty: NodeRect = {
  x: 0,
  y: 0,
  w: 0,
  h: 0,
  sceneX: 0,
  sceneY: 0,
  contentW: 0,
  contentH: 0,
};

export function useNodeRect(node: () => NodeHandle | null): Accessor<NodeRect> {
  const [rect, setRect] = createSignal(empty);
  createRenderEffect(node, (id) => {
    setRect(empty);
    if (!id) return;
    if (!listeners.size)
      scene.onRectChanges((changes) => batch(() => {
        for (const change of changes) {
          latest.set(change.node, change);
          for (const listener of [...(listeners.get(change.node) ?? [])])
            listener(change);
        }
      }));
    let subscribers = listeners.get(id);
    if (!subscribers) {
      subscribers = new Set();
      listeners.set(id, subscribers);
      scene.observeRect(id);
    }
    subscribers.add(setRect);
    setRect(latest.get(id) ?? empty);
    return () => {
      subscribers.delete(setRect);
      if (!subscribers.size) {
        listeners.delete(id);
        latest.delete(id);
        scene.unobserveRect(id);
      }
      if (!listeners.size) scene.onRectChanges();
    };
  });
  return rect;
}
