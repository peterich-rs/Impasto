import {
  type Child,
  type Node,
  Text,
  View,
  bindMotion,
  cleanup,
  effect,
  multiply,
  signal,
  untracked,
  type StyleProp,
  type ViewStyle,
} from "impasto";
import {
  SakugaBackLayer,
  Spring,
  afterimageDash,
  at,
  brakeDust,
  createSakugaSpring,
  kira,
  later,
  puff,
  sakugaTokens,
  sfx,
  triggerHaptic,
  useSakugaBackLayer,
  useSakugaFrame,
  yutaponCubes,
} from "../core/index.ts";

export interface SakugaSegmentOption {
  value: string;
  label: string;
}

export interface SakugaSegmentedProps {
  options?: readonly SakugaSegmentOption[];
  value?: string;
  defaultValue?: string;
  onChange?: (value: string) => void;
  testID?: string;
  style?: StyleProp<ViewStyle>;
}

const DEFAULT_SEGMENTS: readonly SakugaSegmentOption[] = [
  { value: "day", label: "Day" },
  { value: "week", label: "Week" },
  { value: "month", label: "Month" },
];

const DEG_TO_RAD = Math.PI / 180;

export function SakugaSegmented(props: SakugaSegmentedProps): Child {
  const options = () => props.options ?? DEFAULT_SEGMENTS;
  const internal = signal(
    untracked(() => props.defaultValue ?? props.value ?? options()[0]?.value ?? "day"),
  );
  const current = () => (props.value !== undefined ? props.value : internal());

  const barNode = signal<Node | null>(null);
  const pillNode = signal<Node | null>(null);
  const itemNodes = new Map<string, Node>();
  const back = useSakugaBackLayer();

  const pillW = signal(64);

  const tx = createSakugaSpring(4, 360, 18);
  const ty = createSakugaSpring(0, 380, 14);
  const sx = createSakugaSpring(1, 460, 14);
  const sy = createSakugaSpring(1, 460, 14);
  const rot = createSakugaSpring(0, 320, 12);
  const rotRad = multiply(rot.value, DEG_TO_RAD);
  cleanup(() => rotRad.dispose());

  // Layout width spring runs only during width-changing segment hops.
  const tw = new Spring(64, 360, 18);
  const initialized = signal(false);
  let seq = 0;

  effect(() => {
    const node = pillNode();
    if (!node) return;
    return bindMotion(node, {
      translateX: tx.value,
      translateY: ty.value,
      scaleX: sx.value,
      scaleY: sy.value,
      rotate: rotRad,
    });
  });

  const measureItem = (val: string) => {
    const bar = barNode()?.sceneRect();
    const it = itemNodes.get(val)?.sceneRect();
    if (!bar || !it) return null;
    return { x: it.x - bar.x, w: it.width };
  };

  const syncInitialPill = () => {
    if (initialized()) return;
    const m = measureItem(current());
    if (m) {
      initialized.set(true);
      tx.snap(m.x);
      tw.snap(m.w);
      pillW.set(m.w);
    }
  };

  const wakeWidth = useSakugaFrame((dt) => {
    syncInitialPill();
    const w = tw.step(dt);
    if (tw.isSettled(0.2, 0.5)) {
      tw.snap(tw.to);
      pillW.set(tw.to);
      return false;
    }
    if (Math.abs(w - pillW()) > 0.2) pillW.set(w);
    return true;
  });

  const select = (nextVal: string) => {
    const prevVal = current();
    if (nextVal === prevVal) return;
    syncInitialPill();
    const n = ++seq;
    const fromRect = at(itemNodes.get(prevVal));
    const toRect = at(itemNodes.get(nextVal));
    const mFrom = measureItem(prevVal);
    const mTo = measureItem(nextVal);
    const dir = toRect.x >= fromRect.x ? 1 : -1;

    internal.set(nextVal);
    props.onChange?.(nextVal);
    triggerHaptic("light");

    // Beat 2: Aerodynamic bullet launch + twin heel puffs + シュンッ!
    sx.to(1, { from: 1.24 });
    sy.to(1, { from: 0.78 });
    const heelX = fromRect.x - dir * (fromRect.w * 0.4);
    puff(heelX, fromRect.y - 14, { size: 9, n: 3, vx: -dir * 38, vy: -14, life: 0.11 });
    puff(heelX, fromRect.y + 14, { size: 9, n: 3, vx: -dir * 38, vy: 14, life: 0.11 });
    sfx("shun", fromRect.x + dir * 20, fromRect.y - 54, {
      size: 108,
      rot: -0.1 * dir,
      life: 0.095,
    });

    // Beat 3: Shunpo dash across 3 flat lavender afterimages + speed wedges
    later(72, () => {
      if (n !== seq) return;
      if (mTo) {
        tx.to(mTo.x);
        tw.to = mTo.w;
        if (!tw.isSettled(0.2, 0.5)) wakeWidth();
      }
      afterimageDash(fromRect.x, toRect.x, fromRect.y, {
        w: Math.max(mFrom?.w ?? 64, mTo?.w ?? 64),
        h: 36,
        r: 18,
        steps: 3,
        life: 0.14,
        layer: back,
      });
    });

    // Beat 4: Heel-dig skid brake tilt + brakeDust + mini cubes + キュッ!
    later(172, () => {
      if (n !== seq) return;
      rot.to(0, { from: -dir * 24 });
      ty.to(0, { from: -6 });
      sx.to(1, { from: 0.86 });
      sy.to(1, { from: 1.18 });
      const heelBrakeX = toRect.x - dir * (toRect.w * 0.26);
      const toeX = toRect.x + dir * (toRect.w * 0.35);
      brakeDust(heelBrakeX, toRect.y + 7, { dir, scale: 1.24, life: 0.26 });
      yutaponCubes(toeX + dir * 12, toRect.y, {
        n: 3,
        speed: 155,
        size: 9.8,
        life: 0.24,
        grav: 210,
        spread: 24,
        dir: dir > 0 ? -0.45 : -2.69,
        arc: 0.9,
      });
      sfx("kyu", toRect.x + dir * 8, toRect.y - 60, {
        size: 106,
        rot: 0.08 * dir,
        life: 0.24,
      });
      triggerHaptic("medium");
    });

    later(375, () => {
      if (n !== seq) return;
      kira(toRect.x + toRect.w * 0.38, toRect.y - 16, { r: 16, life: 0.76 });
      later(55, () => kira(toRect.x + toRect.w * 0.54, toRect.y - 28, { r: 9.5, life: 0.62 }));
    });
  };

  return (
    <SakugaBackLayer layer={back} style={props.style}>
      <View
        ref={barNode}
        role="tablist"
        testID={props.testID}
        onLayout={initialized() ? undefined : syncInitialPill}
        style={{
          position: "relative",
          flexDirection: "row",
          padding: 4,
          borderWidth: sakugaTokens().borderWidth,
          borderStyle: "solid",
          borderColor: sakugaTokens().ink,
          borderRadius: 16,
          backgroundColor: sakugaTokens().card,
          boxShadow: sakugaTokens().shadow,
        }}
      >
        {/* Active sliding capsule */}
        <View
          ref={pillNode}
          pointerEvents="none"
          style={{
            position: "absolute",
            top: 4,
            bottom: 4,
            left: 0,
            width: pillW(),
            borderRadius: 11,
            backgroundColor: sakugaTokens().ink,
          }}
        />

        <Each of={options()} key={(o) => o.value}>
          {(opt) => {
            const val = opt().value;
            const active = () => current() === val;
            return (
              <View
                ref={(node) => itemNodes.set(val, node)}
                role="tab"
                focusable
                accessibilityLabel={opt().label}
                accessibilityValue={active() ? "selected" : "unselected"}
                onClick={() => select(val)}
                style={{
                  paddingTop: 8,
                  paddingBottom: 8,
                  paddingLeft: 16,
                  paddingRight: 16,
                  cursor: "pointer",
                }}
              >
                <Text
                  value={opt().label}
                  style={{
                    fontSize: 14,
                    fontWeight: "800",
                    color: active() ? sakugaTokens().card : sakugaTokens().ink,
                  }}
                />
              </View>
            );
          }}
        </Each>
      </View>
    </SakugaBackLayer>
  );
}
