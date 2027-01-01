import {
  Input,
  View,
  type Child,
  type Node,
  effect,
  signal,
  untracked,
  type InputStyle,
  type StyleProp,
  type ViewStyle,
} from "impasto";
import { bindMotion } from "impasto/motion";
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

const OUTER_LAYOUT_KEYS: ReadonlySet<string> = new Set([
  "width",
  "minWidth",
  "maxWidth",
  "height",
  "minHeight",
  "maxHeight",
  "flex",
  "flexGrow",
  "flexShrink",
  "flexBasis",
  "alignSelf",
  "justifySelf",
  "margin",
  "marginTop",
  "marginRight",
  "marginBottom",
  "marginLeft",
  "marginX",
  "marginY",
  "marginHorizontal",
  "marginVertical",
  "marginInline",
  "marginInlineStart",
  "marginInlineEnd",
  "marginBlock",
  "marginBlockStart",
  "marginBlockEnd",
  "position",
  "top",
  "right",
  "bottom",
  "left",
  "inset",
  "zIndex",
  "order",
  "gridColumn",
  "gridColumnStart",
  "gridColumnEnd",
  "gridRow",
  "gridRowStart",
  "gridRowEnd",
  "aspectRatio",
]);

function collectStyleObjects(
  style: StyleProp<InputStyle> | undefined,
  out: Record<string, unknown>[],
): void {
  if (!style) return;
  if (Array.isArray(style)) {
    for (const item of style) {
      collectStyleObjects(item as StyleProp<InputStyle>, out);
    }
    return;
  }
  if (typeof style === "object") {
    out.push(style as Record<string, unknown>);
  }
}

function splitInputStyle(
  style: StyleProp<InputStyle> | undefined,
  widthProp: number | undefined,
): { outer: ViewStyle; inner: InputStyle; fillHeight: boolean } {
  const objects: Record<string, unknown>[] = [];
  collectStyleObjects(style, objects);
  const outer: Record<string, unknown> = { position: "relative" };
  const inner: Record<string, unknown> = {};
  for (const obj of objects) {
    for (const [k, v] of Object.entries(obj)) {
      if (v === undefined) continue;
      if (OUTER_LAYOUT_KEYS.has(k)) {
        outer[k] = v;
      } else {
        inner[k] = v;
      }
    }
  }
  const hasFlexSizing =
    outer.flex !== undefined || outer.flexGrow !== undefined || outer.flexBasis !== undefined;
  if (outer.width === undefined) {
    if (widthProp !== undefined) {
      outer.width = widthProp;
    } else if (!hasFlexSizing) {
      outer.width = 230;
    }
  }
  const fillHeight = outer.height !== undefined || outer.minHeight !== undefined;
  return {
    outer: outer as ViewStyle,
    inner: inner as InputStyle,
    fillHeight,
  };
}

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

  const resolvedStyle = () => splitInputStyle(props.style, props.width);

  return (
    <View style={resolvedStyle().outer}>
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
            width: "100%",
            flexGrow: resolvedStyle().fillHeight ? 1 : undefined,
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
          resolvedStyle().inner,
        ]}
      />
      <SakugaLocalCanvas layer={front} pad={INPUT_PAD} />
    </View>
  );
}
