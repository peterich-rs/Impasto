import {
  type Child,
  type Node,
  Text,
  View,
  effect,
  signal,
  untracked,
  type StyleProp,
  type ViewStyle,
} from "impasto";
import { bindMotion } from "impasto/motion";
import {
  SakugaLocalCanvas,
  type SakugaPad,
  afterimageRoll,
  clamp,
  createLayerAnchor,
  createSakugaSpring,
  later,
  puff,
  sakugaTokens,
  sfx,
  triggerHaptic,
  useSakugaFrontLayer,
  useSquashy,
} from "../core/index.ts";

const STEPPER_PAD: SakugaPad = { top: 170, right: 180, bottom: 170, left: 180 };

export interface SakugaStepperProps {
  value?: number;
  defaultValue?: number;
  min?: number;
  max?: number;
  step?: number;
  disabled?: boolean;
  label?: string;
  onChange?: (value: number) => void;
  testID?: string;
  style?: StyleProp<ViewStyle>;
}

export function SakugaStepper(props: SakugaStepperProps): Child {
  const min = () => props.min ?? 0;
  const max = () => props.max ?? 99;
  const stepAmt = () => props.step ?? 1;

  const internal = signal(untracked(() => clamp(props.defaultValue ?? props.value ?? 1, min(), max())));
  const current = () => (props.value !== undefined ? clamp(props.value, min(), max()) : internal());

  const pillNode = signal<Node | null>(null);
  const numNode = signal<Node | null>(null);
  const minusNode = signal<Node | null>(null);
  const plusNode = signal<Node | null>(null);
  const hitSide = signal<-1 | 0 | 1>(0);
  const front = useSakugaFrontLayer();

  const pillSq = useSquashy({ k: 480, d: 16, wide: 0.22 });
  const ny = createSakugaSpring(0, 520, 18);

  effect(() => {
    const node = pillNode();
    if (!node) return;
    return pillSq.bind(node);
  });

  effect(() => {
    const node = numNode();
    if (!node) return;
    return bindMotion(node, { translateY: ny.value });
  });

  const nudge = (delta: -1 | 1) => {
    if (props.disabled) return;
    const prev = current();
    const next = clamp(prev + delta * stepAmt(), min(), max());
    if (next === prev) return;
    internal.set(next);

    hitSide.set(delta);
    later(160, () => {
      if (hitSide() === delta) hitSide.set(0);
    });

    pillSq.squash.to(1, { from: 0.88 });
    pillSq.tilt.to(0, { from: delta * 3.8, stiffness: 300, damping: 12 });
    ny.to(0, { from: delta > 0 ? 18 : -18 });
    const dir = delta > 0 ? -1 : 1;

    const anchor = createLayerAnchor(front);
    const nc = anchor.point(numNode());
    const bc = anchor.point(delta > 0 ? plusNode() : minusNode());
    if (nc.valid) {
      afterimageRoll(nc.x, nc.y - 12, String(prev), String(next), {
        dir,
        dist: 96,
        life: 0.48,
        layer: front,
      });
      sfx("kacha", nc.x + delta * 82, nc.y + dir * 48, {
        size: 96,
        rot: delta > 0 ? 0.14 : -0.14,
        life: 0.44,
        layer: front,
      });
    }
    if (bc.valid) {
      puff(bc.x + delta * 26, bc.y + 16, {
        size: 7.0,
        n: 3,
        vx: delta * 18,
        vy: 8,
        life: 0.36,
        layer: front,
      });
    }
    triggerHaptic("light");
    props.onChange?.(next);
  };

  return (
    <View
      ref={pillNode}
      role="spinbutton"
      focusable={!props.disabled}
      testID={props.testID}
      accessibilityLabel={props.label ?? "Stepper"}
      accessibilityValue={String(current())}
      onKeyDown={(e) => {
        if (e.key === "ArrowUp" || e.key === "ArrowRight") {
          e.preventDefault();
          nudge(1);
        } else if (e.key === "ArrowDown" || e.key === "ArrowLeft") {
          e.preventDefault();
          nudge(-1);
        }
      }}
      style={[
        {
          position: "relative",
          flexDirection: "row",
          alignItems: "center",
          borderWidth: sakugaTokens().borderWidth,
          borderStyle: "solid",
          borderColor: sakugaTokens().ink,
          borderRadius: 14,
          backgroundColor: sakugaTokens().card,
          boxShadow: sakugaTokens().shadow,
          opacity: props.disabled ? 0.5 : 1,
        },
        props.style,
      ]}
    >
      <View
        style={{
          flexDirection: "row",
          alignItems: "center",
          borderRadius: Math.max(0, 14 - sakugaTokens().borderWidth),
          overflow: "hidden",
        }}
      >
        <View
          ref={minusNode}
        role="button"
        accessibilityLabel="Decrease"
        onClick={() => nudge(-1)}
        style={{
          width: 44,
          height: 46,
          alignItems: "center",
          justifyContent: "center",
          borderRightWidth: 2.4,
          borderStyle: "solid",
          borderColor: sakugaTokens().ink,
          backgroundColor: hitSide() === -1 ? sakugaTokens().ink : "transparent",
          cursor: current() <= min() ? "not-allowed" : "pointer",
        }}
      >
        <Text
          value="−"
          style={{
            fontSize: 22,
            fontWeight: "900",
            color: hitSide() === -1 ? sakugaTokens().card : sakugaTokens().ink,
          }}
        />
      </View>

      <View
        ref={numNode}
        style={{
          minWidth: 64,
          height: 46,
          alignItems: "center",
          justifyContent: "center",
        }}
      >
        <Text
          value={String(current())}
          style={{
            fontSize: 22,
            fontWeight: "900",
            color: sakugaTokens().ink,
          }}
        />
      </View>

      <View
        ref={plusNode}
        role="button"
        accessibilityLabel="Increase"
        onClick={() => nudge(1)}
        style={{
          width: 44,
          height: 46,
          alignItems: "center",
          justifyContent: "center",
          borderLeftWidth: 2.4,
          borderStyle: "solid",
          borderColor: sakugaTokens().ink,
          backgroundColor: hitSide() === 1 ? sakugaTokens().ink : "transparent",
          cursor: current() >= max() ? "not-allowed" : "pointer",
        }}
      >
        <Text
          value="+"
          style={{
            fontSize: 22,
            fontWeight: "900",
            color: hitSide() === 1 ? sakugaTokens().card : sakugaTokens().ink,
          }}
        />
      </View>
      </View>
      <SakugaLocalCanvas layer={front} pad={STEPPER_PAD} />
    </View>
  );
}
