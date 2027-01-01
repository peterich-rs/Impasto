import {
  type Child,
  type DerivedMotionValue,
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
import { bindMotion, interpolate } from "impasto/motion";
import {
  type SakugaNativeSpring,
  SakugaLocalCanvas,
  type SakugaPad,
  atInLayer,
  createSakugaSpring,
  hollow,
  later,
  lines,
  puff,
  sakugaTokens,
  sfx,
  ticks,
  triggerHaptic,
  useSakugaFrontLayer,
} from "../core/index.ts";

const RADIO_PAD: SakugaPad = { top: 150, right: 170, bottom: 150, left: 170 };

export interface SakugaRadioOption {
  value: string;
  label: string;
}

export interface SakugaRadioProps {
  options?: readonly SakugaRadioOption[];
  value?: string;
  defaultValue?: string;
  disabled?: boolean;
  label?: string;
  onChange?: (value: string) => void;
  testID?: string;
  style?: StyleProp<ViewStyle>;
}

const DEFAULT_OPTIONS: readonly SakugaRadioOption[] = [
  { value: "a", label: "Option A" },
  { value: "b", label: "Option B" },
];

export function SakugaRadio(props: SakugaRadioProps): Child {
  const opts = () => props.options ?? DEFAULT_OPTIONS;
  const internal = signal(untracked(() => props.defaultValue ?? props.value ?? opts()[0]?.value ?? ""));
  const currentValue = () => (props.value !== undefined ? props.value : internal());

  const dotNodes = new Map<string, Node>();
  const entries = new Map<string, { spring: SakugaNativeSpring; scale: DerivedMotionValue }>();
  const front = useSakugaFrontLayer();

  const ensureEntry = (val: string) => {
    let entry = entries.get(val);
    if (!entry) {
      const active = untracked(currentValue) === val ? 1 : 0;
      const spring = createSakugaSpring(active, 520, 14);
      const scale = interpolate(spring.value, {
        inputRange: [0, 2],
        outputRange: [0, 2],
        extrapolate: "clamp",
      });
      cleanup(() => {
        scale.dispose();
        entries.delete(val);
      });
      entry = { spring, scale };
      entries.set(val, entry);
    }
    return entry;
  };

  effect(() => {
    const cur = currentValue();
    for (const [val, entry] of entries) {
      const target = val === cur ? 1 : 0;
      if (entry.spring.target() !== target) {
        entry.spring.to(target);
      }
    }
  });

  const pick = (val: string) => {
    if (props.disabled || val === currentValue()) return;
    internal.set(val);
    const { spring } = ensureEntry(val);
    spring.to(1);
    const c = atInLayer(dotNodes.get(val), front);
    if (c.valid) {
      ticks(c.x, c.y, { dir: -2.3, n: 4, r: 20, len: 15, fan: 0.36, life: 0.5, layer: front });
      lines(c.x - 26, c.y + 18, { n: 3, dir: 2.6, len: 26, spread: 6, layer: front });
      puff(c.x + 26, c.y - 22, { size: 8, n: 3, vx: 16, vy: -14, life: 0.7, layer: front });
      later(120, () =>
        puff(c.x + 78, c.y + 2, { size: 7, n: 3, vx: 10, vy: -10, life: 0.6, layer: front }),
      );
      sfx("pon", c.x + 70, c.y - 76, {
        size: 86,
        rot: 0.06,
        life: 0.8,
        ...hollow(),
        layer: front,
      });
    }
    triggerHaptic("light");
    props.onChange?.(val);
  };

  return (
    <View
      role="radiogroup"
      testID={props.testID}
      accessibilityLabel={props.label ?? "Options"}
      focusGroup={{ orientation: "vertical", loop: true }}
      style={[{ position: "relative", flexDirection: "column", gap: 12 }, props.style]}
    >
      <Each of={opts()} key={(o) => o.value}>
        {(opt) => {
          const val = opt().value;
          const { scale } = ensureEntry(val);
          return (
            <View
              role="radio"
              focusable={!props.disabled}
              accessibilityLabel={opt().label}
              accessibilityValue={currentValue() === val ? "selected" : "unselected"}
              state={{ checked: currentValue() === val, disabled: Boolean(props.disabled) }}
              onClick={() => pick(val)}
              onKeyDown={(e) => {
                if (e.key === "Enter" || e.key === " ") {
                  e.preventDefault();
                  pick(val);
                }
              }}
              style={{
                flexDirection: "row",
                alignItems: "center",
                gap: 12,
                opacity: props.disabled ? 0.5 : 1,
                cursor: props.disabled ? "not-allowed" : "pointer",
              }}
            >
              <View
                ref={(node) => dotNodes.set(val, node)}
                style={{
                  width: 32,
                  height: 32,
                  borderRadius: 16,
                  borderWidth: sakugaTokens().borderWidth,
                  borderStyle: "solid",
                  borderColor: sakugaTokens().ink,
                  backgroundColor: sakugaTokens().card,
                  alignItems: "center",
                  justifyContent: "center",
                }}
              >
                <View
                  ref={(node) => {
                    bindMotion(node, { scale });
                  }}
                  style={{
                    width: 19,
                    height: 19,
                    borderRadius: 10,
                    backgroundColor: sakugaTokens().pri,
                  }}
                />
              </View>
              <Text
                value={opt().label}
                style={{
                  fontSize: 15,
                  fontWeight: "600",
                  color: sakugaTokens().ink,
                }}
              />
            </View>
          );
        }}
      </Each>
      <SakugaLocalCanvas layer={front} pad={RADIO_PAD} />
    </View>
  );
}
