import {
  Input,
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
import { bindMotion, interpolate } from "impasto/motion";
import {
  SakugaIcon,
  SakugaLayerHost,
  type SakugaPad,
  animeBolt,
  at,
  createLayerAnchor,
  createSakugaSpring,
  focusLines,
  frontLayer,
  inkBurst,
  kira,
  later,
  puff,
  sakugaTokens,
  sfx,
  ticks,
  triggerHaptic,
  useSakugaLayers,
  useSquashy,
  yutaponCubes,
} from "../core/index.ts";

const OTP_PAD: SakugaPad = { top: 210, right: 230, bottom: 220, left: 230 };

export interface SakugaOtpProps {
  length?: number;
  value?: string;
  onComplete?: (code: string) => void;
  onChange?: (code: string) => void;
  testID?: string;
  style?: StyleProp<ViewStyle>;
}

const SLOTS = [0, 1, 2, 3] as const;

export function SakugaOtp(props: SakugaOtpProps): Child {
  const code = signal(untracked(() => props.value ?? ""));
  const verified = signal(false);
  const badgeMounted = signal(false);

  effect(() => {
    if (props.value !== undefined) {
      const clean = props.value.replace(/\D/g, "").slice(0, 4);
      if (clean !== untracked(code)) {
        code.set(clean);
      }
    }
  });
  const rowNode = signal<Node | null>(null);
  const inputNode = signal<Node | null>(null);
  const cellNodes: (Node | null)[] = [null, null, null, null];
  const { back, front } = useSakugaLayers();

  const slotSq = SLOTS.map(() => useSquashy({ k: 480, d: 13, wide: 0.25 }));
  const badgeSc = createSakugaSpring(0, 440, 12);
  const badgeScale = interpolate(badgeSc.value, {
    inputRange: [0, 2],
    outputRange: [0, 2],
    extrapolate: "clamp",
  });
  cleanup(() => badgeScale.dispose());
  let seq = 0;

  const hideBadge = () => {
    badgeSc.to(0, {
      restDisplacement: 0.04,
      restVelocity: 0.4,
      onComplete(finished) {
        if (finished && !verified()) badgeMounted.set(false);
      },
    });
  };

  const fireSlotHit = (i: number, nextCode: string) => {
    const anchor = createLayerAnchor(front);
    const c = anchor.point(cellNodes[i]);
    slotSq[i].squash.to(1, { from: 0.72 });
    slotSq[i].pop.to(1, { from: 1.18, stiffness: 340, damping: 12 });

    if (i < 2) {
      if (c.valid) {
        puff(c.x - 32, c.y - 32, { size: 9, n: 3, vx: -18, vy: -14, life: 0.21, layer: front });
        puff(c.x + 32, c.y - 32, { size: 9, n: 3, vx: 18, vy: -14, life: 0.21, layer: front });
        puff(c.x - 32, c.y + 32, { size: 9, n: 3, vx: -18, vy: 12, life: 0.21, layer: front });
        puff(c.x + 32, c.y + 32, { size: 9, n: 3, vx: 18, vy: 12, life: 0.21, layer: front });
        ticks(c.x, c.y - 34, { dir: -Math.PI / 2, n: 3, r: 6, len: 14, life: 0.25, layer: front });
        if (i === 1) sfx("ka", c.x - 6, c.y - 68, { size: 96, rot: -0.08, life: 0.34, layer: front });
      }
      triggerHaptic("light");
    } else if (i === 2) {
      const prevC = anchor.point(cellNodes[1]);
      if (prevC.valid && c.valid) {
        animeBolt(prevC.x, prevC.y, c.x, c.y, { width: 12, color: "pink", life: 0.32, layer: front });
      }
      if (c.valid) {
        animeBolt(c.x, c.y - 34, c.x + 48, c.y - 84, { width: 11, color: "lav", life: 0.32, layer: front });
        sfx("bachi", c.x + 4, c.y - 72, { size: 112, rot: -0.1, life: 0.38, layer: front });
      }
      triggerHaptic("medium");
    } else if (i === 3) {
      const r = anchor.point(rowNode());
      const rs = at(rowNode());
      verified.set(true);
      badgeMounted.set(true);
      badgeSc.to(1);
      for (let k = 0; k < 3; k++) {
        const a = anchor.point(cellNodes[k]);
        const b = anchor.point(cellNodes[k + 1]);
        if (a.valid && b.valid) {
          animeBolt(a.x, a.y, b.x, b.y, { width: 13, color: "pink", life: 0.38, layer: front });
        }
      }
      if (r.valid) {
        inkBurst(r.x, r.y, { r: 156, spikes: 18, life: 0.42, doubleLayer: true, layer: back });
        yutaponCubes(r.x, r.y, { n: 8, speed: 220, size: 11, life: 0.52, layer: front });
        sfx("don", r.x, r.y - 82, { size: 156, rot: -0.08, life: 0.72, layer: front });
        later(260, () => kira(r.x + r.w * 0.45, r.y - 26, { r: 16, life: 0.75, layer: front }));
      }
      if (rs.w > 0) {
        // Global frontLayer allowlist exception: full-screen speed lines (outer: 320, expanding to 400px on exit).
        focusLines(rs.x, rs.y, { rx: 140, ry: 54, outer: 320, n: 32, life: 0.36, layer: frontLayer });
      }
      triggerHaptic("heavy");
      props.onComplete?.(nextCode);
    }
  };

  const handleInput = (raw: string) => {
    const digits = raw.replace(/[^0-9]/g, "").slice(0, 4);
    const prev = code();
    code.set(digits);
    props.onChange?.(digits);
    if (digits.length < 4) {
      verified.set(false);
      hideBadge();
    }
    if (digits.length > prev.length) {
      fireSlotHit(digits.length - 1, digits);
    }
  };

  const simulateDemo = () => {
    const n = ++seq;
    code.set("");
    verified.set(false);
    hideBadge();
    const demoDigits = ["4", "8", "2", "9"];
    for (let i = 0; i < 4; i++) {
      later(i * 220, () => {
        if (n !== seq) return;
        const next = demoDigits.slice(0, i + 1).join("");
        code.set(next);
        fireSlotHit(i, next);
      });
    }
  };

  return (
    <SakugaLayerHost back={back} front={front} pad={OTP_PAD} style={props.style}>
      <View style={{ alignItems: "center", gap: 10 }} testID={props.testID}>
        <View
          ref={rowNode}
          onClick={() => inputNode()?.focus()}
          style={{ position: "relative", flexDirection: "row", gap: 10, cursor: "text" }}
        >
          {/* Hidden focused Input capturing numeric keystrokes without focus bounce */}
          <Input
            ref={inputNode}
            value={code()}
            keyboardType="numeric"
            accessibilityLabel="4-digit PIN code"
            onChange={handleInput}
            style={{
              position: "absolute",
              width: 1,
              height: 1,
              opacity: 0,
            }}
          />

          <Each of={SLOTS} key={(i) => i}>
            {(slot) => {
              const i = slot();
              const char = () => code()[i] ?? "";
              const filled = () => char().length > 0;
              return (
                <View
                  ref={(node) => {
                    cellNodes[i] = node;
                    slotSq[i].bind(node);
                  }}
                  style={{
                    width: 48,
                    height: 58,
                    borderWidth: sakugaTokens().borderWidth,
                    borderStyle: "solid",
                    borderColor: verified()
                      ? sakugaTokens().acc
                      : filled()
                        ? sakugaTokens().ink
                        : sakugaTokens().dim,
                    borderRadius: 12,
                    backgroundColor: sakugaTokens().card,
                    boxShadow: filled() ? sakugaTokens().shadow : "none",
                    alignItems: "center",
                    justifyContent: "center",
                  }}
                >
                  <Text
                    value={char() || "•"}
                    style={{
                      fontSize: 24,
                      fontWeight: "900",
                      color: filled() ? sakugaTokens().ink : sakugaTokens().track,
                    }}
                  />
                </View>
              );
            }}
          </Each>

          <If when={badgeMounted()}>
            <View
              ref={(node) => {
                bindMotion(node, { scale: badgeScale });
              }}
              pointerEvents="none"
              style={{
                position: "absolute",
                top: -14,
                right: -12,
                width: 28,
                height: 28,
                borderRadius: 14,
                backgroundColor: sakugaTokens().acc,
                borderWidth: 2.4,
                borderStyle: "solid",
                borderColor: sakugaTokens().ink,
                alignItems: "center",
                justifyContent: "center",
              }}
            >
              <SakugaIcon name="check" size={14} color="#ffffff" strokeWidth={3.6} />
            </View>
          </If>
        </View>

        <View
          role="button"
          focusable
          onClick={simulateDemo}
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
          <Text
            value="Auto-fill combo ▶"
            style={{ fontSize: 12, fontWeight: "700", color: sakugaTokens().ink }}
          />
        </View>
      </View>
    </SakugaLayerHost>
  );
}
