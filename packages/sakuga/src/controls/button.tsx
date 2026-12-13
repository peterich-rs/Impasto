import {
  type Child,
  type Node,
  Text,
  View,
  effect,
  signal,
  type StyleProp,
  type ViewStyle,
} from "impasto";
import {
  SakugaBackLayer,
  SakugaIcon,
  Spring,
  at,
  burst,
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
  useSakugaBackLayer,
  useSakugaFrame,
  skTransform,
  useSquashy,
  wob,
} from "../core/index.ts";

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
  const inverted = signal(false);
  const okScale = signal(0);
  const back = useSakugaBackLayer();
  const isPrimary = () => (props.variant ?? "primary") !== "secondary";
  const sq = useSquashy({ low: 0.5, wide: 0.24 });
  const sqAlt = useSquashy({ low: 0.72, wide: 0.3 });
  const okSpring = new Spring(0, 420, 14);
  let seq = 0;

  const wakeOk = useSakugaFrame((dt) => {
    const val = Math.max(0, okSpring.step(dt));
    if (okSpring.isSettled(0.002, 0.01)) {
      okSpring.snap(okSpring.to);
      okScale.set(Math.max(0, okSpring.to));
      return false;
    }
    if (Math.abs(val - okScale()) > 0.002) {
      okScale.set(val);
    }
    return true;
  });

  effect(() => {
    const node = btnNode();
    if (!node) return;
    return (isPrimary() ? sq : sqAlt).bind(node);
  });

  const impact = () => {
    const b = btnNode();
    const c = at(b);
    const n = ++seq;
    okSpring.to = 0;
    okSpring.x = 0;
    okScale.set(0);

    if (!isPrimary()) {
      sqAlt.squash.to(1, { from: Math.min(sqAlt.squash.get(), 0.8), velocity: 4 });
      const corner = at(b, 1, 0);
      ticks(corner.x - 8, corner.y - 4, {
        dir: -1.05,
        n: 3,
        r: 5,
        len: 17,
        fan: 0.36,
        life: 0.5,
      });
      triggerHaptic("light");
      return;
    }

    sq.squash.to(1, { from: Math.min(sq.squash.get(), 0.6) });
    sq.pop.to(1, { from: 1.24 });
    sq.tilt.to(0, { from: -5 });
    inverted.set(true);
    later(190, () => inverted.set(false));
    triggerHaptic("heavy");

    burst(c.x, c.y, { r: 98, spikes: 17, life: 0.48, layer: back });
    shards(c.x, c.y, { n: 11, speed: 260, size: 9, life: 0.95, arc: 6.28, grav: 300 });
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
      });
    }
    sfx("don", c.x + 10, c.y - 84, { size: 176, rot: -0.12, life: 1.05 });
    ticks(c.x - 96, c.y - 70, { dir: -2.4, n: 2, r: 4, len: 22, life: 0.45 });
    ticks(c.x + 110, c.y - 60, { dir: -0.7, n: 2, r: 4, len: 22, life: 0.45 });

    later(200, () => {
      if (n !== seq) return;
      sq.squash.to(1, { from: 1.22 });
      wob(c.x - c.w / 2 - 8, c.y, { dir: -1 });
      wob(c.x + c.w / 2 + 8, c.y, { dir: 1 });
      donut(c.x + 6, c.y - 44, { r: 30, vx: 22, vy: -52, life: 1.25 });
      later(90, () => donut(c.x + 54, c.y - 50, { r: 18, vx: 34, vy: -40, life: 1.1 }));
      later(170, () => donut(c.x + 86, c.y - 40, { r: 12, vx: 42, vy: -30, life: 0.95 }));
    });
  };

  const done = () => {
    if (!isPrimary()) return;
    okSpring.to = 1;
    wakeOk();
    const c = at(btnNode(), 1, 0);
    kira(c.x - 10, c.y - 4, { r: 12, life: 0.75 });
    ticks(c.x + 2, c.y - 10, { dir: -0.75, n: 3, r: 6, len: 14, fan: 0.45, life: 0.5 });
    triggerHaptic("medium");
  };

  effect(() => {
    props.onReady?.({ impact, done });
  });

  const handlePress = () => {
    if (props.disabled) return;
    if (isPrimary()) {
      sq.press(false);
      const c = at(btnNode());
      ticks(c.x, c.y - c.h / 2 - 6, { dir: -Math.PI / 2, n: 3, r: 4, len: 14, fan: 0.5 });
      wob(c.x - c.w / 2 - 6, c.y, { dir: -1, r: 10, life: 0.3 });
      wob(c.x + c.w / 2 + 6, c.y, { dir: 1, r: 10, life: 0.3 });
      lines(c.x, c.y + c.h / 2 + 10, { n: 3, dir: 0, len: 16, spread: 0.1, life: 0.25 });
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
    <SakugaBackLayer layer={back} style={props.style}>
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
        <If when={isPrimary() && okScale() > 0.02}>
          <View
            style={{
              width: okScale() * 22,
              height: 18,
              marginLeft: okScale() * 6,
              alignItems: "center",
              justifyContent: "center",
              transform: skTransform(`scale(${okScale().toFixed(3)})`),
            }}
          >
            <SakugaIcon
              name="check"
              size={20}
              color={sakugaTokens().acc}
              strokeWidth={4.2}
              trim={Math.min(1, okScale())}
            />
          </View>
        </If>
      </View>
    </SakugaBackLayer>
  );
}
