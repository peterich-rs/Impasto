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
import { bindMotion } from "impasto/motion";
import {
  SakugaIcon,
  SakugaLayerHost,
  type SakugaPad,
  atInLayer,
  burst,
  createLayerAnchor,
  createSakugaSpring,
  donut,
  kira,
  later,
  lines,
  puff,
  rnd,
  sakugaTokens,
  sfx,
  shards,
  ticks,
  triggerHaptic,
  useSakugaLayers,
  useSquashy,
  wob,
} from "../core/index.ts";

const BUTTON_PAD: SakugaPad = { top: 200, right: 200, bottom: 320, left: 200 };

export interface SakugaButtonHandle {
  impact(): void;
  done(): void;
}

export interface SakugaButtonProps {
  label?: string;
  children?: Child;
  variant?: "primary" | "secondary";
  disabled?: boolean;
  onClick?: () => void;
  onReady?: (handle: SakugaButtonHandle) => void;
  accessibilityLabel?: string;
  testID?: string;
  style?: StyleProp<ViewStyle>;
}

export function SakugaButton(props: SakugaButtonProps): Child {
  const btnNode = signal<Node | null>(null);
  const okNode = signal<Node | null>(null);
  const inverted = signal(false);
  const okVisible = signal(false);
  const { back, front } = useSakugaLayers();
  const isPrimary = () => (props.variant ?? "primary") !== "secondary";
  const sq = useSquashy({ low: 0.5, wide: 0.24 });
  const sqAlt = useSquashy({ low: 0.72, wide: 0.3 });
  const okSpring = createSakugaSpring(0, 420, 14);
  const okOpacity = okSpring.value.clamp(0, 1);
  let seq = 0;
  let pendingCancels: Array<() => void> = [];

  const cancelPending = () => {
    for (const cancel of pendingCancels) cancel();
    pendingCancels = [];
  };

  const schedule = (ms: number, fn: () => void) => {
    let cancel = () => {};
    cancel = later(ms, () => {
      const idx = pendingCancels.indexOf(cancel);
      if (idx !== -1) pendingCancels.splice(idx, 1);
      fn();
    });
    pendingCancels.push(cancel);
    return cancel;
  };

  cleanup(() => {
    cancelPending();
    okOpacity.dispose();
  });

  effect(() => {
    const node = okNode();
    return node ? bindMotion(node, { scale: okSpring.value, opacity: okOpacity }) : undefined;
  });

  effect(() => {
    const node = btnNode();
    if (!node) return;
    return (isPrimary() ? sq : sqAlt).bind(node);
  });

  const impact = () => {
    const b = btnNode();
    const n = ++seq;
    cancelPending();
    okVisible.set(false);
    okSpring.snap(0);

    const anchor = createLayerAnchor(front);

    if (!isPrimary()) {
      sqAlt.squash.to(1, { from: Math.min(sqAlt.squash.get(), 0.8), velocity: 4 });
      const corner = anchor.point(b, 1, 0);
      if (corner.valid) {
        ticks(corner.x - 8, corner.y - 4, {
          dir: -1.05,
          n: 3,
          r: 5,
          len: 17,
          fan: 0.36,
          life: 0.5,
          layer: front,
        });
      }
      triggerHaptic("light");
      return;
    }

    sq.squash.to(1, { from: Math.min(sq.squash.get(), 0.6) });
    sq.pop.to(1, { from: 1.24 });
    sq.tilt.to(0, { from: -5 });
    inverted.set(true);
    schedule(190, () => {
      if (n !== seq) return;
      inverted.set(false);
    });
    triggerHaptic("heavy");

    const c = anchor.point(b);
    if (!c.valid) return;

    burst(c.x, c.y, { r: 98, spikes: 17, life: 0.48, layer: back });
    shards(c.x, c.y, {
      n: 11,
      speed: 260,
      size: 9,
      life: 0.95,
      arc: 6.28,
      grav: 300,
      layer: front,
    });
    for (const [dx, dy] of [
      [-1, -0.5],
      [1, -1],
      [-1, 0.9],
      [1, 1],
    ] as const) {
      puff(c.x + dx * (c.w / 2 + 6), c.y + dy * 26, {
        size: rnd(12, 16),
        n: 5,
        vx: dx * 46,
        vy: dy * 30 - 6,
        life: rnd(0.75, 1.05),
        layer: front,
      });
    }
    sfx("don", c.x + 10, c.y - 84, { size: 176, rot: -0.12, life: 1.05, layer: front });
    ticks(c.x - 96, c.y - 70, { dir: -2.4, n: 2, r: 4, len: 22, life: 0.45, layer: front });
    ticks(c.x + 110, c.y - 60, { dir: -0.7, n: 2, r: 4, len: 22, life: 0.45, layer: front });

    schedule(200, () => {
      if (n !== seq) return;
      sq.squash.to(1, { from: 1.22 });
      wob(c.x - c.w / 2 - 8, c.y, { dir: -1, layer: front });
      wob(c.x + c.w / 2 + 8, c.y, { dir: 1, layer: front });
      donut(c.x + 6, c.y - 44, { r: 30, vx: 22, vy: -52, life: 1.25, layer: front });
      schedule(90, () => {
        if (n !== seq) return;
        donut(c.x + 54, c.y - 50, { r: 18, vx: 34, vy: -40, life: 1.1, layer: front });
      });
      schedule(170, () => {
        if (n !== seq) return;
        donut(c.x + 86, c.y - 40, { r: 12, vx: 42, vy: -30, life: 0.95, layer: front });
      });
    });
  };

  const done = () => {
    if (!isPrimary()) return;
    okVisible.set(true);
    okSpring.to(1, { from: 0 });
    const c = atInLayer(btnNode(), front, 1, 0);
    if (c.valid) {
      kira(c.x - 10, c.y - 4, { r: 12, life: 0.75, layer: front });
      ticks(c.x + 2, c.y - 10, {
        dir: -0.75,
        n: 3,
        r: 6,
        len: 14,
        fan: 0.45,
        life: 0.5,
        layer: front,
      });
    }
    triggerHaptic("medium");
  };

  effect(() => {
    props.onReady?.({ impact, done });
  });

  const handlePress = () => {
    if (props.disabled) return;
    if (isPrimary()) {
      sq.press(false);
      const c = atInLayer(btnNode(), front);
      if (c.valid) {
        ticks(c.x, c.y - c.h / 2 - 6, {
          dir: -Math.PI / 2,
          n: 3,
          r: 4,
          len: 14,
          fan: 0.5,
          layer: front,
        });
        wob(c.x - c.w / 2 - 6, c.y, { dir: -1, r: 10, life: 0.3, layer: front });
        wob(c.x + c.w / 2 + 6, c.y, { dir: 1, r: 10, life: 0.3, layer: front });
        lines(c.x, c.y + c.h / 2 + 10, {
          n: 3,
          dir: 0,
          len: 16,
          spread: 0.1,
          life: 0.25,
          layer: front,
        });
      }
    } else {
      sqAlt.press(false);
    }
  };

  const handleRelease = () => {
    sq.release();
    sqAlt.release();
  };

  const handleClick = () => {
    if (props.disabled) return;
    impact();
    props.onClick?.();
  };

  return (
    <SakugaLayerHost back={back} front={front} pad={BUTTON_PAD} style={props.style}>
      <View
        ref={btnNode}
        role="button"
        focusable={!props.disabled}
        testID={props.testID}
        accessibilityLabel={
          props.accessibilityLabel ?? props.label ?? (isPrimary() ? "Confirm" : "Cancel")
        }
        onPointerDown={handlePress}
        onPointerUp={handleRelease}
        onPointerLeave={handleRelease}
        onPointerCancel={handleRelease}
        onBlur={handleRelease}
        onClick={handleClick}
        onKeyDown={(e) => {
          if (e.key === "Enter" || e.key === " ") {
            e.preventDefault();
            handleClick();
          }
        }}
        style={{
          flexDirection: "row",
          alignItems: "center",
          justifyContent: "center",
          paddingTop: 14,
          paddingBottom: 14,
          paddingLeft: 30,
          paddingRight: 30,
          borderWidth: sakugaTokens().borderWidth,
          borderStyle: "solid",
          borderColor: sakugaTokens().ink,
          borderRadius: sakugaTokens().radius,
          backgroundColor: inverted() ? sakugaTokens().ink : sakugaTokens().card,
          boxShadow: inverted() ? "none" : sakugaTokens().shadow,
          opacity: props.disabled ? 0.45 : 1,
          cursor: props.disabled ? "not-allowed" : "pointer",
        }}
      >
        <If
          when={props.children !== undefined}
          else={
            <Text
              value={props.label ?? (isPrimary() ? "Confirm" : "Cancel")}
              style={{
                fontSize: 19,
                fontWeight: "800",
                fontStyle: "italic",
                color: inverted() ? sakugaTokens().card : sakugaTokens().ink,
              }}
            />
          }
        >
          {props.children}
        </If>
        <If when={isPrimary() && okVisible()}>
          <View
            ref={okNode}
            testID={props.testID ? `${props.testID}-check` : undefined}
            style={{
              width: 22,
              height: 18,
              marginLeft: 6,
              alignItems: "center",
              justifyContent: "center",
            }}
          >
            <SakugaIcon
              name="check"
              size={20}
              color={sakugaTokens().acc}
              strokeWidth={4.2}
            />
          </View>
        </If>
      </View>
    </SakugaLayerHost>
  );
}
