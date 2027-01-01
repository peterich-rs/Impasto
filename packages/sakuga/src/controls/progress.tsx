import {
  type AnimationHandle,
  Canvas,
  type Child,
  type Node,
  type ScrollController,
  Text,
  View,
  cleanup,
  effect,
  signal,
  untracked,
  type StyleProp,
  type ViewStyle,
  windowMetrics,
} from "impasto";
import { bindMotion, keyframes, motionValue, play, timing } from "impasto/motion";
import { Path2D, invalidateCanvas } from "impasto/canvas";
import {
  P,
  SakugaLayerHost,
  type SakugaPad,
  Spring,
  atInLayer,
  blob,
  burst,
  clamp,
  createSakugaSpring,
  isCalm,
  lerp,
  lines,
  puff,
  rnd,
  sakugaTokens,
  sfx,
  shape,
  shards,
  ticks,
  triggerHaptic,
  useSakugaFrame,
  useSakugaLayers,
} from "../core/index.ts";
import { useScrollVisibility } from "../core/visibility.ts";

const PROGRESS_PAD: SakugaPad = { top: 200, right: 210, bottom: 240, left: 200 };

// Precompute the surged demo load curve once so fillScale runs on a native MotionTimeline
// instead of calling MotionValue.set() from JS every frame.
const DEMO_CURVE: readonly { timeMs: number; value: number }[] = (() => {
  const pts: { timeMs: number; value: number }[] = [{ timeMs: 0, value: 0 }];
  let t = 0;
  let g = 0;
  let cur = 0;
  const dt = 1 / 60;
  while (cur < 0.999 && t < 12) {
    t += dt;
    g = Math.min(1, g + dt * (0.14 + 0.115 * Math.sin(t * 2.1) + 0.07 * Math.sin(t * 4.7)));
    cur = Math.min(g, cur + dt * clamp((g - cur) * 3, 0.12, 0.9));
    if (pts.length === 0 || t * 1000 - pts[pts.length - 1].timeMs >= 260) {
      pts.push({ timeMs: Math.round(t * 1000), value: cur });
    }
  }
  pts.push({ timeMs: Math.round(t * 1000) + 16, value: 1 });
  return pts;
})();

function buildDemoTimeline(fillScale: ReturnType<typeof motionValue>, fromP: number): AnimationHandle | null {
  const startP = clamp(fromP);
  if (startP >= 0.999) return null;
  let idx = 0;
  while (idx < DEMO_CURVE.length - 1 && DEMO_CURVE[idx + 1].value <= startP) {
    idx += 1;
  }
  const baseMs = DEMO_CURVE[idx].timeMs;
  const endMs = DEMO_CURVE[DEMO_CURVE.length - 1].timeMs;
  const duration = Math.max(80, endMs - baseMs);
  const stops: { offset: number; value: number; easing: "linear" }[] = [
    { offset: 0, value: startP, easing: "linear" },
  ];
  for (let i = idx + 1; i < DEMO_CURVE.length; i++) {
    const offset = clamp((DEMO_CURVE[i].timeMs - baseMs) / duration);
    if (offset > stops[stops.length - 1].offset) {
      stops.push({ offset, value: DEMO_CURVE[i].value, easing: "linear" });
    }
  }
  if (stops[stops.length - 1].offset < 1) {
    stops.push({ offset: 1, value: 1, easing: "linear" });
  }
  return play(keyframes(fillScale, stops, { duration }), { startPolicy: "absoluteTime" });
}

const LOBES: readonly (readonly [number, number, number])[] = [
  [0, -0.95, 1],
  [0.78, -0.55, 0.74],
  [-0.72, -0.78, 0.72],
  [0.36, -1.7, 0.7],
  [-0.4, -1.62, 0.62],
  [1.1, -1.32, 0.52],
  [-1.18, -0.28, 0.52],
  [0.62, 0.3, 0.5],
  [-0.86, 0.5, 0.52],
  [-1.5, 0.82, 0.38],
  [-2.05, 1.0, 0.24],
  [0.16, 0.72, 0.4],
];

export interface SakugaProgressHandle {
  set(value: number, instant?: boolean): void;
  reset(): void;
}

export interface SakugaProgressProps {
  value?: number;
  label?: string;
  doneLabel?: string;
  demo?: boolean;
  width?: number;
  onDone?: () => void;
  onReady?: (handle: SakugaProgressHandle) => void;
  scrollController?: ScrollController;
  testID?: string;
  style?: StyleProp<ViewStyle>;
}

export function SakugaProgress(props: SakugaProgressProps): Child {
  const boxNode = signal<Node | null>(null);
  const barNode = signal<Node | null>(null);
  const fillNode = signal<Node | null>(null);
  const tagWrapNode = signal<Node | null>(null);
  const fillScale = motionValue(0);
  const tagScale = createSakugaSpring(1, 500, 13);
  let fillHandle: AnimationHandle | null = null;
  const stopFillTimeline = () => {
    if (fillHandle) {
      fillHandle.stop();
      fillHandle = null;
    }
  };
  cleanup(() => {
    stopFillTimeline();
    fillScale.dispose();
  });
  effect(() => {
    const node = fillNode();
    if (node) return bindMotion(node, { scaleX: fillScale });
  });
  effect(() => {
    const node = tagWrapNode();
    if (node) return bindMotion(node, { scale: tagScale.value });
  });
  const pctLabel = signal("0%");
  const { back, front } = useSakugaLayers();
  const visible = useScrollVisibility(boxNode, () => props.scrollController, 80);

  let p = 0;
  let goal = 0;
  let isDone = false;
  let doneAt = 0;
  let said = false;
  let t = 0;
  let acc = 0;
  let spd = 0;
  let lastPct = "0%";

  const lobes = LOBES.map(([x, y, r], i) => ({
    x,
    y,
    r,
    ph: rnd(6.28),
    w: rnd(1.4, 2.6),
    i,
  }));
  const pebbles = [0.14, 0.31, 0.5, 0.69, 0.87].map((u) => {
    const s = rnd(3.4, 5.6);
    const path = new Path2D();
    [
      [-1, 0.4],
      [-0.5, -0.8],
      [0.5, -1],
      [1, 0.1],
      [0.3, 0.9],
    ].forEach(([x, y], idx) => {
      const px = x * rnd(0.8, 1.2) * s;
      const py = y * rnd(0.8, 1.2) * s;
      if (idx === 0) path.moveTo(px, py);
      else path.lineTo(px, py);
    });
    path.closePath();
    return {
      u,
      s,
      ph: rnd(6.28),
      rot: rnd(-0.5, 0.5),
      lift: new Spring(0, 70, 7),
      path,
    };
  });

  const sizeSp = new Spring(0, 90, 13);
  const lagSp = new Spring(0, 120, 16);
  const ckSp = new Spring(0, 260, 13);
  const restSp = new Spring(0, 160, 14);

  const clearState = () => {
    isDone = false;
    doneAt = 0;
    said = false;
  };

  const fxCanvasNode = signal<Node | null>(null);
  const redrawFx = () => {
    const node = untracked(fxCanvasNode);
    if (node) invalidateCanvas(node);
  };

  const checkVisible = (): boolean => {
    if (props.scrollController) return visible();
    const rect = boxNode()?.sceneRect();
    const vh = windowMetrics().height || 900;
    return Boolean(rect && rect.width > 0 && rect.y + rect.height > -80 && rect.y < vh + 80);
  };

  let demoWatchTimer: ReturnType<typeof setTimeout> | null = null;
  let mounted = true;

  const stopDemoWatch = () => {
    if (demoWatchTimer !== null) {
      clearTimeout(demoWatchTimer);
      demoWatchTimer = null;
    }
  };

  const scheduleDemoWatch = () => {
    if (props.scrollController || !mounted || !props.demo || demoWatchTimer !== null) return;
    demoWatchTimer = setTimeout(() => {
      demoWatchTimer = null;
      if (!mounted || !props.demo) return;
      if (checkVisible()) {
        wake();
      } else {
        scheduleDemoWatch();
      }
    }, 250);
  };

  cleanup(() => {
    mounted = false;
    stopDemoWatch();
  });

  const ensureDemoFill = () => {
    if (!props.demo || isDone || fillHandle) return;
    if (isCalm()) {
      fillScale.set(1);
      p = 1;
      return;
    }
    fillHandle = buildDemoTimeline(fillScale, p);
  };

  const wake = useSakugaFrame((dt) => {
    t += dt;
    const vis = checkVisible();

    if (props.demo && !vis) {
      stopFillTimeline();
      scheduleDemoWatch();
      return false;
    }
    stopDemoWatch();
    if (props.demo && !isDone) {
      ensureDemoFill();
    }

    const was = p;
    const live = clamp(fillScale.get());
    if (!isDone) {
      p = live;
    }
    spd = lerp(spd, dt > 0 ? (p - was) / dt : 0, Math.min(1, dt * 8));

    const barW = props.width ?? 280;
    const done = isDone;
    const localLead = 4 + (barW - 8) * p;

    let overlaySpringsMoving = false;
    for (const q of pebbles) {
      const px = barW > 0 ? barW * q.u : 0;
      q.lift.to = !done && barW > 0 && localLead > px - 16 ? 1 : 0;
      q.lift.step(dt);
      if (q.lift.isSettled(0.005, 0.02)) {
        q.lift.snap(q.lift.to);
      } else {
        overlaySpringsMoving = true;
      }
    }

    restSp.to = done ? 1 : 0;
    restSp.step(dt);
    if (restSp.isSettled(0.005, 0.02)) restSp.snap(restSp.to);
    else overlaySpringsMoving = true;

    sizeSp.to = done || p < 0.015 ? 0 : 10 + 25 * Math.sqrt(p);
    sizeSp.step(dt);
    if (sizeSp.isSettled(0.05, 0.2)) sizeSp.snap(sizeSp.to);
    else overlaySpringsMoving = true;

    lagSp.to = spd;
    lagSp.step(dt);
    if (lagSp.isSettled(0.005, 0.02)) lagSp.snap(lagSp.to);
    else overlaySpringsMoving = true;

    ckSp.to = done ? 1 : 0;
    ckSp.step(dt);
    if (ckSp.isSettled(0.005, 0.02)) ckSp.snap(ckSp.to);
    else overlaySpringsMoving = true;

    if (!isDone && vis && barW > 0) {
      let cachedBar: ReturnType<typeof atInLayer> | null = null;
      const getBar = () => (cachedBar ??= atInLayer(barNode(), front));
      if (p > 0.06 && spd > 0.02) {
        acc += dt * (4 + spd * 60);
        while (acc > 1) {
          acc -= 1;
          const b = getBar();
          if (!b.valid || b.w <= 0) break;
          const L = b.x - b.w / 2;
          const lead = L + 4 + (b.w - 8) * p;
          const top = b.y - b.h / 2;
          const S = 10 + 25 * Math.sqrt(p);
          if (Math.random() < 0.5) {
            puff(lead - S * rnd(0.9, 1.6), top - S * rnd(0.1, 0.9), {
              size: rnd(3, 5.5) + p * 3,
              n: 2,
              vx: -rnd(40, 90),
              vy: rnd(-12, 4),
              life: rnd(0.4, 0.7),
              layer: front,
            });
          } else {
            lines(lead - S * 1.4, top - S * rnd(0.2, 1.3), {
              n: 1,
              dir: Math.PI,
              len: 30 + spd * 160,
              spread: 3,
              life: 0.3,
              layer: front,
            });
          }
          if (Math.random() < 0.16) {
            ticks(lead + S * 1.1, top - S * 1.5, {
              dir: -0.7,
              n: 3,
              r: 4,
              len: 8,
              life: 0.35,
              layer: front,
            });
          }
        }
      }
      if (!said && p > 0.3 && p < 0.9) {
        const b = getBar();
        if (b.valid && b.w > 0) {
          said = true;
          const L = b.x - b.w / 2;
          const top = b.y - b.h / 2;
          sfx("gogo", b.x - 34, top - 66, { size: 150, rot: -0.1, life: 2.9, layer: front });
          ticks(b.x + 52, top - 84, { dir: -0.5, n: 2, r: 4, len: 10, life: 0.6, layer: front });
          ticks(L + 8, top - 40, {
            dir: Math.PI + 0.3,
            n: 2,
            r: 4,
            len: 10,
            life: 0.6,
            layer: front,
          });
        }
      }
    }

    const canComplete = props.demo || goal >= 1;
    if (!isDone && canComplete && p >= 0.999) {
      p = 1;
      isDone = true;
      doneAt = t;
      stopFillTimeline();
      fillScale.set(1);
      const b = atInLayer(barNode(), front);
      const R = b.x + b.w / 2;
      const top = b.y - b.h / 2;
      if (vis && b.valid && b.w > 0) {
        burst(R - 74, b.y, { r: 92, spikes: 15, life: 0.5, layer: back });
        burst(R - 60, b.y, { r: 40, life: 0.3, layer: front });
        shards(R - 60, b.y, { n: 11, speed: 270, size: 7, life: 0.9, arc: 6.28, layer: front });
        for (let i = 0; i < 7; i++) {
          const a = (i / 7) * 6.28 + rnd(0.5);
          puff(R - 70 + Math.cos(a) * 70, b.y + Math.sin(a) * 34, {
            size: rnd(8, 13),
            n: 4,
            vx: Math.cos(a) * 46,
            vy: Math.sin(a) * 30 - 8,
            life: rnd(0.6, 1),
            layer: front,
          });
        }
        sfx("don", b.x - 26, top - 62, { size: 170, rot: -0.12, life: 1.05, layer: front });
      }
      tagScale.to(1, { from: 1.5 });
      triggerHaptic("heavy");
      props.onDone?.();
    } else if (props.demo && isDone && t - doneAt > 3.6) {
      reset();
    }

    const n = isDone ? 100 : Math.floor(p * 100);
    const key = isDone ? (props.doneLabel ?? "Complete ✓") : `${n}%`;
    if (key !== lastPct) {
      lastPct = key;
      pctLabel.set(key);
      if (n % 5 === 0 && !isDone) tagScale.to(1, { from: 1.1 });
    }

    if (vis) {
      redrawFx();
    }

    if (props.demo) {
      return true;
    }
    return (
      (!isDone && p < goal - 0.0001) ||
      Math.abs(spd) > 0.005 ||
      overlaySpringsMoving
    );
  });

  const setProgress = (n: number, instant = false) => {
    const clamped = clamp(n);
    if (isDone && clamped >= 1) return;
    goal = clamped;
    stopFillTimeline();
    if (clamped < 1 && (clamped < p || isDone)) {
      clearState();
    }
    if (clamped < p - 0.001 || instant || isCalm() || clamped <= p + 0.0005) {
      p = clamped;
      fillScale.set(p);
    } else {
      const durMs = Math.round(clamp((clamped - p) / 0.45, 0.16, 0.85) * 1000);
      fillHandle = play(timing(fillScale, clamped, { duration: durMs, easing: "easeOut" }), {
        startPolicy: "absoluteTime",
      });
    }
    if (p > 0 || goal > 0 || isDone) {
      wake();
    } else {
      redrawFx();
    }
  };

  const reset = () => {
    clearState();
    stopFillTimeline();
    p = 0;
    goal = 0;
    spd = 0;
    fillScale.set(0);
    pctLabel.set("0%");
    lastPct = "0%";
    for (const q of pebbles) q.lift.snap(0);
    sizeSp.snap(0);
    lagSp.snap(0);
    ckSp.snap(0);
    restSp.snap(0);
    tagScale.snap(1);
    redrawFx();
    if (props.demo) {
      if (checkVisible()) {
        ensureDemoFill();
        wake();
      } else {
        scheduleDemoWatch();
      }
    }
  };

  effect(() => {
    props.onReady?.({ set: setProgress, reset });
  });

  effect(() => {
    if (props.value !== undefined) {
      setProgress(props.value);
    }
  });

  effect(() => {
    if (props.demo) {
      if (checkVisible()) {
        ensureDemoFill();
        wake();
      } else {
        stopFillTimeline();
        scheduleDemoWatch();
      }
    } else {
      stopDemoWatch();
    }
  });

  return (
    <SakugaLayerHost back={back} front={front} pad={PROGRESS_PAD} style={props.style}>
      <View
        ref={boxNode}
        role="progressbar"
        testID={props.testID}
        accessibilityLabel={props.label ?? "Loading"}
        accessibilityValue={pctLabel()}
        onClick={() => {
          if (props.demo) reset();
        }}
        style={{
          width: props.width ?? 280,
          paddingTop: 70,
          alignItems: "center",
          cursor: props.demo ? "pointer" : "default",
        }}
      >
        <View
          ref={barNode}
          style={{
            width: "100%",
            height: 38,
            borderWidth: 4,
            borderStyle: "solid",
            borderColor: sakugaTokens().ink,
            borderRadius: 19,
            backgroundColor: sakugaTokens().card,
            overflow: "hidden",
          }}
        >
          <View
            ref={fillNode}
            style={{
              height: "100%",
              width: "100%",
              transformOrigin: "0% 50%",
              backgroundColor: sakugaTokens().acc,
            }}
          />
          <View
            style={{
              position: "absolute",
              top: 5,
              left: 22,
              width: 9,
              height: 11,
              borderRadius: 2,
              backgroundColor: "#ffffff",
              opacity: 0.92,
              transform: "skewX(-28deg)",
            }}
          />
          <View
            style={{
              position: "absolute",
              top: 5,
              left: 37,
              width: 6,
              height: 11,
              borderRadius: 2,
              backgroundColor: "#ffffff",
              opacity: 0.92,
              transform: "skewX(-28deg)",
            }}
          />
        </View>

        <View ref={tagWrapNode} style={{ marginTop: 58 }}>
          <View
            style={{
              minWidth: 74,
              alignItems: "center",
              paddingTop: 3,
              paddingBottom: 4,
              paddingLeft: 13,
              paddingRight: 13,
              borderWidth: 2.5,
              borderStyle: "solid",
              borderColor: sakugaTokens().ink,
              backgroundColor: sakugaTokens().card,
              boxShadow: `5px 5px 0 ${sakugaTokens().acc}`,
              transform: "skewX(-12deg)",
            }}
          >
            <Text
              value={pctLabel()}
              style={{
                fontSize: 21,
                fontWeight: "900",
                fontStyle: "italic",
                color: sakugaTokens().ink,
              }}
            />
          </View>
        </View>
      </View>
      <Canvas
        deferWhenOffscreen={false}
        ref={fxCanvasNode}
        pointerEvents="none"
        style={{
          position: "absolute",
          left: -120,
          top: -120,
          right: -120,
          bottom: -80,
        }}
        draw={(g, size) => {
          g.clearRect(0, 0, size.width, size.height);
          const barW = size.width - 240;
          if (barW <= 0) return;
          const L = 120;
          const R = L + barW;
          const barCenterX = L + barW * 0.5;
          const barH = 38;
          const done = isDone;
          const lead = L + 4 + (barW - 8) * p;
          const cy = 120 + 70 + barH * 0.5;
          const gy = cy + barH / 2 + 30;
          const reach = clamp(p * 1.25 + (done ? 1 : 0));
          const gx1 = lerp(L + 10, R - 10, reach);
          const tt = t;

          g.save();
          g.lineJoin = "round";
          g.lineCap = "round";

          if (reach > 0.02) {
            g.strokeStyle = P.line;
            g.lineWidth = 1.4;
            g.beginPath();
            g.moveTo(L + 10, gy);
            g.lineTo(gx1, gy);
            for (let x = L + 26; x < gx1 - 6; x += 37) {
              g.moveTo(x, gy);
              g.lineTo(x + 3, gy - 4);
              g.moveTo(x + 5, gy);
              g.lineTo(x + 6.5, gy - 2.5);
            }
            g.stroke();
          }

          for (const q of pebbles) {
            const px = L + barW * q.u;
            const up = q.lift.x;
            if (reach < q.u - 0.04 && up < 0.01) continue;
            const y = gy - q.s * 0.7 - up * (7 + q.s * 1.5) + Math.sin(tt * 3 + q.ph) * 2 * up;
            g.save();
            g.translate(px, y);
            g.rotate(q.rot + up * Math.sin(tt * 2 + q.ph) * 0.5);
            shape(g, q.path, 1.1, q.s * 0.5);
            g.restore();

            if (up > 0.15 && up < 0.9 && q.lift.v > 0.6) {
              g.save();
              g.strokeStyle = P.accent;
              g.lineWidth = 2.4;
              g.beginPath();
              for (const a of [-1.9, -1.57, -1.24]) {
                g.moveTo(px + Math.cos(a) * (q.s + 5), y + Math.sin(a) * (q.s + 5));
                g.lineTo(px + Math.cos(a) * (q.s + 11), y + Math.sin(a) * (q.s + 11));
              }
              g.stroke();
              g.restore();
            }
          }

          const rs = Math.max(0, restSp.x);
          if (rs > 0.02) {
            for (const [x, d] of [
              [L + 34, -1],
              [R - 40, 1],
            ] as const) {
              blob(
                g,
                (
                  [
                    [x, gy - 9 * rs, 8 * rs],
                    [x + 8 * d, gy - 6 * rs, 6 * rs],
                    [x - 6 * d, gy - 5 * rs, 5.5 * rs],
                    [x + 2 * d, gy - 15 * rs, 5.5 * rs],
                  ] as const
                ).map(([cx, cyy, r], idx) => [cx, cyy, r * (1 + Math.sin(tt * 3 + idx) * 0.06)]),
                1.3,
                { lx: 1, arcs: true },
              );
              g.strokeStyle = P.line;
              g.lineWidth = 1.4;
              g.beginPath();
              g.moveTo(x + d * 18, gy - 6);
              g.lineTo(x + d * 25, gy - 6);
              g.moveTo(x + d * 19, gy - 1.5);
              g.lineTo(x + d * 23, gy - 1.5);
              g.stroke();
            }
          }

          const S = Math.max(0, sizeSp.x);
          const drag = lagSp.x;
          if (S > 0.6) {
            blob(
              g,
              lobes.map((l) => {
                const boil = 1 + 0.16 * Math.sin(tt * l.w + l.ph);
                const roll = 0.82 + 0.22 * Math.sin(tt * 2.6 - l.i * 0.9);
                return [
                  lead +
                    3 +
                    (l.x +
                      Math.cos(tt * l.w * 0.7 + l.ph) * 0.1 -
                      drag * 1.6 * Math.max(0, -l.y) * 0.5) *
                      S,
                  cy - 3 + (l.y + Math.sin(tt * l.w * 0.7 + l.ph) * 0.1) * S,
                  l.r * S * boil * roll,
                ];
              }),
              1.6,
              { lx: 1, arcs: true, deep: 1.7 },
            );
          }

          const c = Math.max(0, ckSp.x);
          if (c > 0.02) {
            const x = barCenterX + 4;
            const y = cy - barH / 2 - 56;
            g.save();
            g.translate(x, y);
            g.rotate((1 - c) * -0.5);
            g.scale(c, c);
            g.save();
            g.strokeStyle = P.accent;
            g.lineWidth = 9;
            g.lineJoin = "miter";
            g.lineCap = "butt";
            g.beginPath();
            g.moveTo(-28, 2);
            g.lineTo(-8, 22);
            g.lineTo(30, -26);
            g.stroke();
            g.lineCap = "round";
            g.lineWidth = 4;
            g.beginPath();
            for (const [a, d] of [
              [-2.6, 58],
              [-2.95, 60],
              [-0.35, 56],
              [-0.1, 60],
            ] as const) {
              g.moveTo(Math.cos(a) * d, Math.sin(a) * d * 0.7);
              g.lineTo(Math.cos(a) * (d + 13), Math.sin(a) * (d + 13) * 0.7);
            }
            g.stroke();
            g.restore();

            const s = 15 * (0.9 + 0.1 * Math.sin(tt * 5));
            const q = s * 0.14;
            const sp = new Path2D();
            g.translate(74, 28);
            sp.moveTo(0, -s);
            sp.quadraticCurveTo(q, -q, s * 0.75, 0);
            sp.quadraticCurveTo(q, q, 0, s);
            sp.quadraticCurveTo(-q, q, -s * 0.75, 0);
            sp.quadraticCurveTo(-q, -q, 0, -s);
            g.fillStyle = P.fill;
            g.fill(sp);
            g.strokeStyle = P.ink;
            g.lineWidth = 2.4;
            g.stroke(sp);
            g.restore();
          }

          g.restore();
        }}
      />
    </SakugaLayerHost>
  );
}
