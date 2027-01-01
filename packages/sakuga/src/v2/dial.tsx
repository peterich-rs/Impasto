import {
  type AnimationHandle,
  Canvas,
  type Child,
  type Node,
  type OffscreenCanvas,
  type ScrollController,
  Text,
  View,
  cleanup,
  effect,
  signal,
  untracked,
  type StyleProp,
  type ViewStyle,
} from "impasto";
import { bindMotion, keyframes, loop, motionValue, parallel, play, sequence } from "impasto/motion";
import { createOffscreenCanvas, invalidateCanvas } from "impasto/canvas";
import {
  P,
  SakugaLayerHost,
  type SakugaPad,
  Spring,
  TAU,
  animeBolt,
  atInLayer,
  clamp,
  dialBackfire,
  inkBurst,
  isCalm,
  later,
  onPaletteInvalidated,
  puff,
  rnd,
  sakugaTokens,
  sfx,
  ticks,
  triggerHaptic,
  useSakugaFrame,
  useSakugaLayers,
  useSquashy,
  yutaponCubes,
} from "../core/index.ts";
import { useScrollVisibility } from "../core/visibility.ts";

const DIAL_PAD: SakugaPad = { top: 210, right: 220, bottom: 240, left: 220 };

const MIN_ANG = -124;
const MAX_ANG = 124;
const DIAL_W = 176;
const DIAL_H = 148;
const DIAL_CX = 88;
const DIAL_CY = 88;
const DIAL_R = 74;
const degToRad = (d: number) => ((d - 90) * Math.PI) / 180;
const valToAng = (v: number) => MIN_ANG + (clamp(v, 0, 2) / 2) * (MAX_ANG - MIN_ANG);

const dialBezelCache = new Map<number, OffscreenCanvas>();

function clearDialBezelCache(): void {
  for (const off of dialBezelCache.values()) {
    off.dispose();
  }
  dialBezelCache.clear();
}

onPaletteInvalidated(clearDialBezelCache);

function getDialBezelOverlay(pixelRatio: number): OffscreenCanvas {
  const scale = Math.max(1, Math.min(3, Math.round(pixelRatio || 1)));
  const cached = dialBezelCache.get(scale);
  if (cached) return cached;
  const off = createOffscreenCanvas(DIAL_W * scale, DIAL_H * scale);
  const ctx = off.getContext("2d");
  ctx.scale(scale, scale);

  // 25 tachometer ticks
  ctx.strokeStyle = P.ink;
  ctx.lineCap = "round";
  for (let i = 0; i <= 24; i++) {
    const a = MIN_ANG + (i / 24) * (MAX_ANG - MIN_ANG);
    const rad = degToRad(a);
    const major = i % 4 === 0;
    const r0 = DIAL_R - (major ? 14 : 8);
    const r1 = DIAL_R - 2;
    ctx.lineWidth = major ? 2.8 : 1.7;
    ctx.beginPath();
    ctx.moveTo(DIAL_CX + Math.cos(rad) * r0, DIAL_CY + Math.sin(rad) * r0);
    ctx.lineTo(DIAL_CX + Math.cos(rad) * r1, DIAL_CY + Math.sin(rad) * r1);
    ctx.stroke();
  }

  // Outer bezel arc
  ctx.beginPath();
  ctx.arc(DIAL_CX, DIAL_CY, DIAL_R, degToRad(MIN_ANG), degToRad(MAX_ANG));
  ctx.strokeStyle = P.ink;
  ctx.lineWidth = 3.4;
  ctx.lineCap = "round";
  ctx.stroke();

  off.commit();
  dialBezelCache.set(scale, off);
  return off;
}

export interface SakugaDialProps {
  value?: number;
  defaultValue?: number;
  onChange?: (value: number) => void;
  scrollController?: ScrollController;
  testID?: string;
  style?: StyleProp<ViewStyle>;
}

export function SakugaDial(props: SakugaDialProps): Child {
  const initialVal = untracked(() => clamp(props.defaultValue ?? props.value ?? 0.4, 0, 2));
  const internal = signal(initialVal);
  const value = () => (props.value !== undefined ? clamp(props.value, 0, 2) : internal());

  const gaugeNode = signal<Node | null>(null);
  const dialCanvasNode = signal<Node | null>(null);
  const { back, front } = useSakugaLayers();
  const visible = useScrollVisibility(gaugeNode, () => props.scrollController, 0);

  const ang = new Spring(valToAng(initialVal), 260, 14);
  const gaugeSq = useSquashy({ k: 520, d: 14, wide: 0.2 });
  const shakeX = motionValue(0);
  const shakeY = motionValue(0);
  let shakeHandle: AnimationHandle | null = null;
  let shakeKey = "off";

  const stopShake = (reset = true) => {
    if (shakeHandle) {
      shakeHandle.stop();
      shakeHandle = null;
    }
    if (reset && shakeKey !== "off") {
      shakeX.set(0);
      shakeY.set(0);
    }
    shakeKey = "off";
  };

  const makeShakeLoop = (amp: number) =>
    loop(
      parallel(
        keyframes(shakeX, [0, amp, -amp, amp * 0.85, -amp * 0.85, 0], { duration: 184 }),
        keyframes(shakeY, [amp * 0.7, -amp * 0.7, amp * 0.6, -amp * 0.6, amp * 0.7], {
          duration: 170,
        }),
      ),
    );

  const syncShake = (steadyAmp: number, burst = false) => {
    if (!untracked(visible) || isCalm() || (!burst && steadyAmp <= 0.15)) {
      stopShake(true);
      return;
    }
    const key = burst ? `burst:${steadyAmp.toFixed(2)}` : steadyAmp.toFixed(2);
    if (!burst && shakeKey === key && shakeHandle) return;
    stopShake(false);
    shakeKey = key;
    if (burst) {
      const peak = steadyAmp + 5.5;
      const mid = steadyAmp + 2.6;
      const burstSpec = parallel(
        keyframes(shakeX, [0, peak, -peak, mid, -mid, steadyAmp, 0], { duration: 420 }),
        keyframes(shakeY, [peak * 0.7, -peak * 0.7, mid * 0.65, -mid * 0.65, 0], {
          duration: 420,
        }),
      );
      shakeHandle = play(steadyAmp > 0.15 ? sequence(burstSpec, makeShakeLoop(steadyAmp)) : burstSpec);
    } else {
      shakeHandle = play(makeShakeLoop(steadyAmp));
    }
  };

  cleanup(() => {
    stopShake(false);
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
  let burstCd = 0;
  let dragging = false;
  let seq = 0;
  cleanup(() => { seq++; });

  const wake = useSakugaFrame((dt) => {
    if (!visible()) {
      ang.snap(ang.to);
      trailAng = ang.to;
      burstCd = 0;
      redrawDial();
      return false;
    }
    elapsed += dt;
    burstCd = Math.max(0, burstCd - dt);

    const a = ang.step(dt);
    trailAng += (a - trailAng) * Math.min(1, dt * 11);

    const v = value();
    const springSettled =
      ang.isSettled(0.1, 0.5) &&
      Math.abs(a - trailAng) <= 0.2;
    if (springSettled) {
      ang.snap(ang.to);
      trailAng = ang.to;
    }

    if (Math.abs(ang.v) > 0.5 || Math.abs(a - trailAng) > 0.2 || v >= 1.5 || springSettled) {
      redrawDial();
    }

    // Live escalating RPM sparks, lightning & steam when above Turbo threshold!
    if (v >= 1.45) {
      fxAcc += dt * (v >= 1.95 ? 7.5 : 3.2);
      if (fxAcc >= 1) {
        fxAcc -= 1;
        const c = atInLayer(gaugeNode(), front);
        if (c.valid && c.w > 0) {
          const rad = degToRad(a);
          const tipX = c.x + Math.cos(rad) * 58;
          const tipY = c.y + 14 + Math.sin(rad) * 58;
          ticks(tipX, tipY, { dir: rad, n: 2, r: 8, len: 14, life: 0.2, layer: front });
          if (v >= 1.9) {
            animeBolt(tipX, tipY, tipX + rnd(-55, 55), tipY - rnd(20, 65), {
              width: 9,
              color: "pink",
              life: 0.22,
              layer: front,
            });
          } else {
            puff(c.x + rnd(-64, 64), c.y - 42, { size: 7, n: 2, vy: -24, life: 0.34, layer: front });
          }
        }
      }
    }
    return !springSettled || burstCd > 0 || v >= 1.45;
  });

  effect(() => {
    const vis = visible();
    const v = value();
    const steadyAmp = clamp((v - 1.1) / 0.9) * 3.2;
    if (!vis) {
      stopShake(true);
      return;
    }
    if (shakeKey !== `burst:${steadyAmp.toFixed(2)}`) {
      syncShake(steadyAmp, false);
    }
    if (v >= 1.45) wake();
  });

  const fireOverdriveBurst = () => {
    if (burstCd > 0) return;
    burstCd = 0.55;
    const hotness = clamp((value() - 1.1) / 0.9);
    syncShake(hotness * 3.2, true);
    gaugeSq.squash.to(1, { from: 0.78 });
    gaugeSq.pop.to(1, { from: 1.16, stiffness: 360, damping: 13 });
    wake();
    const c = atInLayer(gaugeNode(), front);
    if (c.valid && c.w > 0) {
      inkBurst(c.x, c.y + 8, { r: 126, spikes: 16, life: 0.42, doubleLayer: true, layer: back });
      dialBackfire(c.x, c.y + 8, 74, { life: 0.44, big: true, layer: front });
      yutaponCubes(c.x, c.y + 8, { n: 8, speed: 240, size: 12.5, life: 0.52, layer: front });
      sfx("dododo", c.x, c.y - 84, { size: 152, rot: -0.08, life: 0.62, layer: front });
    }
    triggerHaptic("heavy");
  };

  const setVal = (nextRaw: number) => {
    const prev = value();
    const next = Math.round(clamp(nextRaw, 0, 2) * 10) / 10;
    internal.set(next);
    ang.to = valToAng(next);
    wake();
    props.onChange?.(next);
    if (!visible()) return;
    redrawDial();

    const c = atInLayer(gaugeNode(), front);
    if (next >= 2.0 && prev < 2.0) {
      fireOverdriveBurst();
    } else if (next >= 1.6 && prev < 1.6 && c.valid && c.w > 0) {
      sfx("buon", c.x + 12, c.y - 72, { size: 118, rot: -0.08, life: 0.44, layer: front });
      triggerHaptic("medium");
    } else if (Math.abs(next - prev) >= 0.4 && c.valid && c.w > 0) {
      sfx("byun", c.x - 10, c.y - 68, { size: 96, rot: -0.1, life: 0.34, layer: front });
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
    <SakugaLayerHost back={back} front={front} pad={DIAL_PAD} style={props.style}>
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
            deferWhenOffscreen={false}
            ref={dialCanvasNode}
            pointerEvents="none"
            style={{ width: 176, height: 148 }}
            draw={(ctx, size) => {
              const cx = DIAL_CX;
              const cy = DIAL_CY;
              const R = DIAL_R;
              const curAng = ang.x;
              const v = value();

              ctx.clearRect(0, 0, DIAL_W, DIAL_H);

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

              // Cached 25 tachometer ticks + outer bezel arc
              ctx.drawImage(getDialBezelOverlay(size.pixelRatio), 0, 0, DIAL_W, DIAL_H);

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
    </SakugaLayerHost>
  );
}
