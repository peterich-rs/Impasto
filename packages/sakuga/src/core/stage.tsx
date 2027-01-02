import {
  Canvas,
  type Child,
  type Dispose,
  type Node,
  Stack,
  View,
  cleanup,
  context,
  effect,
  registerTopLayer,
  signal,
  untracked,
  type StyleProp,
  type ViewStyle,
} from "impasto";
import { invalidateCanvas } from "impasto/canvas";
import {
  attachSakugaLayerCanvas,
  clearAllFx,
  createSakugaLayer,
  disposeSakugaLayer,
  frontLayer,
  renderSakugaLayer,
  subscribeSakugaLayerActive,
  type SakugaLayer,
} from "./clock.ts";
import { clearBakedWords } from "./lettering.ts";
import { sakugaTune, setSakugaTune, type SakugaTuneState } from "./theme.ts";

export interface SakugaPortalEntry {
  readonly id: number;
  readonly render: () => Child;
}

export interface SakugaPortalController {
  mount(render: () => Child): () => void;
}

let nextPortalId = 1;
const portalEntries = signal<readonly SakugaPortalEntry[]>([]);
let activeStageCount = 0;

function registerPortalSlot(render: () => Child): () => void {
  const id = nextPortalId++;
  portalEntries.update((list) => [...list, { id, render }]);
  return () => {
    portalEntries.update((list) => list.filter((item) => item.id !== id));
  };
}

const SakugaPortalContext = context<SakugaPortalController>({
  mount: registerPortalSlot,
});

export function useSakugaPortal(): SakugaPortalController {
  return SakugaPortalContext();
}

export interface SakugaProviderProps {
  tune?: Partial<SakugaTuneState>;
  children?: Child;
}

/**
 * Mounts the shared top-most Sakuga VFX canvas and portal host via a single
 * `registerTopLayer` call so anime effects always render above dialogs,
 * command palettes, and scroll containers without intercepting pointer input.
 * Uses targeted `invalidateCanvas` redraws (zero signal churn per frame).
 */
export function SakugaProvider(props: SakugaProviderProps): Child {
  effect(() => {
    if (props.tune) {
      setSakugaTune(props.tune);
    }
  });

  activeStageCount += 1;
  let detachFrontCanvas: Dispose | null = null;
  const disposeTop = registerTopLayer(() => (
    <Stack
      pointerEvents="box-none"
      style={{ position: "absolute", top: 0, right: 0, bottom: 0, left: 0 }}
    >
      <Each of={portalEntries()} key={(entry) => entry.id}>
        {(entry) => entry().render()}
      </Each>
      <Canvas
        ref={(node) => {
          detachFrontCanvas?.();
          detachFrontCanvas = attachSakugaLayerCanvas(frontLayer, node);
        }}
        pointerEvents="none"
        style={{ position: "absolute", top: 0, right: 0, bottom: 0, left: 0 }}
        draw={(ctx, size) => {
          renderSakugaLayer(frontLayer, ctx, size.width, size.height, 0, 0);
        }}
      />
    </Stack>
  ));

  cleanup(() => {
    detachFrontCanvas?.();
    detachFrontCanvas = null;
    disposeTop();
    activeStageCount = Math.max(0, activeStageCount - 1);
    if (activeStageCount === 0) {
      clearAllFx();
      clearBakedWords();
    }
  });

  const controller: SakugaPortalController = {
    mount: registerPortalSlot,
  };

  return (
    <SakugaPortalContext.Provider value={controller}>
      {props.children}
    </SakugaPortalContext.Provider>
  );
}

export interface SakugaInsets {
  top: number;
  right: number;
  bottom: number;
  left: number;
}

export type SakugaPad = number | Partial<SakugaInsets>;

export function normalizeSakugaPad(pad?: SakugaPad, scale = 1): SakugaInsets {
  const s = Math.max(1, Number.isFinite(scale) ? scale : 1);
  const resolve = (val?: number) => Math.ceil((val ?? 180) * s);
  if (typeof pad === "number") {
    const p = resolve(pad);
    return { top: p, right: p, bottom: p, left: p };
  }
  return {
    top: resolve(pad?.top),
    right: resolve(pad?.right),
    bottom: resolve(pad?.bottom),
    left: resolve(pad?.left),
  };
}

/** Creates an isolated per-control local front layer that cleans up automatically with its owner. */
export function useSakugaFrontLayer(): SakugaLayer {
  const layer = createSakugaLayer({ space: "local" });
  cleanup(() => {
    disposeSakugaLayer(layer);
  });
  return layer;
}

/** Creates a paired per-control local back + front layer that clean up automatically with their owner. */
export function useSakugaLayers(): { back: SakugaLayer; front: SakugaLayer } {
  const back = createSakugaLayer({ space: "local" });
  const front = createSakugaLayer({ space: "local" });
  cleanup(() => {
    disposeSakugaLayer(back);
    disposeSakugaLayer(front);
  });
  return { back, front };
}

/**
 * Creates an isolated per-control back layer that cleans up automatically with its reactive owner.
 * Temporarily defaults to scene-space until all legacy controls finish migrating to local space.
 */
export function useSakugaBackLayer(): SakugaLayer {
  const layer = createSakugaLayer({ space: "scene" });
  cleanup(() => {
    disposeSakugaLayer(layer);
  });
  return layer;
}

export function SakugaLocalCanvas(props: { layer: SakugaLayer; pad?: SakugaPad }): Child {
  const canvasNode = signal<Node | null>(null);
  const insets = () => {
    const t = sakugaTune();
    return normalizeSakugaPad(props.pad, Math.max(t.fxScale, t.sfxSize));
  };

  effect(() => {
    const node = canvasNode();
    if (!node) return;
    return attachSakugaLayerCanvas(props.layer, node, () => {
      const pad = untracked(insets);
      return { x: pad.left, y: pad.top };
    });
  });

  effect(() => {
    // Re-read insets so runtime fxScale / sfxSize changes redraw active particles at their
    // stable host-local positions with the updated padding translation.
    const pad = insets();
    const node = untracked(canvasNode);
    if (node && props.layer.live.length > 0) {
      invalidateCanvas(node);
    }
    void pad;
  });

  return (
    <Canvas
      deferWhenOffscreen={false}
      ref={canvasNode}
      pointerEvents="none"
      style={{
        position: "absolute",
        top: -insets().top,
        right: -insets().right,
        bottom: -insets().bottom,
        left: -insets().left,
      }}
      draw={(ctx, size) => {
        if (props.layer.coordinateSpace === "local") {
          const pad = untracked(insets);
          renderSakugaLayer(props.layer, ctx, size.width, size.height, pad.left, pad.top);
          return;
        }
        const rect = canvasNode()?.sceneRect();
        const ox = rect ? rect.x : 0;
        const oy = rect ? rect.y : 0;
        renderSakugaLayer(props.layer, ctx, size.width, size.height, ox, oy);
      }}
    />
  );
}

export interface SakugaLayerHostProps {
  back?: SakugaLayer;
  front?: SakugaLayer;
  pad?: SakugaPad;
  elevateOnActive?: boolean;
  style?: StyleProp<ViewStyle>;
  children?: Child;
}

/**
 * Wraps a control with optional local back and front Sakuga canvases sharing the same pad/origin.
 */
export function SakugaLayerHost(props: SakugaLayerHostProps): Child {
  const frontActive = signal(false);

  effect(() => {
    if (!props.elevateOnActive || !props.front) {
      frontActive.set(false);
      return;
    }
    return subscribeSakugaLayerActive(props.front, (active) => {
      frontActive.set(active);
    });
  });

  return (
    <View
      style={[
        { position: "relative", zIndex: frontActive() ? 20 : undefined },
        props.style,
      ]}
    >
      <If when={props.back}>
        {(backLayer) => <SakugaLocalCanvas layer={backLayer()} pad={props.pad} />}
      </If>
      {props.children}
      <If when={props.front}>
        {(frontLayer) => <SakugaLocalCanvas layer={frontLayer()} pad={props.pad} />}
      </If>
    </View>
  );
}

export interface SakugaBackLayerProps {
  layer: SakugaLayer;
  pad?: SakugaPad;
  style?: StyleProp<ViewStyle>;
  children?: Child;
}

/**
 * Wraps a control with an oversized transparent Canvas strictly behind the control
 * foreground (matching `canvas.back { inset: -200px; z-index: -1 }` in sakuga-vfx).
 */
export function SakugaBackLayer(props: SakugaBackLayerProps): Child {
  return (
    <SakugaLayerHost back={props.layer} pad={props.pad} style={props.style}>
      {props.children}
    </SakugaLayerHost>
  );
}

export function SakugaPortal(props: { when: boolean; children: () => Child }): Child {
  const portal = useSakugaPortal();
  let unmount: (() => void) | null = null;

  const sync = (open: boolean) => {
    if (open && !unmount) {
      unmount = portal.mount(props.children);
    } else if (!open && unmount) {
      unmount();
      unmount = null;
    }
  };

  cleanup(() => {
    if (unmount) {
      unmount();
      unmount = null;
    }
  });

  // Reactive mount/unmount via View effect-free lifecycle
  return (
    <If when={props.when}>
      {() => {
        sync(true);
        cleanup(() => sync(false));
        return <View style={{ display: "none" }} />;
      }}
    </If>
  );
}
