import {
  Canvas,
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
import { bindMotion, interpolate } from "impasto/motion";
import {
  P,
  SakugaIcon,
  SakugaLayerHost,
  type SakugaPad,
  atInLayer,
  createSakugaSpring,
  impactFlash,
  kira,
  later,
  sakugaTokens,
  sfx,
  shards,
  triggerHaptic,
  useSakugaLayers,
  useSquashy,
  writeSakugaClipboard,
  yutaponCubes,
} from "../core/index.ts";

const COPY_PAD: SakugaPad = { top: 180, right: 190, bottom: 220, left: 190 };

export interface SakugaCopyProps {
  value?: string;
  label?: string;
  onCopy?: (value: string) => void;
  testID?: string;
  style?: StyleProp<ViewStyle>;
}

export function SakugaCopy(props: SakugaCopyProps): Child {
  const pillNode = signal<Node | null>(null);
  const btnNode = signal<Node | null>(null);
  const copied = signal(false);
  const inverted = signal(false);
  const aiming = signal(false);
  const tagMounted = signal(false);
  const { back, front } = useSakugaLayers();

  const pillSq = useSquashy({ k: 520, d: 15, wide: 0.28 });
  const btnSc = createSakugaSpring(1, 540, 14);
  const brSc = createSakugaSpring(1.38, 600, 18);
  const tagSc = createSakugaSpring(0, 460, 13);
  const tagScale = interpolate(tagSc.value, {
    inputRange: [0, 2],
    outputRange: [0, 2],
    extrapolate: "clamp",
  });
  cleanup(() => tagScale.dispose());
  let seq = 0;

  effect(() => {
    const node = pillNode();
    if (!node) return;
    return pillSq.bind(node);
  });

  effect(() => {
    const node = btnNode();
    if (!node) return;
    return bindMotion(node, { scale: btnSc.value });
  });

  const doCopy = () => {
    const val = props.value ?? "npx @impasto/sakuga";
    const n = ++seq;
    writeSakugaClipboard(val);
    props.onCopy?.(val);

    // Beat 1: Aim brackets pinch in
    aiming.set(true);
    brSc.to(1.0, { from: 1.42 });
    pillSq.squash.to(1, { from: 0.92 });
    btnSc.to(1, { from: 0.85 });
    triggerHaptic("light");

    // Beat 2: 2-frame B&W impact flash + starburst + カシャッ!
    later(95, () => {
      if (n !== seq) return;
      aiming.set(false);
      inverted.set(true);
      pillSq.squash.to(1, { from: 0.78 });
      pillSq.pop.to(1, { from: 1.16, stiffness: 360, damping: 13 });
      btnSc.to(1, { from: 1.18 });
      const c = atInLayer(pillNode(), front);
      const cb = atInLayer(pillNode(), back);
      if (cb.valid) {
        impactFlash(cb.x, cb.y, { r: 108, life: 0.14, layer: back });
      }
      if (c.valid) {
        sfx("kasha", c.x - 18, c.y - 82, { size: 138, rot: -0.1, life: 0.14, layer: front });
      }
      triggerHaptic("heavy");
    });

    // Beat 3: Shatter cubes & shards + "Copied ✓" tag pops in
    later(240, () => {
      if (n !== seq) return;
      inverted.set(false);
      copied.set(true);
      tagMounted.set(true);
      tagSc.to(1);
      const q = atInLayer(btnNode(), front);
      if (q.valid) {
        yutaponCubes(q.x - 28, q.y - 38, {
          n: 3,
          speed: 160,
          size: 11,
          life: 0.3,
          grav: 210,
          spread: 24,
          dir: -2.15,
          arc: 0.9,
          layer: front,
        });
        yutaponCubes(q.x + 6, q.y + 38, {
          n: 3,
          speed: 155,
          size: 11,
          life: 0.3,
          grav: 220,
          spread: 26,
          dir: 1.45,
          arc: 1.1,
          layer: front,
        });
        shards(q.x - 22, q.y - 28, {
          n: 4,
          speed: 170,
          size: 4.8,
          dir: -2.0,
          arc: 1.2,
          grav: 190,
          life: 0.28,
          layer: front,
        });
        shards(q.x + 14, q.y + 30, {
          n: 4,
          speed: 170,
          size: 4.8,
          dir: 1.2,
          arc: 1.2,
          grav: 190,
          life: 0.28,
          layer: front,
        });
      }
    });

    later(580, () => {
      if (n !== seq) return;
      const p = atInLayer(pillNode(), front, 1, 0);
      if (p.valid) {
        kira(p.x - 2, p.y - 10, { r: 17, life: 0.85, layer: front });
        later(55, () => kira(p.x + 14, p.y + 6, { r: 10, life: 0.68, layer: front }));
      }
    });

    later(2400, () => {
      if (n !== seq) return;
      copied.set(false);
      tagSc.to(0, {
        restDisplacement: 0.04,
        restVelocity: 0.4,
        onComplete(finished) {
          if (finished && !copied()) tagMounted.set(false);
        },
      });
    });
  };

  return (
    <SakugaLayerHost back={back} front={front} pad={COPY_PAD} style={props.style}>
      <View
        ref={pillNode}
        role="button"
        focusable
        testID={props.testID}
        accessibilityLabel={props.label ?? `Copy ${props.value ?? "command"}`}
        onClick={doCopy}
        onKeyDown={(e) => {
          if (e.key === "Enter" || e.key === " ") {
            e.preventDefault();
            doCopy();
          }
        }}
        style={{
          position: "relative",
          flexDirection: "row",
          alignItems: "center",
          justifyContent: "space-between",
          gap: 10,
          paddingTop: 8,
          paddingBottom: 8,
          paddingLeft: 14,
          paddingRight: 8,
          borderWidth: sakugaTokens().borderWidth,
          borderStyle: "solid",
          borderColor: sakugaTokens().ink,
          borderRadius: 14,
          backgroundColor: inverted() ? sakugaTokens().ink : sakugaTokens().card,
          boxShadow: inverted() ? "none" : sakugaTokens().shadow,
          cursor: "pointer",
        }}
      >
        <If when={aiming()}>
          <Canvas
            deferWhenOffscreen={false}
            ref={(node) => {
              bindMotion(node, { scale: brSc.value });
            }}
            pointerEvents="none"
            style={{
              position: "absolute",
              left: -14,
              top: -14,
              right: -14,
              bottom: -14,
            }}
            draw={(ctx, s) => {
              ctx.clearRect(0, 0, s.width, s.height);
              ctx.strokeStyle = P.accent;
              ctx.lineWidth = 3.2;
              ctx.lineCap = "round";
              const m = 6;
              const l = 12;
              const corners: readonly [number, number, number, number][] = [
                [m, m, 1, 1],
                [s.width - m, m, -1, 1],
                [m, s.height - m, 1, -1],
                [s.width - m, s.height - m, -1, -1],
              ];
              ctx.beginPath();
              for (const [cx, cy, dx, dy] of corners) {
                ctx.moveTo(cx + dx * l, cy);
                ctx.lineTo(cx, cy);
                ctx.lineTo(cx, cy + dy * l);
              }
              ctx.stroke();
            }}
          />
        </If>

        <Text
          value={props.value ?? "npx @impasto/sakuga"}
          style={{
            flexShrink: 1,
            minWidth: 0,
            fontSize: 13.5,
            fontWeight: "700",
            color: inverted() ? sakugaTokens().card : sakugaTokens().ink,
          }}
        />

        <View
          ref={btnNode}
          style={{
            flexShrink: 0,
            paddingTop: 6,
            paddingBottom: 6,
            paddingLeft: 10,
            paddingRight: 10,
            borderRadius: 9,
            borderWidth: 2.4,
            borderStyle: "solid",
            borderColor: sakugaTokens().ink,
            backgroundColor: copied() ? sakugaTokens().acc : sakugaTokens().soft,
            flexDirection: "row",
            alignItems: "center",
            gap: 5,
          }}
        >
          <SakugaIcon
            name={copied() ? "check" : "copy"}
            size={14}
            color={copied() ? "#ffffff" : sakugaTokens().ink}
            strokeWidth={2.8}
          />
          <Text
            value={copied() ? "Copied" : (props.label ?? "Copy")}
            style={{
              fontSize: 12.5,
              fontWeight: "800",
              color: copied() ? "#ffffff" : sakugaTokens().ink,
            }}
          />
        </View>

        <If when={tagMounted()}>
          <View
            ref={(node) => {
              bindMotion(node, { scale: tagScale });
            }}
            pointerEvents="none"
            style={{
              position: "absolute",
              top: -26,
              right: 8,
              paddingTop: 3,
              paddingBottom: 3,
              paddingLeft: 8,
              paddingRight: 8,
              borderRadius: 8,
              borderWidth: 2.2,
              borderStyle: "solid",
              borderColor: sakugaTokens().ink,
              backgroundColor: sakugaTokens().acc,
            }}
          >
            <Text
              value="COPIED!"
              style={{ fontSize: 10.5, fontWeight: "900", color: "#ffffff" }}
            />
          </View>
        </If>
      </View>
    </SakugaLayerHost>
  );
}
