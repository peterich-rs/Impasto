import {
  Canvas,
  type Child,
  type Node,
  Text,
  View,
  bindMotion,
  cleanup,
  effect,
  invalidateCanvas,
  motionValue,
  signal,
  untracked,
  type StyleProp,
  type ViewStyle,
} from "impasto";
import {
  P,
  SakugaBackLayer,
  Spring,
  TAU,
  animeBolt,
  at,
  clamp,
  dialBackfire,
  inkBurst,
  later,
  puff,
  rnd,
  sakugaTokens,
  sfx,
  ticks,
  triggerHaptic,
  useSakugaBackLayer,
  useSakugaFrame,
  useSquashy,
  yutaponCubes,
} from "../core/index.ts";

const MIN_ANG = -124;
const MAX_ANG = 124;
const degToRad = (d: number) => ((d - 90) * Math.PI) / 180;
const valToAng = (v: number) => MIN_ANG + (clamp(v, 0, 2) / 2) * (MAX_ANG - MIN_ANG);

export interface SakugaDialProps {
  value?: number;
  defaultValue?: number;
  onChange?: (value: number) => void;
  testID?: string;
  style?: StyleProp<ViewStyle>;
}

export function SakugaDial(props: SakugaDialProps): Child {
  const initialVal = untracked(() => clamp(props.defaultValue ?? props.value ?? 0.4, 0, 2));
  const internal = signal(initialVal);
  const value = () => (props.value !== undefined ? clamp(props.value, 0, 2) : internal());

  const gaugeNode = signal<Node | null>(null);
  const dialCanvasNode = signal<Node | null>(null);
  const back = useSakugaBackLayer();

  const ang = new Spring(valToAng(initialVal), 260, 14);
  const gaugeSq = useSquashy({ k: 520, d: 14, wide: 0.2 });
  const shakeX = motionValue(0);
  const shakeY = motionValue(0);
  cleanup(() => {
    shakeY.dispose();
    shakeX.dispose();
  });

  effect(() => {
    const node = gaugeNode();
    if (!node) return;
    return bindMotion(node, {
      translateX: shakeX,
      translateY: shakeY,
      scaleX: gaugeSq.scaleX,
      scaleY: gaugeSq.scaleY,
    });
  });

  const redrawDial = () => {
    const node = untracked(dialCanvasNode);
    if (node) invalidateCanvas(node);
  };

  let trailAng = ang.x;
  let elapsed = 0;
  let fxAcc = 0;
  let burstShake = 0;
  let burstCd = 0;
  let dragging = false;
  let seq = 0;

  const wake = useSakugaFrame((dt) => {
    elapsed += dt;
    burstShake = Math.max(0, burstShake - dt * 2.2);
    burstCd = Math.max(0, burstCd - dt);

    const a = ang.step(dt);
    trailAng += (a - trailAng) * Math.min(1, dt * 11);

    const v = value();
    const hotness = clamp((v - 1.1) / 0.9);
    const shakeAmp = hotness * 3.2 + burstShake * 5.5;
    const jx = shakeAmp > 0.15 ? Math.sin(elapsed * 68) * shakeAmp : 0;
    const jy = shakeAmp > 0.15 ? Math.cos(elapsed * 74) * shakeAmp * 0.7 : 0;
    shakeX.set(jx);
    shakeY.set(jy);

    const springSettled =
      ang.isSettled(0.1, 0.5) &&
      Math.abs(a - trailAng) <= 0.2;
    if (springSettled) {
      ang.snap(ang.to);
      trailAng = ang.to;
    }

    if (Math.abs(ang.v) > 0.5 || Math.abs(a - trailAng) > 0.2 || hotness > 0.05 || springSettled) {
      redrawDial();
    }

    // Live escalating RPM sparks, lightning & steam when above Turbo threshold!
    if (v >= 1.45) {
      fxAcc += dt * (v >= 1.95 ? 7.5 : 3.2);
      if (fxAcc >= 1) {
        fxAcc -= 1;
        const c = at(gaugeNode());
        if (c.w > 0) {
          const rad = degToRad(a);
          const tipX = c.x + Math.cos(rad) * 58;
          const tipY = c.y + 14 + Math.sin(rad) * 58;
          ticks(tipX, tipY, { dir: rad, n: 2, r: 8, len: 14, life: 0.2 });
          if (v >= 1.9) {
            animeBolt(tipX, tipY, tipX + rnd(-55, 55), tipY - rnd(20, 65), {
              width: 9,
              color: "pink",
              life: 0.22,
            });
          } else {
            puff(c.x + rnd(-64, 64), c.y - 42, { size: 7, n: 2, vy: -24, life: 0.34 });
          }
        }
      }
    }
    return !springSettled || burstShake > 0 || burstCd > 0 || hotness > 0.05 || v >= 1.45;
  });

  if (initialVal > 1.1) {
    wake();
  }

  const fireOverdriveBurst = () => {
    if (burstCd > 0) return;
    burstCd = 0.55;
    burstShake = 1.0;
    gaugeSq.squash.to(1, { from: 0.78 });
    gaugeSq.pop.to(1, { from: 1.16, stiffness: 360, damping: 13 });
    wake();
    const c = at(gaugeNode());
    if (c.w > 0) {
      inkBurst(c.x, c.y + 8, { r: 126, spikes: 16, life: 0.42, doubleLayer: true, layer: back });
      dialBackfire(c.x, c.y + 8, 74, { life: 0.44, big: true });
      yutaponCubes(c.x, c.y + 8, { n: 8, speed: 240, size: 12.5, life: 0.52 });
      sfx("dododo", c.x, c.y - 84, { size: 152, rot: -0.08, life: 0.62 });
    }
    triggerHaptic("heavy");
  };

  const setVal = (nextRaw: number) => {
    const prev = value();
    const next = Math.round(clamp(nextRaw, 0, 2) * 10) / 10;
    internal.set(next);
    ang.to = valToAng(next);
    wake();
    redrawDial();
    props.onChange?.(next);

    const c = at(gaugeNode());
    if (next >= 2.0 && prev < 2.0) {
      fireOverdriveBurst();
    } else if (next >= 1.6 && prev < 1.6 && c.w > 0) {
      sfx("buon", c.x + 12, c.y - 72, { size: 118, rot: -0.08, life: 0.44 });
      triggerHaptic("medium");
    } else if (Math.abs(next - prev) >= 0.4 && c.w > 0) {
      sfx("byun", c.x - 10, c.y - 68, { size: 96, rot: -0.1, life: 0.34 });
      triggerHaptic("light");
    }
  };

  const simulateOverdrive = () => {
    const id = ++seq;
    setVal(0.4);
    later(120, () => {
      if (id === seq) setVal(1.4);
    });
    later(320, () => {
      if (id === seq) setVal(1.8);
    });
    later(540, () => {
      if (id === seq) setVal(2.0);
    });
  };

  const valFromScenePoint = (sx: number, syPos: number) => {
    const r = gaugeNode()?.sceneRect();
    if (!r || r.width <= 0) return value();
    const dx = sx - (r.x + r.width * 0.5);
    const dy = syPos - (r.y + r.height * 0.59);
    let deg = (Math.atan2(dy, dx) * 180) / Math.PI + 90;
    if (deg > 180) deg -= 360;
    const u = clamp((deg - MIN_ANG) / (MAX_ANG - MIN_ANG));
    return Math.round(u * 20) / 10;
  };

  const readoutText = () => {
    const v = value();
    const label = v >= 2.0 ? "MAX" : v >= 1.5 ? "Turbo" : v >= 0.9 ? "Rev" : "Calm";
    return `${v.toFixed(1)} · ${label}`;
  };

  return (
    <SakugaBackLayer layer={back} style={props.style}>
      <View style={{ width: 210, alignItems: "center", gap: 10 }} testID={props.testID}>
        <View
          ref={gaugeNode}
          role="slider"
          focusable
          accessibilityLabel="Overdrive dial"
          accessibilityValue={readoutText()}
          dragClaim="free"
          recognizers={{ drag: "free" }}
          onPointerDown={(e) => {
            dragging = true;
            seq++;
            setVal(valFromScenePoint(e.sceneX, e.sceneY));
          }}
          onDragBy={(_dx, _dy, e) => {
            if (!dragging || !("sceneX" in e)) return;
            setVal(valFromScenePoint(e.sceneX, e.sceneY));
          }}
          onDragEnd={() => {
            dragging = false;
          }}
          onPointerUp={() => {
            dragging = false;
          }}
          onKeyDown={(e) => {
            if (e.key === "ArrowRight" || e.key === "ArrowUp") {
              e.preventDefault();
              setVal(value() + 0.2);
            } else if (e.key === "ArrowLeft" || e.key === "ArrowDown") {
              e.preventDefault();
              setVal(value() - 0.2);
            }
          }}
          style={{
            position: "relative",
            width: 176,
            height: 148,
            cursor: "grab",
          }}
        >
          <Canvas
            ref={dialCanvasNode}
            pointerEvents="none"
            style={{ width: 176, height: 148 }}
            draw={(ctx) => {
              const cx = 88;
              const cy = 88;
              const R = 74;
              const curAng = ang.x;
              const v = value();

              ctx.clearRect(0, 0, 176, 148);

              // Lavender outer shadow arc
              ctx.beginPath();
              ctx.arc(cx - 2, cy + 3, R + 2, degToRad(MIN_ANG), degToRad(-55));
              ctx.strokeStyle = P.shade;
              ctx.lineWidth = 11;
              ctx.lineCap = "round";
              ctx.stroke();

              // Dial face
              ctx.beginPath();
              ctx.arc(cx, cy, R, 0, TAU);
              ctx.fillStyle = P.fill;
              ctx.fill();

              // Filling redline arc above 1.2
              if (v > 1.15) {
                const redStart = valToAng(1.2);
                const redEnd = Math.max(redStart + 2, curAng);
                ctx.beginPath();
                ctx.arc(cx, cy, R - 7, degToRad(redStart), degToRad(redEnd));
                ctx.strokeStyle = P.accent;
                ctx.lineWidth = 14;
                ctx.lineCap = "butt";
                ctx.stroke();
              }

              // 3-layer needle smear fan when sweeping fast
              const lag = curAng - trailAng;
              if (Math.abs(lag) > 4) {
                const cols = ["#e3e0ff", "#c6c1ff", "#a49ef8"];
                for (let s = 0; s < 3; s++) {
                  const a0 = trailAng + lag * (s / 3);
                  const a1 = curAng;
                  ctx.beginPath();
                  ctx.moveTo(cx, cy);
                  ctx.arc(cx, cy, 60, degToRad(Math.min(a0, a1)), degToRad(Math.max(a0, a1)));
                  ctx.closePath();
                  ctx.fillStyle = cols[s];
                  ctx.fill();
                }
              }

              // 25 tachometer ticks
              ctx.strokeStyle = P.ink;
              ctx.lineCap = "round";
              for (let i = 0; i <= 24; i++) {
                const a = MIN_ANG + (i / 24) * (MAX_ANG - MIN_ANG);
                const rad = degToRad(a);
                const major = i % 4 === 0;
                const r0 = R - (major ? 14 : 8);
                const r1 = R - 2;
                ctx.lineWidth = major ? 2.8 : 1.7;
                ctx.beginPath();
                ctx.moveTo(cx + Math.cos(rad) * r0, cy + Math.sin(rad) * r0);
                ctx.lineTo(cx + Math.cos(rad) * r1, cy + Math.sin(rad) * r1);
                ctx.stroke();
              }

              // Outer bezel arc
              ctx.beginPath();
              ctx.arc(cx, cy, R, degToRad(MIN_ANG), degToRad(MAX_ANG));
              ctx.strokeStyle = P.ink;
              ctx.lineWidth = 3.4;
              ctx.lineCap = "round";
              ctx.stroke();

              // High-RPM redline vibration ghost needle
              const jitter = v >= 1.5 ? Math.sin(elapsed * 85) * (v >= 1.95 ? 7 : 3.5) : 0;
              if (v >= 1.5) {
                ctx.save();
                ctx.translate(cx, cy);
                ctx.rotate(((curAng + jitter * 1.4) * Math.PI) / 180);
                ctx.beginPath();
                ctx.moveTo(-4, 6);
                ctx.lineTo(0, -60);
                ctx.lineTo(4, 6);
                ctx.closePath();
                ctx.fillStyle = P.accent;
                ctx.fill();
                ctx.restore();
              }

              // Primary needle + hub
              ctx.save();
              ctx.translate(cx, cy);
              ctx.rotate(((curAng + jitter * 0.4) * Math.PI) / 180);
              ctx.beginPath();
              ctx.moveTo(-5, 10);
              ctx.lineTo(0, -60);
              ctx.lineTo(5, 10);
              ctx.closePath();
              ctx.fillStyle = P.ink;
              ctx.fill();
              ctx.beginPath();
              ctx.arc(0, 0, 9.5, 0, TAU);
              ctx.fill();
              ctx.restore();
            }}
          />

          <View
            pointerEvents="none"
            style={{
              position: "absolute",
              left: 0,
              right: 0,
              bottom: 12,
              alignItems: "center",
            }}
          >
            <Text
              value={readoutText()}
              style={{
                fontSize: 15,
                fontWeight: "900",
                color: value() >= 1.6 ? sakugaTokens().acc : sakugaTokens().ink,
              }}
            />
          </View>
        </View>

        <View style={{ flexDirection: "row", gap: 6 }}>
          <View
            role="button"
            focusable
            onClick={() => {
              seq++;
              setVal(0.4);
            }}
            style={{
              paddingTop: 5,
              paddingBottom: 5,
              paddingLeft: 10,
              paddingRight: 10,
              borderWidth: 2,
              borderStyle: "solid",
              borderColor: sakugaTokens().ink,
              borderRadius: 9,
              backgroundColor: sakugaTokens().card,
              cursor: "pointer",
            }}
          >
            <Text value="Calm" style={{ fontSize: 11.5, fontWeight: "700", color: sakugaTokens().ink }} />
          </View>
          <View
            role="button"
            focusable
            onClick={() => {
              seq++;
              setVal(1.8);
            }}
            style={{
              paddingTop: 5,
              paddingBottom: 5,
              paddingLeft: 10,
              paddingRight: 10,
              borderWidth: 2,
              borderStyle: "solid",
              borderColor: sakugaTokens().ink,
              borderRadius: 9,
              backgroundColor: sakugaTokens().card,
              cursor: "pointer",
            }}
          >
            <Text value="Turbo" style={{ fontSize: 11.5, fontWeight: "700", color: sakugaTokens().ink }} />
          </View>
          <View
            role="button"
            focusable
            onClick={simulateOverdrive}
            style={{
              paddingTop: 5,
              paddingBottom: 5,
              paddingLeft: 10,
              paddingRight: 10,
              borderWidth: 2,
              borderStyle: "solid",
              borderColor: sakugaTokens().acc,
              borderRadius: 9,
              backgroundColor: sakugaTokens().card,
              cursor: "pointer",
            }}
          >
            <Text value="Overdrive ▶" style={{ fontSize: 11.5, fontWeight: "800", color: sakugaTokens().acc }} />
          </View>
        </View>
      </View>
    </SakugaBackLayer>
  );
}
