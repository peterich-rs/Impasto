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
  type StyleProp,
  type ViewStyle,
} from "impasto";
import {
  attachSakugaLayerCanvas,
  clearAllFx,
  createSakugaLayer,
  disposeSakugaLayer,
  frontLayer,
  renderSakugaLayer,
  type SakugaLayer,
} from "./clock.ts";
import { clearBakedWords } from "./lettering.ts";
import { setSakugaTune, type SakugaTuneState } from "./theme.ts";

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
 * Uses targeted `invalidateCanvas` redraws (zero Solid2 signal churn per frame).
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

/** Creates an isolated per-control back layer that cleans up automatically with its reactive owner. */
export function useSakugaBackLayer(): SakugaLayer {
  const layer = createSakugaLayer();
  cleanup(() => {
    disposeSakugaLayer(layer);
  });
  return layer;
}

export interface SakugaBackLayerProps {
  layer: SakugaLayer;
  pad?: number;
  style?: StyleProp<ViewStyle>;
  children?: Child;
}

/**
 * Wraps a control with an oversized transparent Canvas strictly behind the control
 * foreground (matching `canvas.back { inset: -200px; z-index: -1 }` in sakuga-vfx).
 */
export function SakugaBackLayer(props: SakugaBackLayerProps): Child {
  const canvasNode = signal<Node | null>(null);
  const pad = () => props.pad ?? 200;

  effect(() => {
    const node = canvasNode();
    if (!node) return;
    return attachSakugaLayerCanvas(props.layer, node);
  });

  return (
    <Stack style={[{ position: "relative" }, props.style]}>
      <Canvas
        deferWhenOffscreen={false}
        ref={canvasNode}
        pointerEvents="none"
        style={{
          position: "absolute",
          left: -pad(),
          top: -pad(),
          right: -pad(),
          bottom: -pad(),
        }}
        draw={(ctx, size) => {
          const rect = canvasNode()?.sceneRect();
          const ox = rect ? rect.x : 0;
          const oy = rect ? rect.y : 0;
          renderSakugaLayer(props.layer, ctx, size.width, size.height, ox, oy);
        }}
      />
      {props.children}
    </Stack>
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
