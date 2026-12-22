import {
  type Child,
  type Node,
  Overlay,
  Text,
  View,
  cleanup,
  effect,
  signal,
  type StyleProp,
  type ViewStyle,
} from "impasto";
import {
  SakugaLayerHost,
  atInLayer,
  clearSakugaLayer,
  createLayerAnchor,
  kira,
  laterSynced,
  puff,
  sakugaTokens,
  scrollRollShut,
  scrollUnfurl,
  sfx,
  skClip,
  triggerHaptic,
  useSakugaFrontLayer,
  useSakugaLayers,
  useSquashy,
  waitSakugaLayersDrain,
  type SakugaLayer,
} from "../core/index.ts";

export interface SakugaPopoverAction {
  id: string;
  label: string;
}

export interface SakugaPopoverProps {
  label?: string;
  actions?: readonly SakugaPopoverAction[];
  onAction?: (action: SakugaPopoverAction) => void;
  onToggle?: (open: boolean) => void;
  testID?: string;
  style?: StyleProp<ViewStyle>;
}

const DEFAULT_ACTIONS: readonly SakugaPopoverAction[] = [
  { id: "dup", label: "Duplicate cut" },
  { id: "export", label: "Export frames" },
  { id: "delete", label: "Delete layer" },
];

const TRIG_PAD = { top: 160, right: 190, bottom: 170, left: 190 } as const;
const MENU_PAD = { top: 180, right: 190, bottom: 200, left: 190 } as const;

export function SakugaPopover(props: SakugaPopoverProps): Child {
  const open = signal(false);
  const mounted = signal(false);
  const progress = signal(0);
  const trigNode = signal<Node | null>(null);
  const popNode = signal<Node | null>(null);
  const { back, front: trigFront } = useSakugaLayers();
  let activeMenuFront: SakugaLayer | null = null;

  const trigSq = useSquashy({ k: 520, d: 16, wide: 0.22 });
  let seq = 0;
  let cancelOpen: (() => void) | null = null;
  let cancelOpenSfx: (() => void) | null = null;
  let cancelCloseSfx: (() => void) | null = null;
  let cancelDrain: (() => void) | null = null;

  const cancelTimers = () => {
    cancelOpen?.();
    cancelOpen = null;
    cancelOpenSfx?.();
    cancelOpenSfx = null;
    cancelCloseSfx?.();
    cancelCloseSfx = null;
    cancelDrain?.();
    cancelDrain = null;
  };

  cleanup(cancelTimers);

  effect(() => {
    const node = trigNode();
    if (!node) return;
    return trigSq.bind(node);
  });

  const openScroll = () => {
    const n = ++seq;
    const wasDraining = cancelDrain !== null;
    cancelTimers();
    if (wasDraining && activeMenuFront) {
      clearSakugaLayer(activeMenuFront);
    }
    open.set(true);
    mounted.set(true);
    progress.set(0);
    trigSq.squash.to(1, { from: 0.84 });
    props.onToggle?.(true);

    const t = atInLayer(trigNode(), trigFront);
    if (t.valid) {
      puff(t.x - 56, t.y + 38, { size: 13, n: 4, vx: -62, vy: 8, life: 0.18, layer: trigFront });
      puff(t.x + 56, t.y + 38, { size: 13, n: 4, vx: 62, vy: 8, life: 0.18, layer: trigFront });
      sfx("pon", t.x + 98, t.y - 16, { size: 74, rot: -0.1, life: 0.11, layer: trigFront });
    }
    triggerHaptic("light");

    cancelOpen = laterSynced(24, () => {
      cancelOpen = null;
      if (n !== seq) return;
      const menuLayer = activeMenuFront;
      if (!menuLayer) {
        progress.set(1);
        return;
      }
      const anchor = createLayerAnchor(menuLayer);
      const pr = anchor.point(popNode());
      const tm = anchor.point(trigNode());
      if (!pr.valid && !tm.valid) {
        progress.set(1);
        return;
      }
      const pw = pr.w > 0 ? pr.w : 168;
      const ph = pr.h > 0 ? pr.h : 128;
      const px = pr.valid && pr.w > 0 ? pr.x : tm.x;
      const topY = pr.valid && pr.w > 0 ? pr.y - pr.h / 2 : tm.y + tm.h / 2 + 10;

      scrollUnfurl(px, topY, pw, ph, {
        life: 0.34,
        startP: 0,
        layer: menuLayer,
        isAlive: () => n === seq,
        onStep: (p) => progress.set(p),
        onDone: () => {
          progress.set(1);
          const tr = atInLayer(popNode(), menuLayer, 1, 0);
          const bl = atInLayer(popNode(), menuLayer, 0, 1);
          if (tr.valid && tr.w > 0) {
            kira(tr.x + 8, tr.y - 10, { r: 14, life: 0.3, layer: menuLayer });
            kira(bl.x - 10, bl.y + 6, { r: 11, life: 0.28, layer: menuLayer });
          }
        },
      });
      cancelOpenSfx = laterSynced(125, () => {
        cancelOpenSfx = null;
        if (n !== seq) return;
        sfx("shururu", px, topY + ph + 36, { size: 96, rot: -0.06, life: 0.24, layer: menuLayer });
      });
    });
  };

  const closeScroll = () => {
    if (!open()) return;
    const n = ++seq;
    cancelTimers();
    open.set(false);
    props.onToggle?.(false);
    const menuLayer = activeMenuFront;
    if (!menuLayer) {
      mounted.set(false);
      progress.set(0);
      triggerHaptic("light");
      return;
    }
    const anchor = createLayerAnchor(menuLayer);
    const pr = anchor.point(popNode());
    const t = anchor.point(trigNode());
    const pw = pr.w > 0 ? pr.w : 168;
    const ph = pr.h > 0 ? pr.h : 128;
    const px = pr.valid && pr.w > 0 ? pr.x : t.x;
    const topY = pr.valid && pr.w > 0 ? pr.y - pr.h / 2 : t.y + t.h / 2 + 10;

    scrollRollShut(px, topY, pw, ph, {
      life: 0.4,
      startP: progress(),
      layer: menuLayer,
      isAlive: () => n === seq,
      onStep: (p) => progress.set(p),
      onDone: () => {
        if (n !== seq) return;
        cancelDrain = waitSakugaLayersDrain([menuLayer], 100, () => {
          cancelDrain = null;
          if (n !== seq || open()) return;
          mounted.set(false);
          progress.set(0);
        });
      },
    });
    cancelCloseSfx = laterSynced(150, () => {
      cancelCloseSfx = null;
      if (n !== seq) return;
      sfx("shu", px, topY + 102, { size: 96, rot: -0.07, life: 0.24, layer: menuLayer });
    });
    triggerHaptic("light");
  };

  const clipPathStr = () => {
    const p = progress();
    if (p >= 0.999) return "none" as const;
    const botPct = ((1 - p) * 100).toFixed(2);
    return `inset(0px -14px ${botPct}% -14px)` as const;
  };

  return (
    <SakugaLayerHost back={back} front={trigFront} pad={TRIG_PAD} style={props.style}>
      <View testID={props.testID}>
        <View
          ref={trigNode}
          role="button"
          focusable
          accessibilityLabel={props.label ?? "Actions"}
          onClick={() => (open() ? closeScroll() : openScroll())}
          style={{
            paddingTop: 10,
            paddingBottom: 10,
            paddingLeft: 18,
            paddingRight: 18,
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
            value={props.label ?? "Actions ▾"}
            style={{ fontSize: 14.5, fontWeight: "800", color: sakugaTokens().ink }}
          />
        </View>

        <If when={mounted()}>
          {() => {
            const menuFront = useSakugaFrontLayer();
            activeMenuFront = menuFront;
            cleanup(() => {
              if (activeMenuFront === menuFront) activeMenuFront = null;
            });
            return (
              <Overlay
                anchor={trigNode()}
                placement="bottom"
                pointerEvents={open() ? undefined : "none"}
                onPressOutside={open() ? closeScroll : undefined}
                onCancel={open() ? closeScroll : undefined}
              >
                <SakugaLayerHost front={menuFront} pad={MENU_PAD}>
                  <View
                    ref={popNode}
                    role={open() ? "menu" : undefined}
                    pointerEvents={open() ? undefined : "none"}
                    style={{
                      width: 168,
                      marginTop: 10,
                      padding: 6,
                      gap: 4,
                      borderWidth: sakugaTokens().borderWidth,
                      borderStyle: "solid",
                      borderColor: sakugaTokens().ink,
                      borderRadius: 14,
                      backgroundColor: sakugaTokens().card,
                      boxShadow: sakugaTokens().shadow,
                      clipPath: skClip(clipPathStr()),
                    }}
                  >
                    <Each of={props.actions ?? DEFAULT_ACTIONS} key={(a) => a.id}>
                      {(action) => (
                        <View
                          role="menuitem"
                          accessibilityLabel={action().label}
                          focusable
                          onClick={() => {
                            props.onAction?.(action());
                            closeScroll();
                          }}
                          hoverStyle={{ backgroundColor: sakugaTokens().hoverBg }}
                          style={{
                            paddingTop: 9,
                            paddingBottom: 9,
                            paddingLeft: 10,
                            paddingRight: 10,
                            borderRadius: 9,
                            cursor: "pointer",
                          }}
                        >
                          <Text
                            value={action().label}
                            style={{
                              fontSize: 13.5,
                              fontWeight: "700",
                              color: sakugaTokens().ink,
                            }}
                          />
                        </View>
                      )}
                    </Each>
                  </View>
                </SakugaLayerHost>
              </Overlay>
            );
          }}
        </If>
      </View>
    </SakugaLayerHost>
  );
}
