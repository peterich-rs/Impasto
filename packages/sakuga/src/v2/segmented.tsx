import {
  type Child,
  type Node,
  Text,
  View,
  cleanup,
  effect,
  signal,
  untracked,
  type StyleProp,
  type ViewStyle,
} from "impasto";
import { bindMotion, mul } from "impasto/motion";
import {
  SakugaLayerHost,
  type SakugaPad,
  afterimageDash,
  brakeDust,
  createLayerAnchor,
  createSakugaSpring,
  isCalm,
  kira,
  later,
  puff,
  sakugaTokens,
  sfx,
  triggerHaptic,
  useSakugaLayers,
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
const SEGMENTED_PAD: SakugaPad = { top: 180, right: 190, bottom: 220, left: 190 };

export function SakugaSegmented(props: SakugaSegmentedProps): Child {
  const options = () => props.options ?? DEFAULT_SEGMENTS;
  const internal = signal(
    untracked(() => props.defaultValue ?? props.value ?? options()[0]?.value ?? "day"),
  );
  const current = () => (props.value !== undefined ? props.value : internal());

  const barNode = signal<Node | null>(null);
  const pillWrapNode = signal<Node | null>(null);
  const pillBodyNode = signal<Node | null>(null);
  const itemNodes = new Map<string, Node>();
  const { back, front } = useSakugaLayers();

  const pillBaseW = signal(68);

  const tx = createSakugaSpring(4, 360, 18);
  const ty = createSakugaSpring(0, 380, 14);
  const sx = createSakugaSpring(1, 460, 14);
  const sy = createSakugaSpring(1, 460, 14);
  const rot = createSakugaSpring(0, 320, 12);
  const wScale = createSakugaSpring(1, 360, 18);
  const rotRad = mul(rot.value, DEG_TO_RAD);

  const initialized = signal(false);
  let seq = 0;
  let pendingCancels: Array<() => void> = [];

  const cancelPending = () => {
    for (const cancel of pendingCancels) cancel();
    pendingCancels = [];
  };

  const schedule = (ms: number, fn: () => void) => {
    let cancel = () => {};
    cancel = later(ms, () => {
      const idx = pendingCancels.indexOf(cancel);
      if (idx !== -1) pendingCancels.splice(idx, 1);
      fn();
    });
    pendingCancels.push(cancel);
    return cancel;
  };

  cleanup(() => {
    cancelPending();
    rotRad.dispose();
  });

  effect(() => {
    const node = pillWrapNode();
    if (!node) return;
    return bindMotion(node, {
      translateX: tx.value,
      translateY: ty.value,
      scaleX: sx.value,
      scaleY: sy.value,
      rotate: rotRad,
    });
  });

  effect(() => {
    const node = pillBodyNode();
    if (!node) return;
    return bindMotion(node, { scaleX: wScale.value });
  });

  const measureItem = (val: string) => {
    const bar = barNode()?.sceneRect();
    const it = itemNodes.get(val)?.sceneRect();
    if (!bar || !it) return null;
    return { x: it.x - bar.x, w: it.width };
  };

  const computeBaseWidth = (fallback?: number): number => {
    let sum = 0;
    let count = 0;
    for (const opt of options()) {
      const r = itemNodes.get(opt.value)?.sceneRect();
      if (r && r.width > 0) {
        sum += r.width;
        count += 1;
      }
    }
    if (count > 0) return sum / count;
    return fallback && fallback > 0 ? fallback : 68;
  };

  const centerTranslateX = (m: { x: number; w: number }, baseW: number) =>
    m.x + (m.w - baseW) * 0.5;

  const syncInitialPill = () => {
    if (initialized()) return;
    const m = measureItem(current());
    if (m) {
      const base = computeBaseWidth(m.w);
      initialized.set(true);
      pillBaseW.set(base);
      tx.snap(centerTranslateX(m, base));
      wScale.snap(base > 0 ? m.w / base : 1);
    }
  };

  const select = (nextVal: string) => {
    const prevVal = current();
    if (nextVal === prevVal) return;
    syncInitialPill();
    const n = ++seq;
    cancelPending();

    const anchor = createLayerAnchor(front);
    const fromRect = anchor.point(itemNodes.get(prevVal));
    const toRect = anchor.point(itemNodes.get(nextVal));
    const mFrom = measureItem(prevVal);
    const mTo = measureItem(nextVal);
    const dir =
      mFrom && mTo
        ? mTo.x >= mFrom.x
          ? 1
          : -1
        : toRect.x >= fromRect.x
          ? 1
          : -1;
    const base = pillBaseW();

    internal.set(nextVal);
    props.onChange?.(nextVal);
    triggerHaptic("light");

    if (isCalm()) {
      if (mTo) {
        tx.snap(centerTranslateX(mTo, base));
        wScale.snap(base > 0 ? mTo.w / base : 1);
      }
      return;
    }

    // Beat 2: Aerodynamic bullet launch + twin heel puffs + シュンッ!
    sx.to(1, { from: 1.24 });
    sy.to(1, { from: 0.78 });
    if (fromRect.valid) {
      const heelX = fromRect.x - dir * (fromRect.w * 0.4);
      puff(heelX, fromRect.y - 14, {
        size: 9,
        n: 3,
        vx: -dir * 38,
        vy: -14,
        life: 0.11,
        layer: front,
      });
      puff(heelX, fromRect.y + 14, {
        size: 9,
        n: 3,
        vx: -dir * 38,
        vy: 14,
        life: 0.11,
        layer: front,
      });
      sfx("shun", fromRect.x + dir * 20, fromRect.y - 54, {
        size: 108,
        rot: -0.1 * dir,
        life: 0.095,
        layer: front,
      });
    }

    // Beat 3: Shunpo dash across 3 flat lavender afterimages + speed wedges
    schedule(72, () => {
      if (n !== seq) return;
      if (mTo) {
        tx.to(centerTranslateX(mTo, base));
        wScale.to(base > 0 ? mTo.w / base : 1);
      }
      if (fromRect.valid && toRect.valid) {
        afterimageDash(fromRect.x, toRect.x, fromRect.y, {
          w: Math.max(mFrom?.w ?? 64, mTo?.w ?? 64),
          h: 36,
          r: 18,
          steps: 3,
          life: 0.14,
          layer: back,
        });
      }
    });

    // Beat 4: Heel-dig skid brake tilt + brakeDust + mini cubes + キュッ!
    schedule(172, () => {
      if (n !== seq) return;
      rot.to(0, { from: -dir * 24 });
      ty.to(0, { from: -6 });
      sx.to(1, { from: 0.86 });
      sy.to(1, { from: 1.18 });
      if (toRect.valid) {
        const heelBrakeX = toRect.x - dir * (toRect.w * 0.26);
        const toeX = toRect.x + dir * (toRect.w * 0.35);
        brakeDust(heelBrakeX, toRect.y + 7, { dir, scale: 1.24, life: 0.26, layer: front });
        yutaponCubes(toeX + dir * 12, toRect.y, {
          n: 3,
          speed: 155,
          size: 9.8,
          life: 0.24,
          grav: 210,
          spread: 24,
          dir: dir > 0 ? -0.45 : -2.69,
          arc: 0.9,
          layer: front,
        });
        sfx("kyu", toRect.x + dir * 8, toRect.y - 60, {
          size: 106,
          rot: 0.08 * dir,
          life: 0.24,
          layer: front,
        });
      }
      triggerHaptic("medium");
    });

    schedule(375, () => {
      if (n !== seq) return;
      if (toRect.valid) {
        kira(toRect.x + toRect.w * 0.38, toRect.y - 16, { r: 16, life: 0.76, layer: front });
        schedule(55, () => {
          if (n !== seq) return;
          kira(toRect.x + toRect.w * 0.54, toRect.y - 28, { r: 9.5, life: 0.62, layer: front });
        });
      }
    });
  };

  return (
    <SakugaLayerHost back={back} front={front} pad={SEGMENTED_PAD} style={props.style}>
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
          ref={pillWrapNode}
          testID={props.testID ? `${props.testID}-pill` : undefined}
          pointerEvents="none"
          style={{
            position: "absolute",
            top: 4,
            bottom: 4,
            left: -sakugaTokens().borderWidth,
            width: pillBaseW(),
          }}
        >
          <View
            ref={pillBodyNode}
            testID={props.testID ? `${props.testID}-pill-body` : undefined}
            style={{
              width: "100%",
              height: "100%",
              borderRadius: 11,
              backgroundColor: sakugaTokens().ink,
            }}
          />
        </View>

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
    </SakugaLayerHost>
  );
}
