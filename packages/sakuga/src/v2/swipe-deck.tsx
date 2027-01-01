import {
  type Child,
  type Node,
  Text,
  View,
  cleanup,
  effect,
  signal,
  type StyleProp,
  type ViewStyle,
} from "impasto";
import { bindMotion, interpolate, motionValue } from "impasto/motion";
import {
  SakugaLayerHost,
  type SakugaPad,
  atInLayer,
  createSakugaSpring,
  dryBrushFangs,
  later,
  lines,
  puff,
  sakugaTokens,
  sfx,
  ticks,
  triggerHaptic,
  useSakugaLayers,
  windRibbon,
} from "../core/index.ts";

const SWIPE_DECK_PAD: SakugaPad = { top: 200, right: 240, bottom: 210, left: 240 };

export interface SakugaSwipeCard {
  id: string;
  title: string;
  tag: string;
}

export interface SakugaSwipeDeckProps {
  cards?: readonly SakugaSwipeCard[];
  onSwipe?: (card: SakugaSwipeCard, dir: "left" | "right") => void;
  testID?: string;
  style?: StyleProp<ViewStyle>;
}

const DEFAULT_CARDS: readonly SakugaSwipeCard[] = [
  { id: "c1", title: "Yutapon Cubes", tag: "IMPACT" },
  { id: "c2", title: "Itano Contrails", tag: "MOTION" },
  { id: "c3", title: "Kutsuna Lightning", tag: "ENERGY" },
  { id: "c4", title: "Yoshinari Smoke", tag: "VOLUME" },
];

const MAX_ROT_RAD = (22 * Math.PI) / 180;

export function SakugaSwipeDeck(props: SakugaSwipeDeckProps): Child {
  const deck = () => props.cards ?? DEFAULT_CARDS;
  const index = signal(0);
  const topNode = signal<Node | null>(null);
  const underNode = signal<Node | null>(null);
  const { back, front } = useSakugaLayers();

  const xSp = createSakugaSpring(0, 340, 18);
  const scSp = createSakugaSpring(1, 380, 15);
  const underY = motionValue(8);
  // 22 deg / 0.08 deg/px = 275 px clamp
  const topRotate = interpolate(xSp.value, {
    inputRange: [-275, 275],
    outputRange: [-MAX_ROT_RAD, MAX_ROT_RAD],
    extrapolate: "clamp",
  });
  const nextScale = interpolate(xSp.value, {
    inputRange: [-140, 0, 140],
    outputRange: [1, 0.93, 1],
    extrapolate: "clamp",
  });

  cleanup(() => {
    nextScale.dispose();
    topRotate.dispose();
    underY.dispose();
  });

  effect(() => {
    const node = topNode();
    if (!node) return;
    return bindMotion(node, {
      translateX: xSp.value,
      rotate: topRotate,
      scale: scSp.value,
    });
  });

  effect(() => {
    const node = underNode();
    if (!node) return;
    return bindMotion(node, {
      translateY: underY,
      scale: nextScale,
    });
  });

  let dragging = false;
  let startX = 0;

  const throwCard = (dir: -1 | 1) => {
    const list = deck();
    const card = list[index() % list.length];
    const c = atInLayer(topNode(), front);
    if (c.valid && c.w > 0) {
      dryBrushFangs(c.x - dir * (c.w * 0.32), c.y, c.h * 0.92, { dir, len: 148, life: 0.24, layer: front });
      windRibbon(c.x + dir * (c.w * 0.34), c.y + 34, {
        len: 138,
        ang: dir > 0 ? -0.18 : Math.PI + 0.18,
        curl: dir,
        thick: 11,
        life: 0.38,
        layer: front,
      });
      windRibbon(c.x - dir * (c.w * 0.56), c.y - 34, {
        len: 86,
        ang: dir > 0 ? 0.14 : Math.PI - 0.14,
        curl: -dir,
        thick: 8.5,
        life: 0.34,
        layer: back,
      });
      ticks(c.x + dir * (c.w * 0.62), c.y - c.h * 0.44, {
        dir: dir > 0 ? -0.55 : -2.6,
        n: 3,
        r: 6,
        len: 14,
        life: 0.3,
        layer: front,
      });
      ticks(c.x + dir * (c.w * 0.62), c.y + c.h * 0.44, {
        dir: dir > 0 ? 0.55 : 2.6,
        n: 2,
        r: 6,
        len: 12,
        life: 0.28,
        layer: front,
      });
      sfx("hyun", c.x + dir * 20, c.y - c.h / 2 - 46, {
        size: 128,
        rot: dir > 0 ? -0.14 : 0.14,
        life: 0.38,
        layer: front,
      });
    }
    xSp.to(dir * 240);
    triggerHaptic("medium");
    if (card) props.onSwipe?.(card, dir > 0 ? "right" : "left");

    later(95, () => {
      index.update((i) => (i + 1) % list.length);
      xSp.snap(0);
      scSp.to(1, { from: 0.88 });
      const nc = atInLayer(topNode(), front);
      if (nc.valid && nc.w > 0) {
        puff(nc.x - dir * (nc.w * 0.42), nc.y + nc.h * 0.42, {
          size: 8,
          n: 3,
          vx: -dir * 18,
          vy: 8,
          life: 0.55,
          layer: front,
        });
      }
    });
  };

  const currentCard = () => deck()[index() % deck().length];
  const nextCard = () => deck()[(index() + 1) % deck().length];

  return (
    <SakugaLayerHost back={back} front={front} pad={SWIPE_DECK_PAD} style={props.style}>
      <View style={{ alignItems: "center", gap: 10 }} testID={props.testID}>
        <View style={{ position: "relative", width: 220, height: 136 }}>
          {/* Underneath card */}
          <View
            ref={underNode}
            pointerEvents="none"
            style={{
              position: "absolute",
              top: 0,
              right: 0,
              bottom: 0,
              left: 0,
              padding: 16,
              justifyContent: "space-between",
              borderWidth: sakugaTokens().borderWidth,
              borderStyle: "solid",
              borderColor: sakugaTokens().ink,
              borderRadius: 16,
              backgroundColor: sakugaTokens().soft,
            }}
          >
            <Text
              value={nextCard().tag}
              style={{ fontSize: 11, fontWeight: "900", color: sakugaTokens().ink }}
            />
            <Text
              value={nextCard().title}
              style={{ fontSize: 17, fontWeight: "900", color: sakugaTokens().ink }}
            />
          </View>

          {/* Draggable top card */}
          <View
            ref={topNode}
            focusable
            dragClaim="horizontal"
            recognizers={{ drag: "horizontal" }}
            onPointerDown={(e) => {
              dragging = true;
              startX = e.sceneX;
            }}
            onDragBy={(_dx, _dy, e) => {
              if (!dragging || !("sceneX" in e)) return;
              const dx = e.sceneX - startX;
              xSp.snap(dx);
              if (Math.abs(dx) > 40 && Math.random() < 0.25) {
                const c = atInLayer(topNode(), front);
                if (c.valid) {
                  const d = Math.sign(dx);
                  lines(c.x - d * c.w * 0.45, c.y, {
                    n: 2,
                    dir: d > 0 ? Math.PI : 0,
                    len: 52,
                    spread: 42,
                    life: 0.2,
                    layer: front,
                  });
                }
              }
            }}
            onDragEnd={() => {
              if (!dragging) return;
              dragging = false;
              const curX = xSp.get();
              if (Math.abs(curX) >= 64) throwCard(curX >= 0 ? 1 : -1);
              else {
                xSp.to(0);
              }
            }}
            onKeyDown={(e) => {
              if (e.key === "ArrowRight") {
                e.preventDefault();
                throwCard(1);
              } else if (e.key === "ArrowLeft") {
                e.preventDefault();
                throwCard(-1);
              }
            }}
            style={{
              position: "absolute",
              top: 0,
              right: 0,
              bottom: 0,
              left: 0,
              padding: 16,
              justifyContent: "space-between",
              borderWidth: sakugaTokens().borderWidth,
              borderStyle: "solid",
              borderColor: sakugaTokens().ink,
              borderRadius: 16,
              backgroundColor: sakugaTokens().card,
              boxShadow: sakugaTokens().shadow,
              cursor: "grab",
            }}
          >
            <View
              style={{
                alignSelf: "flex-start",
                paddingTop: 3,
                paddingBottom: 3,
                paddingLeft: 8,
                paddingRight: 8,
                borderRadius: 7,
                backgroundColor: sakugaTokens().acc,
              }}
            >
              <Text value={currentCard().tag} style={{ fontSize: 10.5, fontWeight: "900", color: "#ffffff" }} />
            </View>
            <View>
              <Text
                value={currentCard().title}
                style={{ fontSize: 18, fontWeight: "900", color: sakugaTokens().ink }}
              />
              <Text
                value="Drag left/right or swipe ▶"
                style={{ fontSize: 11.5, fontWeight: "600", color: sakugaTokens().dim, marginTop: 4 }}
              />
            </View>
          </View>
        </View>

        <View style={{ flexDirection: "row", gap: 8 }}>
          <View
            role="button"
            focusable
            onClick={() => throwCard(-1)}
            style={{
              paddingTop: 5,
              paddingBottom: 5,
              paddingLeft: 12,
              paddingRight: 12,
              borderWidth: 2,
              borderStyle: "solid",
              borderColor: sakugaTokens().ink,
              borderRadius: 9,
              backgroundColor: sakugaTokens().card,
              cursor: "pointer",
            }}
          >
            <Text value="← Pass" style={{ fontSize: 12, fontWeight: "700", color: sakugaTokens().ink }} />
          </View>
          <View
            role="button"
            focusable
            onClick={() => throwCard(1)}
            style={{
              paddingTop: 5,
              paddingBottom: 5,
              paddingLeft: 12,
              paddingRight: 12,
              borderWidth: 2,
              borderStyle: "solid",
              borderColor: sakugaTokens().acc,
              borderRadius: 9,
              backgroundColor: sakugaTokens().card,
              cursor: "pointer",
            }}
          >
            <Text value="Keep →" style={{ fontSize: 12, fontWeight: "800", color: sakugaTokens().acc }} />
          </View>
        </View>
      </View>
    </SakugaLayerHost>
  );
}
