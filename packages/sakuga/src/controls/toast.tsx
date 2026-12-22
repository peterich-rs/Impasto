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
import {
  SakugaIcon,
  SakugaLocalCanvas,
  type SakugaPad,
  Spring,
  atInLayer,
  dotted,
  isCalm,
  lines,
  puff,
  rnd,
  sakugaTokens,
  sfx,
  shards,
  ticks,
  triggerHaptic,
  skTransform,
  useSakugaFrame,
  useSakugaFrontLayer,
  wob,
} from "../core/index.ts";

const TOAST_PAD: SakugaPad = { top: 170, right: 180, bottom: 170, left: 220 };

export interface SakugaToastHandle {
  show(message?: string): void;
  hide(): void;
}

export interface SakugaToastProps {
  message?: string;
  duration?: number;
  onReady?: (handle: SakugaToastHandle) => void;
  testID?: string;
  style?: StyleProp<ViewStyle>;
}

export function SakugaToast(props: SakugaToastProps): Child {
  const toastNode = signal<Node | null>(null);
  const textSig = signal(untracked(() => props.message ?? "Saved successfully!"));
  const visible = signal(false);
  const transformSig = signal<string>("none");
  const front = useSakugaFrontLayer();

  const xSp = new Spring(-280, 420, 26);
  const scSp = new Spring(1, 380, 28);
  let state: 0 | 1 | 2 | 3 = 0; // 0=hidden, 1=entering, 2=resting, 3=shrinking
  let t = 0;
  let at0 = 0;
  let dismissTimer: ReturnType<typeof setTimeout> | null = null;

  const clearDismissTimer = () => {
    if (dismissTimer !== null) {
      clearTimeout(dismissTimer);
      dismissTimer = null;
    }
  };

  cleanup(clearDismissTimer);

  const scheduleDismiss = (delaySec: number) => {
    clearDismissTimer();
    const delayMs = Math.max(0, Math.round(delaySec * 1000));
    dismissTimer = setTimeout(() => {
      dismissTimer = null;
      if (state === 2) hide();
    }, delayMs);
  };

  const show = (msg?: string) => {
    clearDismissTimer();
    if (msg !== undefined) textSig.set(msg);
    visible.set(true);
    state = 1;
    at0 = t;
    scSp.snap(1);
    if (isCalm()) {
      xSp.snap(0);
      state = 2;
      transformSig.set("none");
      scheduleDismiss(props.duration ?? 2.6);
    } else {
      xSp.x = -280;
      xSp.v = 1100;
      xSp.to = 0;
      wake();
    }
    triggerHaptic("light");
  };

  const hide = () => {
    clearDismissTimer();
    if (state === 0 || state === 3) return;
    state = 3;
    scSp.to = 0;
    wake();
  };

  effect(() => {
    props.onReady?.({ show, hide });
  });

  const wake = useSakugaFrame((dt) => {
    t += dt;
    if (state === 0) return false;
    const x = xSp.step(dt);
    const v = xSp.v;
    const sc = Math.max(0, scSp.step(dt));
    const stretch = 1 + Math.min(0.65, Math.abs(v) / 2200);
    const skew = Math.max(-18, Math.min(18, -v * 0.01));
    transformSig.set(
      `translateX(${x.toFixed(2)}px) skewX(${skew.toFixed(2)}deg) scale(${(stretch * sc).toFixed(3)}, ${(sc / Math.sqrt(stretch)).toFixed(3)})`,
    );

    if (state === 1 && Math.abs(x) < 12) {
      state = 2;
      at0 = t;
      const c = atInLayer(toastNode(), front);
      if (c.valid) {
        lines(c.x - c.w / 2 - 4, c.y, {
          n: 9,
          dir: Math.PI,
          len: 70,
          spread: 18,
          life: 0.4,
          layer: front,
        });
        for (const u of [-0.5, -0.36, -0.2]) {
          puff(c.x + c.w * u, c.y + c.h / 2 + 4, {
            size: rnd(8, 12),
            n: 4,
            vx: -rnd(10, 30),
            vy: -8,
            life: rnd(0.7, 1),
            layer: front,
          });
        }
        puff(c.x + c.w / 2 + 8, c.y + 10, { size: 7, n: 3, vx: 20, life: 0.6, layer: front });
        shards(c.x - c.w / 2, c.y + 12, {
          n: 4,
          size: 4,
          dir: Math.PI + 0.5,
          arc: 1.6,
          layer: front,
        });
        ticks(c.x + 30, c.y + c.h / 2 + 12, { dir: 0.5, n: 2, r: 4, len: 16, layer: front });
        sfx("zuza", c.x - 34, c.y - 58, { size: 124, rot: -0.1, ...dotted(), layer: front });
        wob(c.x + c.w / 2 + 6, c.y, { dir: 1, layer: front });
      }
      triggerHaptic("medium");
    } else if (state === 2) {
      const remaining = (props.duration ?? 2.6) - (t - at0);
      if (remaining <= 0) {
        hide();
      } else if (xSp.isSettled(0.2, 1) && scSp.isSettled(0.002, 0.01)) {
        xSp.snap(0);
        scSp.snap(1);
        transformSig.set("none");
        scheduleDismiss(remaining);
        return false;
      }
    } else if (state === 3 && (sc < 0.03 || isCalm())) {
      state = 0;
      visible.set(false);
      transformSig.set("none");
      return false;
    }
    return true;
  });

  return (
    <View
      style={[{ width: 236, height: 56, position: "relative" }, props.style]}
      testID={props.testID}
    >
      <View
        ref={toastNode}
        role="status"
        style={{
          position: "absolute",
          left: 0,
          bottom: 0,
          width: 236,
          flexDirection: "row",
          alignItems: "center",
          gap: 10,
          paddingTop: 12,
          paddingBottom: 12,
          paddingLeft: 14,
          paddingRight: 14,
          borderWidth: sakugaTokens().borderWidth,
          borderStyle: "solid",
          borderColor: sakugaTokens().ink,
          borderRadius: sakugaTokens().radius,
          backgroundColor: sakugaTokens().card,
          boxShadow: sakugaTokens().shadow,
          visibility: visible() ? "visible" : "hidden",
          transform: skTransform(transformSig()),
        }}
      >
        <View
          style={{
            width: 28,
            height: 28,
            borderRadius: 14,
            backgroundColor: sakugaTokens().pri,
            borderWidth: 2.4,
            borderStyle: "solid",
            borderColor: sakugaTokens().ink,
            alignItems: "center",
            justifyContent: "center",
          }}
        >
          <SakugaIcon
            name="check"
            size={15}
            color={sakugaTokens().onPri}
            strokeWidth={3.8}
          />
        </View>
        <Text
          value={textSig()}
          style={{
            fontSize: 15,
            fontWeight: "700",
            color: sakugaTokens().ink,
            flexShrink: 1,
          }}
        />
      </View>
      <SakugaLocalCanvas layer={front} pad={TOAST_PAD} />
    </View>
  );
}
