import {
  type Child,
  type Node,
  View,
  cleanup,
  signal,
  untracked,
  type StyleProp,
  type ViewStyle,
} from "impasto";
import { bindMotion, mul, sub } from "impasto/motion";
import {
  SakugaIcon,
  SakugaLayerHost,
  type SakugaPad,
  atInLayer,
  burst,
  clamp,
  createSakugaSpring,
  hollow,
  kira,
  later,
  puff,
  sakugaTokens,
  sfx,
  shards,
  ticks,
  triggerHaptic,
  useSakugaLayers,
} from "../core/index.ts";

const RATING_PAD: SakugaPad = { top: 170, right: 170, bottom: 220, left: 170 };

export interface SakugaRatingProps {
  value?: number;
  defaultValue?: number;
  disabled?: boolean;
  label?: string;
  onChange?: (value: number) => void;
  testID?: string;
  style?: StyleProp<ViewStyle>;
}

const STARS = [1, 2, 3, 4, 5] as const;
const ROT_PER_SCALE_DELTA = (-34 * Math.PI) / 180;

export function SakugaRating(props: SakugaRatingProps): Child {
  const initialScore = untracked(() => clamp(Math.round(props.defaultValue ?? props.value ?? 0), 0, 5));
  const internal = signal(initialScore);
  const score = () =>
    props.value !== undefined ? clamp(Math.round(props.value), 0, 5) : internal();
  const litMask = signal(initialScore);
  const { back, front } = useSakugaLayers();

  const starNodes: (Node | null)[] = [null, null, null, null, null];
  const starMotions = STARS.map(() => {
    const spring = createSakugaSpring(1, 560, 12);
    const delta = sub(1, spring.value);
    const rotateRad = mul(delta, ROT_PER_SCALE_DELTA);
    cleanup(() => {
      rotateRad.dispose();
      delta.dispose();
    });
    return { spring, rotateRad };
  });

  const setScore = (n: number) => {
    if (props.disabled) return;
    const was = score();
    const target = clamp(Math.round(n), 0, 5);
    internal.set(target);
    if (target < was) {
      litMask.set(target);
    } else {
      for (let i = 0; i < 5; i++) {
        if (i < target && i >= was) {
          later((i - was) * 60, () => {
            litMask.set(Math.max(litMask(), i + 1));
            starMotions[i].spring.to(1, { from: 0.35 });
            const c = atInLayer(starNodes[i], front);
            if (c.valid) {
              puff(c.x, c.y + 14, { size: 5, n: 2, life: 0.4, layer: front });
            }
            if (i === target - 1) {
              if (c.valid) {
                ticks(c.x, c.y, {
                  dir: -Math.PI / 2,
                  n: 9,
                  r: 20,
                  len: target === 5 ? 26 : 17,
                  fan: 0.698,
                  life: 0.55,
                  layer: front,
                });
                if (target === 5) {
                  burst(c.x, c.y, { r: 46, life: 0.4, layer: back });
                  shards(c.x, c.y, { n: 6, size: 5, arc: 6.28, layer: front });
                }
                sfx("pon", c.x + 20, c.y - 56, {
                  size: target === 5 ? 120 : 92,
                  rot: 0.08,
                  life: 0.85,
                  ...hollow(),
                  layer: front,
                });
                later(300, () => kira(c.x - 22, c.y - 30, { r: 8, layer: front }));
              }
              triggerHaptic(target === 5 ? "heavy" : "light");
            }
          });
        }
      }
    }
    props.onChange?.(target);
  };

  return (
    <SakugaLayerHost back={back} front={front} pad={RATING_PAD} style={props.style}>
      <View
        role="radiogroup"
        testID={props.testID}
        accessibilityLabel={props.label ?? "Rating"}
        style={{ flexDirection: "row", alignItems: "center" }}
      >
        <Each of={STARS} key={(n) => n}>
          {(n) => {
            const idx = n() - 1;
            const isLit = () => idx < litMask();
            return (
              <View
                ref={(node) => {
                  starNodes[idx] = node;
                  bindMotion(node, {
                    scale: starMotions[idx].spring.value,
                    rotate: starMotions[idx].rotateRad,
                  });
                }}
                role="radio"
                focusable={!props.disabled}
                accessibilityLabel={`${n()} star${n() > 1 ? "s" : ""}`}
                accessibilityValue={score() === n() ? "selected" : "unselected"}
                onClick={() => setScore(score() === n() ? 0 : n())}
                onKeyDown={(e) => {
                  if (e.key === "ArrowRight" || e.key === "ArrowUp") {
                    e.preventDefault();
                    setScore(clamp(score() + 1, 1, 5));
                  } else if (e.key === "ArrowLeft" || e.key === "ArrowDown") {
                    e.preventDefault();
                    setScore(clamp((score() || 2) - 1, 1, 5));
                  }
                }}
                style={{
                  width: 44,
                  height: 44,
                  padding: 2,
                  alignItems: "center",
                  justifyContent: "center",
                  opacity: props.disabled ? 0.5 : 1,
                  cursor: props.disabled ? "not-allowed" : "pointer",
                }}
              >
                <SakugaIcon
                  name="star"
                  size={36}
                  color={sakugaTokens().ink}
                  fillColor={isLit() ? sakugaTokens().pri : sakugaTokens().card}
                  strokeWidth={2.2}
                />
              </View>
            );
          }}
        </Each>
      </View>
    </SakugaLayerHost>
  );
}
