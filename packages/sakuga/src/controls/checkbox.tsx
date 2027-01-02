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
import { bindMotion, mul, sub } from "impasto/motion";
import {
  SakugaIcon,
  SakugaLocalCanvas,
  type SakugaPad,
  atInLayer,
  clamp,
  createSakugaSpring,
  dotted,
  isCalm,
  kira,
  later,
  lines,
  puff,
  sakugaTokens,
  sfx,
  shards,
  slash,
  triggerHaptic,
  useSakugaFrame,
  useSakugaFrontLayer,
} from "../core/index.ts";

const CHECKBOX_PAD: SakugaPad = { top: 160, right: 180, bottom: 200, left: 160 };

export interface SakugaCheckboxProps {
  checked?: boolean;
  defaultChecked?: boolean;
  disabled?: boolean;
  label?: string;
  children?: Child;
  onChange?: (checked: boolean) => void;
  testID?: string;
  style?: StyleProp<ViewStyle>;
}

const ROT_PER_SCALE_DELTA = (20 * Math.PI) / 180;

export function SakugaCheckbox(props: SakugaCheckboxProps): Child {
  const initialChecked = untracked(() => Boolean(props.defaultChecked ?? props.checked ?? false));
  const internal = signal(initialChecked);
  const isChecked = () => (props.checked !== undefined ? props.checked : internal());
  const boxNode = signal<Node | null>(null);
  const tickProgress = signal(initialChecked ? 1 : 0);
  const front = useSakugaFrontLayer();

  const s = createSakugaSpring(1, 600, 13);
  const delta = sub(1, s.value);
  const rotRad = mul(delta, ROT_PER_SCALE_DELTA);
  cleanup(() => {
    rotRad.dispose();
    delta.dispose();
  });

  effect(() => {
    const node = boxNode();
    if (!node) return;
    return bindMotion(node, { scale: s.value, rotate: rotRad });
  });

  let tickTarget = initialChecked ? 1 : 0;
  let tickDelay = 0;

  const wakeTick = useSakugaFrame((dt) => {
    if (tickDelay > 0) {
      tickDelay = Math.max(0, tickDelay - dt);
      return true;
    }
    const cur = tickProgress();
    if (Math.abs(cur - tickTarget) > 0.005) {
      const speed = tickTarget > cur ? 5.2 : 8.0;
      const next =
        tickTarget > cur
          ? Math.min(1, cur + dt * speed)
          : Math.max(0, cur - dt * speed);
      tickProgress.set(clamp(next));
      return Math.abs(next - tickTarget) > 0.005;
    }
    if (cur !== tickTarget) {
      tickProgress.set(tickTarget);
    }
    return false;
  });

  const toggle = () => {
    if (props.disabled) return;
    const next = !isChecked();
    internal.set(next);
    tickTarget = next ? 1 : 0;
    tickDelay = next && !isCalm() ? 0.08 : 0;
    s.to(1, { from: 0.68 });
    if (isCalm()) {
      tickProgress.set(tickTarget);
    } else {
      wakeTick();
    }

    const c = atInLayer(boxNode(), front);
    if (!next) {
      if (c.valid) {
        puff(c.x, c.y, { size: 7, n: 3, life: 0.4, layer: front });
      }
      triggerHaptic("light");
    } else {
      if (c.valid) {
        slash(c.x + 8, c.y + 2, { len: 150, ang: -0.42, thick: 13, life: 0.5, layer: front });
        slash(c.x - 6, c.y + 12, { len: 110, ang: 2.72, thick: 7, life: 0.55, layer: front });
        lines(c.x - 34, c.y + 26, { n: 6, dir: 2.75, len: 60, spread: 14, layer: front });
        shards(c.x, c.y, { n: 6, speed: 190, size: 6, arc: 6.28, grav: 260, layer: front });
        later(380, () => kira(c.x + 24, c.y - 22, { r: 9, layer: front }));
        sfx("zuza", c.x + 30, c.y - 62, {
          size: 112,
          rot: -0.12,
          ...dotted(),
          layer: front,
        });
      }
      triggerHaptic("medium");
    }
    props.onChange?.(next);
  };

  return (
    <View
      role="checkbox"
      focusable={!props.disabled}
      testID={props.testID}
      accessibilityLabel={props.label ?? "Checkbox"}
      accessibilityValue={isChecked() ? "checked" : "unchecked"}
      state={{ checked: isChecked(), disabled: Boolean(props.disabled) }}
      onClick={toggle}
      onKeyDown={(e) => {
        if (e.key === "Enter" || e.key === " ") {
          e.preventDefault();
          toggle();
        }
      }}
      style={[
        {
          position: "relative",
          flexDirection: "row",
          alignItems: "center",
          gap: 12,
          opacity: props.disabled ? 0.5 : 1,
          cursor: props.disabled ? "not-allowed" : "pointer",
        },
        props.style,
      ]}
    >
      <View
        ref={boxNode}
        style={{
          width: 38,
          height: 38,
          alignItems: "center",
          justifyContent: "center",
          borderWidth: sakugaTokens().borderWidth,
          borderStyle: "solid",
          borderColor: sakugaTokens().ink,
          borderRadius: 9,
          backgroundColor: sakugaTokens().card,
          boxShadow: sakugaTokens().shadow,
        }}
      >
        <If when={tickProgress() > 0.02}>
          <SakugaIcon
            name="check"
            size={26}
            color={sakugaTokens().ink}
            strokeWidth={4.4}
            trim={tickProgress()}
          />
        </If>
      </View>
      <If
        when={props.children !== undefined}
        else={
          <If when={Boolean(props.label)}>
            <Text
              value={props.label ?? ""}
              style={{
                fontSize: 15,
                fontWeight: "600",
                color: sakugaTokens().ink,
              }}
            />
          </If>
        }
      >
        {props.children}
      </If>
      <SakugaLocalCanvas layer={front} pad={CHECKBOX_PAD} />
    </View>
  );
}
