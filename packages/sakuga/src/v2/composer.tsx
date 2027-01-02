import {
  Input,
  type Child,
  type Node,
  Text,
  View,
  effect,
  signal,
  type StyleProp,
  type ViewStyle,
} from "impasto";
import { bindMotion } from "impasto/motion";
import {
  SakugaIcon,
  SakugaLayerHost,
  type SakugaPad,
  Spring,
  atInLayer,
  beamJet,
  createSakugaSpring,
  ignitionFlare,
  later,
  puff,
  rnd,
  sakugaTokens,
  sfx,
  smokeRingWisp,
  triggerHaptic,
  skTransform,
  useSakugaFrame,
  useSakugaLayers,
  yutaponCubes,
} from "../core/index.ts";

const COMPOSER_PAD: SakugaPad = { top: 240, right: 200, bottom: 200, left: 200 };

export interface SakugaComposerProps {
  placeholder?: string;
  onSend?: (text: string) => void;
  testID?: string;
  style?: StyleProp<ViewStyle>;
}

export function SakugaComposer(props: SakugaComposerProps): Child {
  const text = signal("");
  const launching = signal(false);
  const boxNode = signal<Node | null>(null);
  const orbNode = signal<Node | null>(null);
  const boxTransform = signal<string | undefined>(undefined);
  const { back, front } = useSakugaLayers();

  const sy = new Spring(1, 520, 15);
  const rx = new Spring(0, 320, 13);
  const orbSc = createSakugaSpring(1, 480, 14);
  let lastClack = 0;
  let elapsed = 0;
  let seq = 0;

  effect(() => {
    const node = orbNode();
    if (!node) return;
    return bindMotion(node, { scale: orbSc.value });
  });

  const wake = useSakugaFrame((dt) => {
    elapsed += dt;
    const y = sy.step(dt);
    const tiltX = rx.step(dt);
    const boxSettled = sy.isSettled(0.001, 0.01) && rx.isSettled(0.05, 0.1);
    if (boxSettled) {
      sy.snap(sy.to);
      rx.snap(rx.to);
    }
    const bt = boxSettled
      ? undefined
      : `perspective(520px) rotateX(${tiltX.toFixed(2)}deg) scale(${(1 + (1 - y) * 0.16).toFixed(4)}, ${y.toFixed(4)})`;
    if (bt !== boxTransform()) boxTransform.set(bt);
    return !boxSettled;
  });

  const handleChange = (val: string) => {
    text.set(val);
    sy.x = 0.975;
    orbSc.to(1, { from: 1.08 });
    wake();
    const c = atInLayer(boxNode(), front);
    if (c.valid) {
      puff(c.x + rnd(-50, 40), c.y + 18, { size: 5.5, n: 2, vy: -18, life: 0.34, layer: front });
      if (elapsed - lastClack > 0.65 && val.length > 0) {
        lastClack = elapsed;
        sfx("katakata", c.x - 16, c.y - 54, { size: 96, rot: -0.06, life: 0.45, layer: front });
      }
    }
  };

  const launch = () => {
    const payload = text().trim() || "Generate Sakuga cut";
    const n = ++seq;
    const s = atInLayer(orbNode(), front);
    launching.set(true);
    sy.x = 0.86;
    rx.x = 10;
    orbSc.to(1, { from: 0.65 });
    wake();
    if (s.valid) {
      ignitionFlare(s.x, s.y, { r: 74, life: 0.22, layer: front });
    }
    triggerHaptic("medium");

    later(120, () => {
      if (n !== seq) return;
      sy.x = 1.08;
      rx.x = -8;
      orbSc.to(0);
      wake();
      if (s.valid) {
        beamJet(s.x, s.y, { height: 152, width: 34, life: 0.48, drawOrb: true, layer: front });
        yutaponCubes(s.x, s.y - 10, {
          n: 4,
          speed: 165,
          size: 12.5,
          life: 0.54,
          grav: 140,
          spread: 34,
          dir: -0.59,
          arc: 1.4,
          layer: back,
        });
        sfx("doon", s.x - 2, s.y - 218, { size: 144, rot: -0.05, life: 0.46, layer: front });
      }
      triggerHaptic("heavy");
      props.onSend?.(payload);
    });

    later(610, () => {
      if (n !== seq) return;
      text.set("");
      launching.set(false);
      orbSc.to(1, { from: 0.35 });
      if (s.valid) {
        smokeRingWisp(s.x, s.y - 12, { r: 30, life: 0.96, layer: front });
      }
    });
  };

  return (
    <SakugaLayerHost back={back} front={front} pad={COMPOSER_PAD} style={props.style}>
      <View
        ref={boxNode}
        testID={props.testID}
        style={{
          width: 264,
          flexDirection: "row",
          alignItems: "center",
          gap: 8,
          paddingTop: 8,
          paddingBottom: 8,
          paddingLeft: 14,
          paddingRight: 8,
          borderWidth: sakugaTokens().borderWidth,
          borderStyle: "solid",
          borderColor: sakugaTokens().ink,
          borderRadius: 18,
          backgroundColor: sakugaTokens().card,
          boxShadow: sakugaTokens().shadow,
          transform: skTransform(boxTransform()),
        }}
      >
        <Input
          value={text()}
          placeholder={props.placeholder ?? "Ask anything..."}
          returnKeyType="send"
          onChange={handleChange}
          onSubmit={launch}
          style={{
            flex: 1,
            fontSize: 14.5,
            fontWeight: "600",
            color: sakugaTokens().ink,
            paddingTop: 6,
            paddingBottom: 6,
          }}
        />
        <View
          ref={orbNode}
          role="button"
          focusable
          accessibilityLabel="Send prompt"
          onClick={launch}
          style={{
            width: 38,
            height: 38,
            borderRadius: 19,
            backgroundColor: launching() ? sakugaTokens().acc : sakugaTokens().ink,
            alignItems: "center",
            justifyContent: "center",
            cursor: "pointer",
          }}
        >
          <SakugaIcon name="arrowUp" size={18} color="#ffffff" strokeWidth={3} />
        </View>
      </View>
    </SakugaLayerHost>
  );
}
