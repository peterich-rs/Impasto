import {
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
import { bindMotion, motionValue } from "impasto/motion";
import {
  SakugaLocalCanvas,
  type SakugaPad,
  Spring,
  atInLayer,
  burst,
  clamp,
  lines,
  later,
  puff,
  rnd,
  sakugaTokens,
  sfx,
  shards,
  slash,
  ticks,
  triggerHaptic,
  useSakugaFrame,
  useSakugaFrontLayer,
  wob,
} from "../core/index.ts";

const SLIDER_PAD: SakugaPad = { top: 190, right: 200, bottom: 180, left: 200 };

export interface SakugaSliderProps {
  value?: number;
  defaultValue?: number;
  min?: number;
  max?: number;
  step?: number;
  unit?: string;
  disabled?: boolean;
  label?: string;
  width?: number;
  onInput?: (value: number) => void;
  onChange?: (value: number) => void;
  testID?: string;
  style?: StyleProp<ViewStyle>;
}

export function SakugaSlider(props: SakugaSliderProps): Child {
  const min = () => props.min ?? 0;
  const max = () => props.max ?? 100;
  const step = () => props.step ?? 1;
  const width = () => props.width ?? 230;
  const unit = () => props.unit ?? "%";

  const initialVal = untracked(() => props.defaultValue ?? props.value ?? 50);
  const internal = signal(initialVal);
  const currentVal = () => (props.value !== undefined ? props.value : internal());
  const fracOf = (v: number) => {
    const lo = min();
    const hi = max();
    return hi > lo ? clamp((v - lo) / (hi - lo)) : 0;
  };

  const initialFrac = untracked(() => fracOf(initialVal));
  const initialTrackW = Math.max(20, untracked(width) - 28);
  const initialPx = initialFrac * initialTrackW;
  const boxNode = signal<Node | null>(null);
  const thumbNode = signal<Node | null>(null);
  const bubbleNode = signal<Node | null>(null);
  const fillNode = signal<Node | null>(null);
  const thumbOrigin = signal<string>("50% 50%");
  const front = useSakugaFrontLayer();

  const thumbX = motionValue(initialPx);
  const thumbScaleX = motionValue(1);
  const thumbScaleY = motionValue(1);
  const bubbleX = motionValue(initialPx - 9);
  const bubbleRot = motionValue(0);
  const fillScaleX = motionValue(Math.min(1, initialFrac + 0.03));

  cleanup(() => {
    fillScaleX.dispose();
    bubbleRot.dispose();
    bubbleX.dispose();
    thumbScaleY.dispose();
    thumbScaleX.dispose();
    thumbX.dispose();
  });

  effect(() => {
    const node = thumbNode();
    if (!node) return;
    return bindMotion(node, {
      translateX: thumbX,
      scaleX: thumbScaleX,
      scaleY: thumbScaleY,
    });
  });

  effect(() => {
    const node = bubbleNode();
    if (!node) return;
    return bindMotion(node, {
      translateX: bubbleX,
      rotate: bubbleRot,
    });
  });

  effect(() => {
    const node = fillNode();
    if (!node) return;
    return bindMotion(node, { scaleX: fillScaleX });
  });

  const sp = new Spring(initialFrac, 420, 30);
  let acc = 0;
  let peak = 0;
  let said = -2;
  let elapsed = 0;

  const wake = useSakugaFrame((dt) => {
    elapsed += dt;
    const x = sp.step(dt);
    const v = sp.v;
    const trackW = Math.max(20, (boxNode()?.sceneRect()?.width ?? width()) - 28);
    const settled = sp.isSettled(0.0005, 0.005);
    if (settled) {
      sp.snap(sp.to);
    }
    const finalX = settled ? sp.to : x;
    const finalV = settled ? 0 : v;
    const st = 1 + Math.min(1.5, Math.abs(finalV) * 0.3);
    const px = finalX * trackW;

    fillScaleX.set(Math.min(1, clamp(finalX) + 0.03));
    const nextOrigin = finalV > 0 ? "100% 50%" : "0% 50%";
    if (nextOrigin !== thumbOrigin()) thumbOrigin.set(nextOrigin);
    thumbX.set(px);
    thumbScaleX.set(st);
    thumbScaleY.set(1 / Math.sqrt(st));
    bubbleX.set(px - 9);
    bubbleRot.set((clamp(-finalV * 5, -14, 14) * Math.PI) / 180);

    if (Math.abs(v) > Math.abs(peak)) peak = v;
    else peak *= 0.96;

    if (Math.abs(v) > 0.35) {
      acc += dt * Math.abs(v) * 20;
      const emitSfx = Math.abs(v) > 1.5 && elapsed - said > 1.1;
      if (acc > 1 || emitSfx) {
        const c = atInLayer(thumbNode(), front);
        const dir = Math.sign(v);
        const big = Math.min(1, Math.abs(v) / 2.4);
        while (acc > 1) {
          acc -= 1;
          if (!c.valid) continue;
          puff(c.x - dir * rnd(14, 30), c.y - rnd(2, 12) - big * 8, {
            size: rnd(6, 9) + big * 9,
            n: 4,
            vx: -dir * rnd(26, 70),
            vy: -rnd(22, 58) * (0.5 + big),
            life: rnd(0.7, 1.15),
            layer: front,
          });
          lines(c.x - dir * 16, c.y + rnd(-4, 12), {
            n: 1,
            dir: dir > 0 ? Math.PI : 0,
            len: 50 + big * 50,
            spread: 2,
            life: 0.24,
            layer: front,
          });
          if (Math.random() < 0.3) {
            shards(c.x - dir * 20, c.y + 6, {
              n: 1,
              size: 3.5,
              speed: 120,
              dir: dir > 0 ? Math.PI + 0.5 : -0.5,
              arc: 1,
              layer: front,
            });
          }
        }
        if (emitSfx && c.valid) {
          said = elapsed;
          sfx("shu", c.x - dir * 6, c.y - 78, {
            size: 104,
            life: 0.75,
            rot: -0.16,
            col: "#5a4fd8",
            edge: "#ffffff",
            layer: front,
          });
        }
      }
    }
    return !settled;
  });

  effect(() => {
    const nextTo = fracOf(currentVal());
    if (nextTo !== sp.to) {
      sp.to = nextTo;
      wake();
    }
  });

  const valueFromSceneX = (sceneX: number) => {
    const r = boxNode()?.sceneRect();
    if (!r || r.width <= 0) return currentVal();
    const u = clamp((sceneX - r.x - 14) / Math.max(1, r.width - 28));
    const raw = min() + u * (max() - min());
    const st = step() > 0 ? step() : 1;
    const snapped = Math.round((raw - min()) / st) * st + min();
    return clamp(Number(snapped.toFixed(4)), min(), max());
  };

  const commitRelease = () => {
    const c = atInLayer(thumbNode(), front);
    const dir = Math.sign(peak) || 1;
    if (Math.abs(peak) > 1.3) {
      if (c.valid) {
        slash(c.x + dir * 34, c.y, {
          len: 150,
          ang: dir > 0 ? 0 : Math.PI,
          thick: 12,
          life: 0.5,
          col: "#b8b3ff",
          layer: front,
        });
        burst(c.x + dir * 4, c.y, { r: 24, spikes: 11, life: 0.28, layer: front });
        shards(c.x + dir * 10, c.y, {
          n: 4,
          size: 4,
          dir: dir > 0 ? 0 : Math.PI,
          arc: 2.4,
          layer: front,
        });
        ticks(c.x + dir * 52, c.y - 30, {
          dir: dir > 0 ? -0.6 : -2.5,
          n: 3,
          r: 4,
          len: 10,
          layer: front,
        });
        later(520, () => {
          puff(c.x - dir * 60, c.y - 34, { size: 11, n: 4, vy: -10, life: 0.8, layer: front });
          puff(c.x - dir * 22, c.y - 22, { size: 6, n: 3, vy: -8, life: 0.6, layer: front });
          wob(c.x - dir * 82, c.y - 34, { dir: -1, r: 9, layer: front });
        });
      }
      triggerHaptic("medium");
    }
    const f = fracOf(currentVal());
    if ((f >= 1 || f <= 0) && c.valid) {
      shards(c.x, c.y, { n: 5, dir: dir > 0 ? Math.PI : 0, arc: 2, layer: front });
    }
    peak = 0;
    props.onChange?.(currentVal());
  };

  const updateTo = (next: number) => {
    if (props.disabled) return;
    internal.set(next);
    sp.to = fracOf(next);
    wake();
    props.onInput?.(next);
  };

  return (
    <View
      ref={boxNode}
      role="slider"
      focusable={!props.disabled}
      testID={props.testID}
      accessibilityLabel={props.label ?? "Slider"}
      accessibilityValue={`${currentVal()}${unit()}`}
      dragClaim="horizontal"
      recognizers={{ drag: "horizontal" }}
      onPointerDown={(e) => {
        if (props.disabled) return;
        updateTo(valueFromSceneX(e.sceneX));
      }}
      onDragBy={(_dx, _dy, e) => {
        if (props.disabled || !("sceneX" in e)) return;
        updateTo(valueFromSceneX(e.sceneX));
      }}
      onDragEnd={() => {
        if (!props.disabled) commitRelease();
      }}
      onPointerUp={() => {
        if (!props.disabled) commitRelease();
      }}
      onKeyDown={(e) => {
        if (props.disabled) return;
        const delta =
          e.key === "ArrowRight" || e.key === "ArrowUp"
            ? step() * 5
            : e.key === "ArrowLeft" || e.key === "ArrowDown"
              ? -step() * 5
              : 0;
        if (delta !== 0) {
          e.preventDefault();
          const next = clamp(currentVal() + delta, min(), max());
          updateTo(next);
          commitRelease();
        }
      }}
      style={[
        {
          position: "relative",
          width: width(),
          height: 46,
          marginTop: 34,
          opacity: props.disabled ? 0.5 : 1,
          cursor: props.disabled ? "not-allowed" : "col-resize",
        },
        props.style,
      ]}
    >
      {/* Value bubble */}
      <View
        ref={bubbleNode}
        pointerEvents="none"
        style={{
          position: "absolute",
          top: -30,
          left: 0,
          minWidth: 46,
          paddingTop: 3,
          paddingBottom: 3,
          paddingLeft: 6,
          paddingRight: 6,
          borderWidth: 2.6,
          borderStyle: "solid",
          borderColor: sakugaTokens().ink,
          borderRadius: 9,
          backgroundColor: sakugaTokens().card,
          alignItems: "center",
          transformOrigin: "50% 160%",
        }}
      >
        <Text
          value={`${Math.round(currentVal())}${unit()}`}
          style={{ fontSize: 13, fontWeight: "800", color: sakugaTokens().ink }}
        />
      </View>

      {/* Track */}
      <View
        pointerEvents="none"
        style={{
          position: "absolute",
          left: 0,
          right: 0,
          top: 16,
          height: 14,
          borderWidth: sakugaTokens().borderWidth,
          borderStyle: "solid",
          borderColor: sakugaTokens().ink,
          borderRadius: 7,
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
            backgroundColor: sakugaTokens().pri,
          }}
        />
      </View>

      {/* Teardrop thumb */}
      <View
        ref={thumbNode}
        pointerEvents="none"
        style={{
          position: "absolute",
          top: 9,
          left: 0,
          width: 28,
          height: 28,
          borderRadius: 14,
          backgroundColor: "#ffffff",
          borderWidth: sakugaTokens().borderWidth,
          borderStyle: "solid",
          borderColor: sakugaTokens().ink,
          transformOrigin: thumbOrigin(),
        }}
      />
      <SakugaLocalCanvas layer={front} pad={SLIDER_PAD} />
    </View>
  );
}
