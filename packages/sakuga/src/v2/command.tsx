import {
  Input,
  type Child,
  type Node,
  Text,
  View,
  cleanup,
  computed,
  effect,
  onBack,
  signal,
  type StyleProp,
  type ViewStyle,
} from "impasto";
import {
  SakugaLayerHost,
  SakugaPortal,
  at,
  atInLayer,
  clearSakugaLayer,
  donut,
  focusLines,
  frontLayer,
  inkBurst,
  isCalm,
  later,
  puff,
  sakugaTokens,
  sfx,
  slashWrap,
  triggerHaptic,
  useSakugaLayers,
  useSquashy,
  waitSakugaLayersDrain,
  type SakugaLayer,
} from "../core/index.ts";

export interface SakugaCommandItem {
  id: string;
  label: string;
  shortcut?: string;
}

export interface SakugaCommandProps {
  items?: readonly SakugaCommandItem[];
  triggerLabel?: string;
  onExecute?: (item: SakugaCommandItem) => void;
  testID?: string;
  style?: StyleProp<ViewStyle>;
}

const DEFAULT_COMMANDS: readonly SakugaCommandItem[] = [
  { id: "deploy", label: "Deploy to production", shortcut: "⌘D" },
  { id: "trace", label: "Capture GPU frame trace", shortcut: "⌘T" },
  { id: "theme", label: "Toggle Manga Ink theme", shortcut: "⌘M" },
  { id: "reset", label: "Reset Feel springs", shortcut: "⌘R" },
];

const PANEL_PAD = { top: 240, right: 240, bottom: 240, left: 240 } as const;

export function SakugaCommand(props: SakugaCommandProps): Child {
  const open = signal(false);
  const panelVisible = signal(false);
  const portalMounted = signal(false);
  const drainSize = signal({ w: 340, h: 220 });
  const query = signal("");
  const activeIdx = signal(0);
  const statusText = signal("");
  const trigNode = signal<Node | null>(null);
  const panelNode = signal<Node | null>(null);
  let inputNode: Node | null = null;
  let seq = 0;
  let cancelAutoClose: (() => void) | undefined;
  let cancelDonut1: (() => void) | undefined;
  let cancelDonut2: (() => void) | undefined;
  let cancelDrain: (() => void) | null = null;
  let activeBack: SakugaLayer | null = null;
  let activeFront: SakugaLayer | null = null;

  const cancelTimers = () => {
    cancelAutoClose?.();
    cancelAutoClose = undefined;
    cancelDonut1?.();
    cancelDonut1 = undefined;
    cancelDonut2?.();
    cancelDonut2 = undefined;
    cancelDrain?.();
    cancelDrain = null;
  };

  cleanup(cancelTimers);

  const trigSq = useSquashy({ low: 0.8, wide: 0.28 });
  const panelSq = useSquashy({ low: 0.72, k: 460, d: 17, wide: 0.2 });

  const filtered = computed(() => {
    const q = query().trim().toLowerCase();
    const list = props.items ?? DEFAULT_COMMANDS;
    return q ? list.filter((it) => it.label.toLowerCase().includes(q)) : list;
  });

  effect(() => {
    const node = trigNode();
    if (!node) return;
    return trigSq.bind(node);
  });

  effect(() => {
    const node = panelNode();
    if (!node) return;
    return panelSq.bind(node);
  });

  const closePalette = (quiet = false) => {
    if (!open()) return;
    const n = ++seq;
    cancelTimers();
    const front = activeFront;
    const back = activeBack;
    const panel = panelNode();
    const layoutRect = panel?.rect();
    const c = front ? atInLayer(panel, front) : { x: 0, y: 0, w: 0, h: 0, valid: false };
    if (layoutRect && layoutRect.width > 0 && layoutRect.height > 0) {
      drainSize.set({ w: layoutRect.width, h: layoutRect.height });
    } else if (c.w > 0 && c.h > 0) {
      drainSize.set({ w: c.w, h: c.h });
    }
    panelVisible.set(false);
    open.set(false);
    inputNode = null;
    panelNode.set(null);
    if (!quiet && front && c.valid && c.w > 0 && !isCalm()) {
      puff(c.x, c.y, { size: 12, n: 4, vy: -14, life: 0.5, layer: front });
    }
    const layersToDrain = [front, back].filter((l): l is SakugaLayer => l !== null);
    if (isCalm() || layersToDrain.every((l) => l.live.length === 0)) {
      portalMounted.set(false);
      return;
    }
    cancelDrain = waitSakugaLayersDrain(layersToDrain, 950, () => {
      cancelDrain = null;
      if (n === seq && !panelVisible()) portalMounted.set(false);
    });
  };

  cleanup(
    onBack(() => {
      if (open()) {
        closePalette();
        return true;
      }
      return false;
    }),
  );

  const openPalette = () => {
    ++seq;
    cancelTimers();
    if (activeFront) clearSakugaLayer(activeFront);
    if (activeBack) clearSakugaLayer(activeBack);
    portalMounted.set(true);
    panelVisible.set(true);
    open.set(true);
    query.set("");
    activeIdx.set(0);
    statusText.set("");
    panelSq.squash.to(1, { from: 0.72 });
    panelSq.pop.to(1, { from: 1.15, stiffness: 340, damping: 14 });
    panelSq.tilt.to(0, { from: -3, stiffness: 280, damping: 12 });
  };

  // Consume the ref on first layout so filtering or resizing cannot steal focus again.
  const onInputLayout = () => {
    if (!open() || !inputNode) return;
    const input = inputNode;
    inputNode = null;
    input.focus();
    const cs = at(panelNode());
    if (cs.w > 0) {
      // Global frontLayer allowlist exception: full-screen speed lines (outer ≈ 520px).
      focusLines(cs.x, cs.y, {
        rx: cs.w * 0.56,
        ry: cs.h * 0.6,
        outer: Math.max(cs.w, cs.h) * 1.48,
        n: 56,
        life: 0.38,
        layer: frontLayer,
      });
    }
    const front = activeFront;
    const c = front ? atInLayer(panelNode(), front) : { x: 0, y: 0, w: 0, h: 0, valid: false };
    if (front && c.valid && c.w > 0) {
      puff(c.x - c.w * 0.56, c.y + c.h * 0.08, { size: 9, n: 3, vx: -26, vy: -12, life: 0.42, layer: front });
      puff(c.x + c.w * 0.56, c.y + c.h * 0.08, { size: 9, n: 3, vx: 26, vy: -12, life: 0.42, layer: front });
      sfx("bashi", c.x, c.y - c.h / 2 - 44, { size: 152, rot: -0.07, life: 0.38, layer: front });
    }
    triggerHaptic("medium");
  };

  const highlightRow = (idx: number) => {
    const list = filtered();
    if (list.length === 0) return;
    const clamped = ((idx % list.length) + list.length) % list.length;
    if (clamped === activeIdx()) return;
    activeIdx.set(clamped);
    panelSq.squash.to(1, { from: 0.94 });
    panelSq.tilt.to(0, { from: clamped % 2 === 0 ? 2.2 : -2.2, stiffness: 280, damping: 12 });
    const front = activeFront;
    const back = activeBack;
    const c = front ? atInLayer(panelNode(), front) : { x: 0, y: 0, w: 0, h: 0, valid: false };
    if (front && c.valid && c.w > 0) {
      slashWrap(c.x, c.y, c.w, c.h, { life: 0.38, backLayer: back, frontLayer: front });
      sfx("supa", c.x + c.w * 0.28, c.y - c.h / 2 - 48, {
        size: 146,
        rot: -0.14,
        life: 0.42,
        layer: front,
      });
    }
    triggerHaptic("light");
  };

  const executeItem = (item: SakugaCommandItem) => {
    const n = seq;
    const front = activeFront;
    const back = activeBack;
    const c = front ? atInLayer(panelNode(), front) : { x: 0, y: 0, w: 0, h: 0, valid: false };
    const cb = back ? atInLayer(panelNode(), back) : { x: 0, y: 0, w: 0, h: 0, valid: false };
    panelSq.squash.to(1, { from: 0.76 });
    panelSq.pop.to(1, { from: 1.22, stiffness: 340, damping: 14 });
    statusText.set(`Executed: ${item.label}`);
    if (back && cb.valid && cb.w > 0) {
      inkBurst(cb.x, cb.y, {
        r: cb.w * 0.7,
        spikes: 14,
        life: 0.46,
        doubleLayer: false,
        layer: back,
      });
    }
    if (front && c.valid && c.w > 0) {
      sfx("don", c.x + c.w * 0.36, c.y + c.h * 0.32, {
        size: 146,
        rot: -0.09,
        life: 0.68,
        layer: front,
      });
      cancelDonut1?.();
      cancelDonut2?.();
      cancelDonut1 = later(90, () => {
        cancelDonut1 = undefined;
        if (n !== seq || !open() || !front.connected) return;
        donut(c.x + c.w * 0.42, c.y - c.h / 2 - 34, {
          r: 24,
          vx: 18,
          vy: -26,
          life: 0.85,
          tilt: 0.16,
          layer: front,
        });
        cancelDonut2 = later(60, () => {
          cancelDonut2 = undefined;
          if (n !== seq || !open() || !front.connected) return;
          donut(c.x + c.w * 0.22, c.y - c.h / 2 - 14, {
            r: 14,
            vx: 12,
            vy: -18,
            life: 0.75,
            tilt: 0.12,
            layer: front,
          });
        });
      });
    }
    triggerHaptic("heavy");
    cancelAutoClose?.();
    cancelAutoClose = later(720, () => {
      cancelAutoClose = undefined;
      if (n === seq) closePalette(true);
    });
    props.onExecute?.(item);
  };

  return (
    <View style={[{ alignItems: "center", gap: 6 }, props.style]} testID={props.testID}>
      <View
        ref={trigNode}
        role="button"
        focusable
        accessibilityLabel={props.triggerLabel ?? "Open Command Palette"}
        onPointerDown={() => trigSq.press()}
        onPointerUp={() => trigSq.release()}
        onPointerLeave={() => trigSq.release()}
        onClick={openPalette}
        style={{
          flexDirection: "row",
          alignItems: "center",
          gap: 10,
          paddingTop: 10,
          paddingBottom: 10,
          paddingLeft: 16,
          paddingRight: 14,
          borderWidth: sakugaTokens().borderWidth,
          borderStyle: "solid",
          borderColor: sakugaTokens().ink,
          borderRadius: 13,
          backgroundColor: sakugaTokens().card,
          boxShadow: sakugaTokens().shadow,
          cursor: "pointer",
        }}
      >
        <Text
          value={props.triggerLabel ?? "Command Palette"}
          style={{ fontSize: 14.5, fontWeight: "800", color: sakugaTokens().ink }}
        />
        <View
          style={{
            paddingTop: 2,
            paddingBottom: 2,
            paddingLeft: 6,
            paddingRight: 6,
            borderRadius: 6,
            borderWidth: 2,
            borderStyle: "solid",
            borderColor: sakugaTokens().ink,
            backgroundColor: sakugaTokens().soft,
          }}
        >
          <Text value="⌘K" style={{ fontSize: 11, fontWeight: "900", color: sakugaTokens().ink }} />
        </View>
      </View>

      <SakugaPortal when={portalMounted()}>
        {() => {
          const { back, front } = useSakugaLayers();
          activeBack = back;
          activeFront = front;
          cleanup(() => {
            if (activeBack === back) activeBack = null;
            if (activeFront === front) activeFront = null;
          });
          return (
            <View
              pointerEvents={panelVisible() ? "auto" : "none"}
              onClick={panelVisible() ? () => closePalette() : undefined}
              style={{
                position: "absolute",
                top: 0,
                right: 0,
                bottom: 0,
                left: 0,
                backgroundColor: panelVisible() ? "rgba(29, 26, 74, 0.24)" : "transparent",
                alignItems: "center",
                justifyContent: "center",
              }}
            >
              <SakugaLayerHost back={back} front={front} pad={PANEL_PAD}>
                <If
                  when={panelVisible()}
                  else={<View pointerEvents="none" style={{ width: drainSize().w, height: drainSize().h }} />}
                >
                  <View
                    ref={panelNode}
                    role="dialog"
                    onClick={(e) => e.stopPropagation()}
                    onKeyDown={(e) => {
                      if (e.key === "Escape") {
                        e.preventDefault();
                        closePalette();
                      } else if (e.key === "ArrowDown") {
                        e.preventDefault();
                        highlightRow(activeIdx() + 1);
                      } else if (e.key === "ArrowUp") {
                        e.preventDefault();
                        highlightRow(activeIdx() - 1);
                      } else if (e.key === "Enter") {
                        e.preventDefault();
                        const item = filtered()[activeIdx()];
                        if (item) executeItem(item);
                      }
                    }}
                    style={{
                      width: 340,
                      borderWidth: sakugaTokens().borderWidth,
                      borderStyle: "solid",
                      borderColor: sakugaTokens().ink,
                      borderRadius: 16,
                      backgroundColor: sakugaTokens().card,
                      boxShadow: sakugaTokens().shadow,
                      overflow: "hidden",
                    }}
                  >
                    <View
                      style={{
                        paddingTop: 12,
                        paddingBottom: 12,
                        paddingLeft: 14,
                        paddingRight: 14,
                        borderBottomWidth: 2.4,
                        borderStyle: "solid",
                        borderColor: sakugaTokens().ink,
                      }}
                    >
                      <Input
                        ref={(node) => {
                          inputNode = node;
                        }}
                        onLayout={onInputLayout}
                        value={query()}
                        placeholder="Type a command..."
                        onChange={(v) => {
                          query.set(v);
                          activeIdx.set(0);
                        }}
                        onSubmit={() => {
                          const item = filtered()[activeIdx()];
                          if (item) executeItem(item);
                        }}
                        style={{
                          fontSize: 15,
                          fontWeight: "700",
                          color: sakugaTokens().ink,
                        }}
                      />
                    </View>

                    <View style={{ padding: 8, gap: 4 }}>
                      <Each of={filtered()} key={(it) => it.id}>
                        {(item, idx) => {
                          const selected = () => idx() === activeIdx();
                          return (
                            <View
                              role="button"
                              focusable
                              onPointerEnter={() => highlightRow(idx())}
                              onClick={() => executeItem(item())}
                              style={{
                                flexDirection: "row",
                                alignItems: "center",
                                justifyContent: "space-between",
                                paddingTop: 10,
                                paddingBottom: 10,
                                paddingLeft: 12,
                                paddingRight: 12,
                                borderRadius: 10,
                                backgroundColor: selected()
                                  ? sakugaTokens().ink
                                  : "transparent",
                                cursor: "pointer",
                              }}
                            >
                              <Text
                                value={item().label}
                                style={{
                                  fontSize: 14,
                                  fontWeight: "700",
                                  color: selected()
                                    ? sakugaTokens().card
                                    : sakugaTokens().ink,
                                }}
                              />
                              <If when={Boolean(item().shortcut)}>
                                <Text
                                  value={item().shortcut ?? ""}
                                  style={{
                                    fontSize: 12,
                                    fontWeight: "800",
                                    color: selected()
                                      ? sakugaTokens().acc
                                      : sakugaTokens().dim,
                                  }}
                                />
                              </If>
                            </View>
                          );
                        }}
                      </Each>
                    </View>

                    <If when={statusText().length > 0}>
                      <View
                        style={{
                          paddingTop: 8,
                          paddingBottom: 8,
                          paddingLeft: 14,
                          paddingRight: 14,
                          backgroundColor: sakugaTokens().soft,
                          borderTopWidth: 2,
                          borderStyle: "solid",
                          borderColor: sakugaTokens().ink,
                        }}
                      >
                        <Text
                          value={statusText()}
                          style={{ fontSize: 12.5, fontWeight: "800", color: sakugaTokens().ink }}
                        />
                      </View>
                    </If>
                  </View>
                </If>
              </SakugaLayerHost>
            </View>
          );
        }}
      </SakugaPortal>
    </View>
  );
}
