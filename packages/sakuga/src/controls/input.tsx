import {
  Input,
  Stack,
  type Child,
  type Node,
  bindMotion,
  effect,
  signal,
  untracked,
  type InputStyle,
  type StyleProp,
} from "impasto";
import {
  SakugaLocalCanvas,
  type SakugaPad,
  atInLayer,
  createSakugaSpring,
  puff,
  rnd,
  sakugaTokens,
  shards,
  ticks,
  triggerHaptic,
  useSakugaFrontLayer,
} from "../core/index.ts";

const INPUT_PAD: SakugaPad = { top: 130, right: 160, bottom: 170, left: 160 };

export interface SakugaInputProps {
  value?: string;
  defaultValue?: string;
  placeholder?: string;
  disabled?: boolean;
  secure?: boolean;
  label?: string;
  width?: number;
  onChange?: (value: string) => void;
  onSubmit?: () => void;
  testID?: string;
  style?: StyleProp<InputStyle>;
}

export function SakugaInput(props: SakugaInputProps): Child {
  const initialValue = untracked(() => props.defaultValue ?? props.value ?? "");
  const internal = signal(initialValue);
  const currentValue = () => (props.value !== undefined ? props.value : internal());
  const inpNode = signal<Node | null>(null);
  const front = useSakugaFrontLayer();

  const s = createSakugaSpring(1, 700, 16);
  let caretIndex = initialValue.length;

  effect(() => {
    const node = inpNode();
    if (!node) return;
    return bindMotion(node, { scale: s.value });
  });

  const handleFocus = () => {
    const c = atInLayer(inpNode(), front, 1, 0);
    s.to(1, { from: 1.04 });
    if (c.valid) {
      ticks(c.x - 6, c.y - 4, {
        dir: -1.05,
        n: 3,
        r: 5,
        len: 17,
        fan: 0.36,
        life: 0.5,
        layer: front,
      });
    }
  };

  const handleChange = (text: string) => {
    internal.set(text);
    const node = inpNode();
    const c = atInLayer(node, front, 0, 0.5);
    s.to(1, { from: 0.985 });
    if (c.valid) {
      let caretX = c.x + 18 + Math.min(Math.max(0, c.w - 38), text.length * 9.5);
      if (node) {
        try {
          const idx = Math.min(caretIndex, text.length);
          const rects = node.selectionRects(idx, idx);
          if (rects.length > 0) {
            caretX = c.x + rects[0].x;
          }
        } catch {
          // Fallback to estimated offset above
        }
      }
      puff(caretX, c.y + 10, {
        size: rnd(4, 6),
        n: 2,
        vy: -22,
        vx: rnd(-10, 10),
        life: 0.4,
        layer: front,
      });
      if (Math.random() < 0.35) {
        shards(caretX, c.y + 6, { n: 2, speed: 110, size: 3, life: 0.5, layer: front });
      }
    }
    triggerHaptic("light");
    props.onChange?.(text);
  };

  return (
    <Stack style={{ position: "relative", alignSelf: "flex-start" }}>
      <Input
        ref={inpNode}
        testID={props.testID}
        value={currentValue()}
        placeholder={props.placeholder ?? "Type something"}
        readOnly={props.disabled}
        secure={props.secure}
        accessibilityLabel={props.label ?? "Text"}
        onFocus={handleFocus}
        onSelectionChange={(start) => {
          caretIndex = start;
        }}
        onChange={handleChange}
        onSubmit={props.onSubmit}
        style={[
          {
            width: props.width ?? 230,
            paddingTop: 13,
            paddingBottom: 13,
            paddingLeft: 16,
            paddingRight: 16,
            borderWidth: sakugaTokens().borderWidth,
            borderStyle: "solid",
            borderColor: sakugaTokens().ink,
            borderRadius: sakugaTokens().radius,
            backgroundColor: sakugaTokens().card,
            boxShadow: sakugaTokens().shadow,
            fontSize: 16,
            fontWeight: "600",
            color: sakugaTokens().ink,
            opacity: props.disabled ? 0.5 : 1,
          },
          props.style,
        ]}
      />
      <SakugaLocalCanvas layer={front} pad={INPUT_PAD} />
    </Stack>
  );
}
