import {
  Canvas,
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
import { invalidateCanvas } from "impasto/canvas";
import {
  P,
  SakugaLayerHost,
  type SakugaPad,
  TAU,
  atInLayer,
  clamp,
  createLayerAnchor,
  inkBurst,
  kira,
  later,
  pebble,
  ring,
  rnd,
  sakugaTokens,
  sfx,
  shards,
  smokePlume,
  suctionLines,
  ticks,
  triggerHaptic,
  useSakugaFrame,
  useSakugaLayers,
  useSquashy,
  yutaponCubes,
} from "../core/index.ts";

const HOLD_BUTTON_PAD: SakugaPad = { top: 230, right: 230, bottom: 260, left: 230 };

export interface SakugaHoldButtonProps {
  label?: string;
  doneLabel?: string;
  holdDurationMs?: number;
  onConfirm?: () => void;
  testID?: string;
  style?: StyleProp<ViewStyle>;
}

export function SakugaHoldButton(props: SakugaHoldButtonProps): Child {
  const btnNode = signal<Node | null>(null);
  const chargeBarNode = signal<Node | null>(null);
  const crackCanvasNode = signal<Node | null>(null);
  const cracksVisible = signal(false);
  const done = signal(false);
  const inverted = signal(false);
  const { back, front } = useSakugaLayers();

  const btnSq = useSquashy({ k: 520, d: 14, wide: 0.26 });
  const shakeX = motionValue(0);
  const chargeMV = motionValue(0);
  cleanup(() => {
    chargeMV.dispose();
    shakeX.dispose();
  });

  effect(() => {
    const node = btnNode();
    if (!node) return;
    return bindMotion(node, {
      translateX: shakeX,
      scaleX: btnSq.scaleX,
      scaleY: btnSq.scaleY,
    });
  });

  effect(() => {
    const node = chargeBarNode();
    if (!node) return;
    return bindMotion(node, { scaleX: chargeMV });
  });

  let chargeVal = 0;
  let holding = false;
  let fxTimer = 0;
  let elapsed = 0;
  let seq = 0;

  const setCharge = (next: number) => {
    chargeVal = next;
    chargeMV.set(next);
    const showCracks = next > 0.55 && !untracked(done);
    if (showCracks !== untracked(cracksVisible)) {
      cracksVisible.set(showCracks);
    }
    if (showCracks) {
      const node = untracked(crackCanvasNode);
      if (node) invalidateCanvas(node);
    }
  };

  const triggerConfirm = () => {
    const n = ++seq;
    holding = false;
    done.set(true);
    setCharge(1);
    inverted.set(true);
    shakeX.set(0);
    btnSq.squash.to(1, { from: 0.68 });
    btnSq.pop.to(1, { from: 1.24, stiffness: 340, damping: 12 });

    const c = atInLayer(btnNode(), front);
    if (c.valid) {
      inkBurst(c.x, c.y, { r: 128, spikes: 14, life: 0.28, doubleLayer: true, layer: back });
      ring(c.x, c.y, { rx: 108, ry: 34, rot: -0.34, life: 0.28, w: 12, layer: front });
      smokePlume(c.x, c.y, { ang: -0.78, startR: 48, len: 108, headR: 26, life: 0.28, layer: front });
      smokePlume(c.x, c.y, { ang: 2.36, startR: 48, len: 108, headR: 26, life: 0.28, layer: front });
      yutaponCubes(c.x, c.y, { n: 6, speed: 245, size: 14.5, life: 0.3, grav: 220, spread: 34, focal: 175, layer: front });
      shards(c.x, c.y, { n: 6, speed: 240, size: 7.0, dir: 0, arc: TAU, grav: 160, life: 0.28, layer: front });
      sfx("zubaan", c.x + 2, c.y - 84, { size: 158, rot: -0.07, life: 0.28, layer: front });
    }
    triggerHaptic("heavy");
    props.onConfirm?.();

    later(160, () => {
      if (n === seq) inverted.set(false);
    });
    later(320, () => {
      if (n !== seq) return;
      const anchor = createLayerAnchor(front);
      const topR = anchor.point(btnNode(), 1, 0);
      const botL = anchor.point(btnNode(), 0, 1);
      if (topR.valid) {
        kira(topR.x + 12, topR.y - 6, { r: 19, life: 0.85, layer: front });
        kira(topR.x - 10, topR.y - 24, { r: 10, life: 0.7, layer: front });
      }
      if (botL.valid) {
        kira(botL.x - 14, botL.y + 10, { r: 14, life: 0.8, layer: front });
        later(60, () => kira(botL.x + 10, botL.y + 22, { r: 8.5, life: 0.64, layer: front }));
      }
    });
    later(2100, () => {
      if (n !== seq) return;
      done.set(false);
      setCharge(0);
    });
  };

  const wake = useSakugaFrame((dt) => {
    elapsed += dt;
    const dur = (props.holdDurationMs ?? 950) / 1000;
    if (holding && !done()) {
      const next = clamp(chargeVal + dt / dur);
      setCharge(next);
      btnSq.squash.snap(1 - next * 0.2);
      fxTimer += dt;
      if (fxTimer >= 0.16) {
        fxTimer = 0;
        const c = atInLayer(btnNode(), front);
        if (c.valid) {
          suctionLines(c.x, c.y, c.w * 0.46, c.h * 0.46, { n: 18, len: 42, life: 0.2, layer: front });
          const ox = rnd(-1, 1) * (c.w * 0.6);
          const oy = rnd(-1, 1) * 44;
          pebble(c.x + ox, c.y + oy, {
            size: rnd(8.5, 11.5),
            vy: oy > 0 ? -38 : 34,
            drift: ox > 0 ? -36 : 36,
            life: 0.22,
            layer: front,
          });
          if (next > 0.25 && next < 0.88) {
            sfx("gigigi", c.x + 4, c.y - 62, { size: 112, rot: -0.06, life: 0.22, layer: front });
          }
          if (next > 0.7) {
            ticks(c.x - c.w * 0.48, c.y - 28, { dir: -2.35, n: 2, r: 6, len: 18, life: 0.16, layer: front });
            ticks(c.x + c.w * 0.48, c.y - 28, { dir: -0.78, n: 2, r: 6, len: 18, life: 0.16, layer: front });
            ticks(c.x - c.w * 0.48, c.y + 28, { dir: 2.35, n: 2, r: 6, len: 18, life: 0.16, layer: front });
            ticks(c.x + c.w * 0.48, c.y + 28, { dir: 0.78, n: 2, r: 6, len: 18, life: 0.16, layer: front });
          }
        }
      }
      if (next >= 1) {
        triggerConfirm();
        return false;
      }
    } else if (!holding && !done() && chargeVal > 0) {
      setCharge(Math.max(0, chargeVal - dt * 2.8));
    }

    const shake = holding && chargeVal > 0.55 ? Math.sin(elapsed * 78) * (chargeVal - 0.5) * 6.5 : 0;
    shakeX.set(shake);
    const draining = !holding && !done() && chargeVal > 0;
    return (holding && !done()) || draining;
  });

  const startHold = () => {
    if (done()) return;
    holding = true;
    fxTimer = 0.15;
    wake();
    triggerHaptic("light");
  };

  const stopHold = () => {
    if (holding) {
      holding = false;
      shakeX.set(0);
      btnSq.squash.to(1);
      wake();
    }
  };

  return (
    <SakugaLayerHost back={back} front={front} pad={HOLD_BUTTON_PAD} style={props.style}>
      <View
        ref={btnNode}
        role="button"
        focusable
        testID={props.testID}
        accessibilityLabel={props.label ?? "Hold to deploy"}
        onPointerDown={startHold}
        onPointerUp={stopHold}
        onPointerLeave={stopHold}
        onPointerCancel={stopHold}
        onKeyDown={(e) => {
          if (e.key === "Enter" || e.key === " ") {
            e.preventDefault();
            startHold();
          }
        }}
        onKeyUp={() => stopHold()}
        style={{
          position: "relative",
          width: 214,
          height: 54,
          borderWidth: sakugaTokens().borderWidth,
          borderStyle: "solid",
          borderColor: sakugaTokens().ink,
          borderRadius: 15,
          backgroundColor: inverted() ? sakugaTokens().ink : sakugaTokens().card,
          boxShadow: inverted() ? "none" : sakugaTokens().shadow,
          alignItems: "center",
          justifyContent: "center",
          overflow: "hidden",
          cursor: "pointer",
        }}
      >
        {/* Charge progress bar driven via native scaleX (zero per-frame layout) */}
        <View
          ref={chargeBarNode}
          pointerEvents="none"
          style={{
            position: "absolute",
            left: 0,
            top: 0,
            bottom: 0,
            width: "100%",
            transformOrigin: "0% 50%",
            backgroundColor: done() ? sakugaTokens().acc : sakugaTokens().soft,
            opacity: inverted() ? 0 : 1,
          }}
        />

        {/* Stress cracks Canvas when charge > 55% */}
        <If when={cracksVisible()}>
          <Canvas
            deferWhenOffscreen={false}
            ref={crackCanvasNode}
            pointerEvents="none"
            style={{ position: "absolute", top: 0, right: 0, bottom: 0, left: 0 }}
            draw={(ctx, s) => {
              const t = clamp((chargeVal - 0.55) / 0.45);
              ctx.clearRect(0, 0, s.width, s.height);
              ctx.strokeStyle = P.accent;
              ctx.lineWidth = 2.6;
              ctx.lineCap = "round";
              ctx.lineJoin = "round";
              ctx.beginPath();
              ctx.moveTo(0, s.height * 0.28);
              ctx.lineTo(s.width * 0.16 * t, s.height * 0.42);
              ctx.lineTo(s.width * 0.28 * t, s.height * 0.22);
              ctx.moveTo(s.width, s.height * 0.72);
              ctx.lineTo(s.width * (1 - 0.18 * t), s.height * 0.54);
              ctx.lineTo(s.width * (1 - 0.32 * t), s.height * 0.78);
              ctx.stroke();
            }}
          />
        </If>

        <Text
          value={done() ? (props.doneLabel ?? "Deployed ✓") : (props.label ?? "Hold to deploy")}
          style={{
            fontSize: 15.5,
            fontWeight: "900",
            color: inverted() || done() ? "#ffffff" : sakugaTokens().ink,
          }}
        />
      </View>
    </SakugaLayerHost>
  );
}
