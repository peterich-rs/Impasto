import {
  type Child,
  type Node,
  View,
  effect,
  signal,
  untracked,
  type StyleProp,
  type ViewStyle,
} from "impasto";
import { bindMotion } from "impasto/motion";
import {
  SakugaIcon,
  SakugaLayerHost,
  type SakugaPad,
  atInLayer,
  clamp,
  createLayerAnchor,
  createSakugaSpring,
  kira,
  later,
  puff,
  sakugaTokens,
  sfx,
  shards,
  starNova,
  triggerHaptic,
  useSakugaLayers,
  useSquashy,
  windRibbon,
  zSlash,
} from "../core/index.ts";

const STAR_RATING_PAD: SakugaPad = { top: 190, right: 200, bottom: 230, left: 200 };

export interface SakugaStarRatingProps {
  value?: number;
  defaultValue?: number;
  onChange?: (value: number) => void;
  testID?: string;
  style?: StyleProp<ViewStyle>;
}

const STARS = [1, 2, 3, 4, 5] as const;

export function SakugaStarRating(props: SakugaStarRatingProps): Child {
  const internal = signal(untracked(() => clamp(props.defaultValue ?? props.value ?? 0, 0, 5)));
  const value = () => (props.value !== undefined ? clamp(props.value, 0, 5) : internal());
  const hovered = signal(0);
  const rowNode = signal<Node | null>(null);
  const starNodes: (Node | null)[] = [null, null, null, null, null];
  const { back, front } = useSakugaLayers();

  const rowSq = useSquashy({ k: 500, d: 15, wide: 0.2 });
  const starSc = STARS.map(() => createSakugaSpring(1, 520, 13));
  let seq = 0;

  effect(() => {
    const node = rowNode();
    if (!node) return;
    return rowSq.bind(node);
  });

  const rate = (n: number) => {
    const id = ++seq;
    internal.set(n);
    props.onChange?.(n);
    const anchor = createLayerAnchor(front);
    const c = anchor.point(rowNode());
    const tip = anchor.point(starNodes[Math.max(0, n - 1)]);
    rowSq.squash.to(1, { from: 0.82 });
    rowSq.pop.to(1, { from: 1.12, stiffness: 360, damping: 13 });
    for (let i = 0; i < n; i++) {
      starSc[i].to(1, { from: 0.48 });
    }

    if (c.valid) {
      zSlash(c.x, c.y, c.w, c.h, { life: 0.22, layer: front });
      sfx("shakin", c.x + 2, c.y - 68, { size: 122, rot: -0.09, life: 0.22, layer: front });
    }
    triggerHaptic("medium");

    if (n === 5) {
      later(210, () => {
        if (id !== seq) return;
        if (tip.valid) {
          starNova(tip.x + 6, tip.y, { r: 84, life: 0.34, layer: front });
        }
        if (c.valid) {
          puff(c.x - c.w * 0.44, c.y + 32, { size: 15, n: 4, vx: -26, vy: 10, life: 0.32, layer: front });
          puff(c.x - c.w * 0.42, c.y - 32, { size: 9, n: 3, vx: -14, vy: -8, life: 0.28, layer: back });
          puff(c.x + c.w * 0.48, c.y - 34, { size: 14, n: 4, vx: 24, vy: -12, life: 0.32, layer: back });
          puff(c.x + c.w * 0.46, c.y + 32, { size: 9, n: 3, vx: 18, vy: 8, life: 0.28, layer: front });
          shards(c.x, c.y + 24, { n: 4, speed: 125, size: 5.5, dir: Math.PI / 2, arc: 1.6, grav: 120, life: 0.3, layer: front });
          sfx("kiraan", c.x - 4, c.y - 72, { size: 132, rot: -0.08, life: 0.32, layer: front });
        }
        if (tip.valid) {
          kira(tip.x + 12, tip.y - 16, { r: 24, life: 0.42, layer: front });
        }
        triggerHaptic("heavy");
      });
      later(420, () => {
        if (id !== seq) return;
        const tr = atInLayer(rowNode(), front, 1, 0);
        if (tr.valid) {
          kira(tr.x - 4, tr.y - 14, { r: 14, life: 0.8, layer: front });
          later(55, () => kira(tr.x + 12, tr.y - 2, { r: 8.5, life: 0.65, layer: front }));
        }
      });
    }
  };

  return (
    <SakugaLayerHost back={back} front={front} pad={STAR_RATING_PAD} style={props.style}>
      <View
        ref={rowNode}
        role="radiogroup"
        testID={props.testID}
        accessibilityLabel="Combo star rating"
        onPointerLeave={() => hovered.set(0)}
        style={{
          flexDirection: "row",
          alignItems: "center",
          gap: 4,
          paddingTop: 8,
          paddingBottom: 8,
          paddingLeft: 12,
          paddingRight: 12,
          borderWidth: sakugaTokens().borderWidth,
          borderStyle: "solid",
          borderColor: sakugaTokens().ink,
          borderRadius: 16,
          backgroundColor: sakugaTokens().card,
          boxShadow: sakugaTokens().shadow,
        }}
      >
        <Each of={STARS} key={(n) => n}>
          {(star) => {
            const n = star();
            const idx = n - 1;
            const lit = () => n <= (hovered() || value());
            return (
              <View
                ref={(node) => {
                  starNodes[idx] = node;
                  bindMotion(node, { scale: starSc[idx].value });
                }}
                role="radio"
                focusable
                accessibilityLabel={`${n} stars`}
                onPointerEnter={() => {
                  hovered.set(n);
                  const c = atInLayer(starNodes[idx], front);
                  if (c.valid) {
                    windRibbon(c.x, c.y, { len: 62, ang: -0.25, thick: 6, life: 0.22, layer: back });
                  }
                }}
                onClick={() => rate(n)}
                style={{
                  width: 38,
                  height: 38,
                  alignItems: "center",
                  justifyContent: "center",
                  cursor: "pointer",
                }}
              >
                <SakugaIcon
                  name="star"
                  size={30}
                  color={sakugaTokens().ink}
                  fillColor={
                    lit()
                      ? value() === 5
                        ? sakugaTokens().acc
                        : sakugaTokens().pri
                      : sakugaTokens().card
                  }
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
