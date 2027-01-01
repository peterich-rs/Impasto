import {
  type AnimationHandle,
  type Child,
  type Node,
  Overlay,
  Text,
  View,
  cleanup,
  effect,
  signal,
  untracked,
  type StyleProp,
  type ViewStyle,
} from "impasto";
import { bindMotion, motionValue, play, spring, stagger } from "impasto/motion";
import {
  SakugaIcon,
  SakugaLayerHost,
  SakugaLocalCanvas,
  atInLayer,
  clearSakugaLayer,
  createLayerAnchor,
  donut,
  hollow,
  isCalm,
  later,
  puff,
  sakugaTokens,
  seamSlash,
  sfx,
  shards,
  ticks,
  triggerHaptic,
  tune,
  useSakugaFrontLayer,
  useSquashy,
  waitSakugaLayersDrain,
  type SakugaLayer,
} from "../core/index.ts";

export interface SakugaSelectOption {
  value: string;
  label: string;
}

export interface SakugaSelectProps {
  options?: readonly SakugaSelectOption[];
  value?: string;
  defaultValue?: string;
  placeholder?: string;
  onChange?: (value: string) => void;
  testID?: string;
  style?: StyleProp<ViewStyle>;
}

const DEFAULT_OPTIONS: readonly SakugaSelectOption[] = [
  { value: "on-ones", label: "On Ones (24fps)" },
  { value: "on-twos", label: "On Twos (12fps)" },
  { value: "on-threes", label: "On Threes (8fps)" },
  { value: "smear", label: "Impact Smear" },
];

const TRIG_PAD = { top: 150, right: 180, bottom: 200, left: 180 } as const;
const MENU_PAD = { top: 170, right: 180, bottom: 180, left: 180 } as const;

export function SakugaSelect(props: SakugaSelectProps): Child {
  const options = () => props.options ?? DEFAULT_OPTIONS;
  const internal = signal(
    untracked(() => props.defaultValue ?? props.value ?? options()[0]?.value ?? ""),
  );
  const current = () => (props.value !== undefined ? props.value : internal());
  const open = signal(false);
  const menuVisible = signal(false);
  const menuMounted = signal(false);

  const trigNode = signal<Node | null>(null);
  const menuNode = signal<Node | null>(null);
  const rowNodes = new Map<string, Node>();
  const trigFront = useSakugaFrontLayer();
  let activeMenuFront: SakugaLayer | null = null;
  const sq = useSquashy({ low: 0.84, wide: 0.24 });

  const initialCount = untracked(() => options().length);
  const rowMotions = Array.from({ length: initialCount }, () => {
    const progress = motionValue(0);
    const ty = progress.interpolate({
      inputRange: [0, 1],
      outputRange: [-14, 0],
      extrapolate: "extend",
    });
    const sc = progress.interpolate({
      inputRange: [0, 1],
      outputRange: [0.84, 1],
      extrapolate: "extend",
    });
    return { progress, ty, sc };
  });

  let staggerHandle: AnimationHandle | null = null;
  let seq = 0;
  let cancelOpen: (() => void) | null = null;
  let cancelOpenFx: (() => void) | null = null;
  let cancelPickClose: (() => void) | null = null;
  let cancelDrain: (() => void) | null = null;

  const cancelTimers = () => {
    cancelOpen?.();
    cancelOpen = null;
    cancelOpenFx?.();
    cancelOpenFx = null;
    cancelPickClose?.();
    cancelPickClose = null;
    cancelDrain?.();
    cancelDrain = null;
  };

  effect(() => {
    const node = trigNode();
    if (!node) return;
    return sq.bind(node);
  });

  cleanup(() => {
    cancelTimers();
    staggerHandle?.stop();
    staggerHandle = null;
    for (const r of rowMotions) {
      r.ty.dispose();
      r.sc.dispose();
      r.progress.dispose();
    }
  });

  const openMenu = () => {
    const n = ++seq;
    const wasDraining = cancelDrain !== null;
    cancelTimers();
    if (wasDraining && activeMenuFront) {
      clearSakugaLayer(activeMenuFront);
      menuMounted.set(false);
    }
    open.set(true);
    const c = atInLayer(trigNode(), trigFront);
    sq.squash.to(1, { from: 0.85 });
    if (c.valid) {
      seamSlash(c.x, c.y + c.h / 2, c.w, { life: 0.135, layer: trigFront });
      shards(c.x - c.w * 0.42, c.y + c.h / 2 + 24, {
        n: 4,
        speed: 145,
        size: 5.2,
        dir: -2.4,
        arc: 1.3,
        life: 0.16,
        layer: trigFront,
      });
      shards(c.x + c.w * 0.48, c.y + c.h / 2 - 4, {
        n: 4,
        speed: 155,
        size: 5.2,
        dir: -0.5,
        arc: 1.3,
        life: 0.16,
        layer: trigFront,
      });
      sfx("shupa", c.x + c.w * 0.2, c.y + c.h / 2 + 54, {
        size: 114,
        rot: -0.14,
        life: 0.135,
        layer: trigFront,
      });
    }
    triggerHaptic("medium");

    cancelOpen = later(140, () => {
      cancelOpen = null;
      if (n !== seq) return;
      staggerHandle?.stop();
      for (const r of rowMotions) {
        r.progress.set(isCalm() ? 1 : 0);
      }
      menuMounted.set(true);
      menuVisible.set(true);
      cancelOpenFx = later(20, () => {
        cancelOpenFx = null;
        if (n !== seq) return;
        const menuLayer = activeMenuFront;
        const mc = menuLayer ? atInLayer(menuNode(), menuLayer) : { x: 0, y: 0, w: 0, h: 0, valid: false };
        if (menuLayer && mc.valid && mc.w > 0) {
          puff(mc.x - mc.w / 2 - 18, mc.y - mc.h / 2 - 10, {
            size: 10,
            n: 4,
            vx: -18,
            vy: -14,
            life: 0.34,
            layer: menuLayer,
          });
          puff(mc.x + mc.w / 2 + 16, mc.y - mc.h / 2 - 10, {
            size: 8.5,
            n: 3,
            vx: 18,
            vy: -14,
            life: 0.34,
            layer: menuLayer,
          });
          sfx("patapata", mc.x + mc.w / 2 + 54, mc.y + 4, {
            size: 98,
            rot: 0.08,
            life: 0.34,
            ...hollow(),
            layer: menuLayer,
          });
        }
        if (!isCalm() && rowMotions.length > 0) {
          const scale = Math.min(3, Math.max(0.25, tune.stiffness > 0 ? tune.stiffness : 1));
          const k = 380 * scale;
          const d = 17 * Math.sqrt(scale);
          staggerHandle = play(
            stagger(
              42,
              rowMotions.map((r) => spring(r.progress, [0, 1], { stiffness: k, damping: d })),
            ),
          );
        }
      });
    });
  };

  const closeMenu = (withClap = false) => {
    if (!open() && !menuVisible()) return;
    const n = ++seq;
    cancelTimers();
    staggerHandle?.stop();
    staggerHandle = null;
    const menuLayer = activeMenuFront;
    open.set(false);
    menuVisible.set(false);
    if (withClap) {
      const tc = atInLayer(trigNode(), trigFront);
      if (tc.valid) {
        donut(tc.x, tc.y + tc.h / 2 + 18, { r: 34, vx: 0, vy: 12, tilt: 0, life: 0.65, layer: trigFront });
        sfx("pachin", tc.x + 12, tc.y + tc.h / 2 + 54, { size: 112, rot: -0.06, life: 0.78, layer: trigFront });
      }
      triggerHaptic("light");
    }
    if (!menuLayer) {
      menuMounted.set(false);
      return;
    }
    cancelDrain = waitSakugaLayersDrain([menuLayer], 450, () => {
      cancelDrain = null;
      if (n === seq && !menuVisible()) menuMounted.set(false);
    });
  };

  const pickOption = (opt: SakugaSelectOption) => {
    const n = ++seq;
    cancelPickClose?.();
    cancelPickClose = null;
    internal.set(opt.value);
    props.onChange?.(opt.value);
    const menuLayer = activeMenuFront;
    if (menuLayer) {
      const anchor = createLayerAnchor(menuLayer);
      const rb = anchor.point(rowNodes.get(opt.value));
      const b = anchor.point(menuNode());
      if (rb.valid && rb.w > 0) {
        ticks(rb.x + rb.w / 2 + 10, rb.y, { dir: 0, n: 3, r: 4, len: 15, fan: 0.48, life: 0.42, layer: menuLayer });
      }
      if (b.valid && b.w > 0) {
        puff(b.x - b.w / 2 - 10, b.y + b.h / 2 + 4, { size: 11, n: 4, vx: -20, vy: 8, life: 0.36, layer: menuLayer });
        puff(b.x + b.w / 2 + 10, b.y + b.h / 2 + 4, { size: 11, n: 4, vx: 20, vy: 8, life: 0.36, layer: menuLayer });
      }
    }
    cancelPickClose = later(190, () => {
      cancelPickClose = null;
      if (n === seq) closeMenu(true);
    });
  };

  const activeLabel = () =>
    options().find((o) => o.value === current())?.label ??
    props.placeholder ??
    "Select option";

  return (
    <View style={[{ position: "relative" }, props.style]} testID={props.testID}>
      <View
        ref={trigNode}
        role="combobox"
        focusable
        accessibilityLabel={activeLabel()}
        onPointerDown={() => sq.press()}
        onPointerUp={() => sq.release()}
        onPointerLeave={() => sq.release()}
        onClick={() => (open() ? closeMenu(true) : openMenu())}
        style={{
          width: 214,
          flexDirection: "row",
          alignItems: "center",
          justifyContent: "space-between",
          paddingTop: 11,
          paddingBottom: 11,
          paddingLeft: 14,
          paddingRight: 12,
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
          value={activeLabel()}
          style={{ fontSize: 14, fontWeight: "800", color: sakugaTokens().ink }}
        />
        <View style={{ transform: open() ? "rotate(180deg)" : "none" }}>
          <SakugaIcon name="chevronDown" size={16} color={sakugaTokens().ink} strokeWidth={2.8} />
        </View>
      </View>

      <If when={menuMounted()}>
        {() => {
          const menuFront = useSakugaFrontLayer();
          activeMenuFront = menuFront;
          cleanup(() => {
            if (activeMenuFront === menuFront) activeMenuFront = null;
          });
          return (
            <Overlay
              anchor={trigNode()}
              placement="bottom-start"
              pointerEvents={menuVisible() ? undefined : "none"}
              onPressOutside={menuVisible() ? () => closeMenu(true) : undefined}
              onCancel={menuVisible() ? () => closeMenu(true) : undefined}
            >
              <SakugaLayerHost front={menuFront} pad={MENU_PAD}>
                <View
                  ref={menuNode}
                  role={menuVisible() ? "listbox" : undefined}
                  pointerEvents={menuVisible() ? undefined : "none"}
                  style={{
                    width: 214,
                    marginTop: 8,
                    padding: 6,
                    gap: 4,
                    borderWidth: sakugaTokens().borderWidth,
                    borderStyle: "solid",
                    borderColor: sakugaTokens().ink,
                    borderRadius: 14,
                    backgroundColor: sakugaTokens().card,
                    boxShadow: sakugaTokens().shadow,
                    visibility: menuVisible() ? "visible" : "hidden",
                  }}
                >
                  <If when={menuVisible()}>
                    <Each of={options()} key={(o) => o.value}>
                      {(opt, idx) => {
                        const selected = () => current() === opt().value;
                        return (
                          <View
                            ref={(node) => {
                              const value = opt().value;
                              rowNodes.set(value, node);
                              cleanup(() => {
                                if (rowNodes.get(value) === node) rowNodes.delete(value);
                              });
                              const m = rowMotions[idx()];
                              if (m) {
                                const off = bindMotion(node, { translateY: m.ty, scale: m.sc });
                                cleanup(off);
                              }
                            }}
                            role="option"
                            accessibilityLabel={opt().label}
                            focusable
                            onClick={() => pickOption(opt())}
                            hoverStyle={{ backgroundColor: sakugaTokens().hoverBg }}
                            style={{
                              flexDirection: "row",
                              alignItems: "center",
                              justifyContent: "space-between",
                              paddingTop: 9,
                              paddingBottom: 9,
                              paddingLeft: 10,
                              paddingRight: 10,
                              borderRadius: 9,
                              backgroundColor: selected() ? sakugaTokens().soft : "transparent",
                              cursor: "pointer",
                            }}
                          >
                            <Text
                              value={opt().label}
                              style={{
                                fontSize: 13.5,
                                fontWeight: selected() ? "800" : "600",
                                color: sakugaTokens().ink,
                              }}
                            />
                            <If when={selected()}>
                              <SakugaIcon name="check" size={14} color={sakugaTokens().acc} strokeWidth={3.4} />
                            </If>
                          </View>
                        );
                      }}
                    </Each>
                  </If>
                </View>
              </SakugaLayerHost>
            </Overlay>
          );
        }}
      </If>

      <SakugaLocalCanvas layer={trigFront} pad={TRIG_PAD} />
    </View>
  );
}
