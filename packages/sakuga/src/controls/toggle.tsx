import {
  Canvas,
  type Child,
  type ImageAsset,
  type Node,
  View,
  effect,
  signal,
  untracked,
  type StyleProp,
  type ViewStyle,
} from "impasto";
import { invalidateCanvas } from "impasto/canvas";
import {
  TOGGLE_FPS,
  TOGGLE_FRAME_COUNT,
  TOGGLE_FRAME_HEIGHT,
  TOGGLE_FRAME_WIDTH,
  TOGGLE_SHEET_COLS,
  TOGGLE_SPRITE_SHEET_URI,
  isCalm,
  triggerHaptic,
  useSakugaFrame,
} from "../core/index.ts";

const ON_SEQ = Array.from({ length: TOGGLE_FRAME_COUNT }, (_, i) => i);
const OFF_SEQ = [11, 10, 9, 8, 7, 6, 5, 4, 3, 2, 1, 0];

export interface SakugaToggleProps {
  checked?: boolean;
  defaultChecked?: boolean;
  disabled?: boolean;
  label?: string;
  spriteSheet?: ImageAsset | string;
  deferWhenOffscreen?: boolean;
  onChange?: (checked: boolean) => void;
  testID?: string;
  style?: StyleProp<ViewStyle>;
}

/**
 * Sakuga Toggle: 43 painted anime frames at 30fps (knob smears across, slams into the end
 * with a splash crown, track floods and settles with a glint).
 */
export function SakugaToggle(props: SakugaToggleProps): Child {
  const initialChecked = untracked(() => Boolean(props.defaultChecked ?? props.checked ?? false));
  const internalChecked = signal(initialChecked);
  const isChecked = () => (props.checked !== undefined ? props.checked : internalChecked());

  const canvasNode = signal<Node | null>(null);
  const initialFrame = initialChecked ? TOGGLE_FRAME_COUNT - 1 : 0;
  let frameIdx = initialFrame;
  let seq: readonly number[] = [initialFrame];
  let pos = 0;
  let acc = 0;
  let lastExternal = initialChecked;

  const redraw = () => {
    const node = untracked(canvasNode);
    if (node) invalidateCanvas(node);
  };

  effect(() => {
    const ext = isChecked();
    if (ext !== lastExternal) {
      lastExternal = ext;
      seq = [ext ? TOGGLE_FRAME_COUNT - 1 : 0];
      pos = 0;
      acc = 0;
      frameIdx = seq[0];
      redraw();
    }
  });

  const wake = useSakugaFrame((dt) => {
    if (pos < seq.length - 1) {
      acc += dt * TOGGLE_FPS;
      while (acc >= 1 && pos < seq.length - 1) {
        acc -= 1;
        pos += 1;
      }
      const next = seq[Math.min(seq.length - 1, pos)];
      if (next !== frameIdx) {
        frameIdx = next;
        redraw();
      }
    }
    return pos < seq.length - 1;
  });

  const flip = () => {
    if (props.disabled) return;
    const next = !isChecked();
    lastExternal = next;
    internalChecked.set(next);
    seq = next ? ON_SEQ : OFF_SEQ;
    pos = isCalm() ? seq.length - 1 : 0;
    acc = 0;
    frameIdx = seq[pos];
    redraw();
    if (pos < seq.length - 1) {
      wake();
    }
    triggerHaptic("medium");
    props.onChange?.(next);
  };

  const sheetUri = () => {
    const custom = props.spriteSheet;
    if (!custom) return TOGGLE_SPRITE_SHEET_URI;
    return typeof custom === "string" ? custom : custom.uri;
  };

  return (
    <View
      role="switch"
      focusable={!props.disabled}
      testID={props.testID}
      accessibilityLabel={props.label ?? "Toggle"}
      accessibilityValue={isChecked() ? "on" : "off"}
      state={{ checked: isChecked(), disabled: Boolean(props.disabled) }}
      onClick={flip}
      onKeyDown={(e) => {
        if (e.key === "Enter" || e.key === " ") {
          e.preventDefault();
          flip();
        }
      }}
      style={[
        {
          position: "relative",
          width: 108,
          height: 54,
          marginTop: 52,
          marginBottom: 14,
          marginLeft: 21,
          marginRight: 21,
          borderRadius: 27,
          opacity: props.disabled ? 0.5 : 1,
          cursor: props.disabled ? "not-allowed" : "pointer",
        },
        props.style,
      ]}
    >
      <Canvas
        deferWhenOffscreen={props.deferWhenOffscreen}
        ref={canvasNode}
        pointerEvents="none"
        style={{
          position: "absolute",
          left: -21,
          top: -88.6,
          width: 150,
          height: 162.5,
        }}
        draw={(ctx, size) => {
          const i = frameIdx;
          const sx = (i % TOGGLE_SHEET_COLS) * TOGGLE_FRAME_WIDTH;
          const sy = Math.floor(i / TOGGLE_SHEET_COLS) * TOGGLE_FRAME_HEIGHT;
          ctx.clearRect(0, 0, size.width, size.height);
          ctx.drawImage(
            sheetUri(),
            sx,
            sy,
            TOGGLE_FRAME_WIDTH,
            TOGGLE_FRAME_HEIGHT,
            0,
            0,
            size.width,
            size.height,
          );
        }}
      />
    </View>
  );
}
