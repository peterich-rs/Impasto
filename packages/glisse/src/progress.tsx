import {
  cleanup,
  effect,
  signal,
  split,
  View,
  type AnimationHandle,
  type Node,
  type ViewProps,
} from "impasto";
import { bindMotion, keyframes, loop, motionValue, mul, play } from "impasto/motion";
import {
  ACCENT_TOKENS,
  DARK_BORDER_TOKENS,
  DARK_SURFACE_TOKENS,
  useGlisseTheme,
} from "./internal/tokens";

export interface ProgressProps extends ViewProps {
  /** How far along it is, from 0 to `max`. Left out, it isn't known, and the bar keeps moving. */
  value?: number;
  max?: number;
}

/**
 * A progress bar using luminous pastel gradient (`accent.blue → accent.cyan`) over dark inset track.
 * Indeterminate sweep runs natively via `MotionTimeline` (`loop` + `keyframes` + `bindMotion`) with
 * zero per-frame JS callbacks.
 */
export function Progress(props: ProgressProps) {
  const [own, rest] = split(props, [
    "value",
    "max",
    "style",
    "accessibilityLabel",
    "onSizeChange",
  ]);
  const { scheme, tokens, reduceMotion, reduceTransparency, highContrast } = useGlisseTheme();
  const trackWidth = signal(0);
  const fillNode = signal<Node | null>(null);
  const sweep = motionValue(0);
  let sweepHandle: AnimationHandle | null = null;

  const stopSweep = () => {
    if (sweepHandle) {
      sweepHandle.stop();
      sweepHandle = null;
    }
  };

  cleanup(() => {
    stopSweep();
    sweep.dispose();
  });

  const isIndeterminate = () => own.value === undefined;
  const maxVal = () => (own.max !== undefined && own.max > 0 ? own.max : 100);
  const fraction = () => {
    if (own.value === undefined) return 0;
    return Math.max(0, Math.min(1, own.value / maxVal()));
  };

  effect(() => {
    const node = fillNode();
    const w = trackWidth();
    const indet = isIndeterminate();
    const reduced = reduceMotion();
    stopSweep();
    if (!node || !indet || w <= 0) {
      sweep.set(0);
      return;
    }
    if (reduced) {
      sweep.set(0.35);
      const tx = mul(sweep, w * 0.6);
      const unbind = bindMotion(node, { translateX: tx });
      cleanup(() => {
        unbind();
        tx.dispose();
      });
      return;
    }
    const tx = mul(sweep, w * 0.6);
    const unbind = bindMotion(node, { translateX: tx });
    sweepHandle = play(
      loop(
        keyframes(
          sweep,
          [
            { offset: 0, value: 0 },
            { offset: 0.5, value: 1, easing: "easeInOut" },
            { offset: 1, value: 0, easing: "easeInOut" },
          ],
          { duration: 1400 },
        ),
      ),
    );
    cleanup(() => {
      stopSweep();
      unbind();
      tx.dispose();
    });
  });

  const fillWidth = () => {
    const w = trackWidth();
    if (w <= 0) return 0;
    return isIndeterminate() ? w * 0.4 : w * fraction();
  };

  const trackBg = () => {
    if (scheme() === "dark") {
      return reduceTransparency()
        ? DARK_SURFACE_TOKENS.segmentTrackSolid
        : DARK_SURFACE_TOKENS.segmentTrack;
    }
    return tokens().rail;
  };

  return (
    <View
      role="progressbar"
      accessibilityLabel={own.accessibilityLabel ?? "Progress"}
      accessibilityValue={
        own.value !== undefined ? `${Math.round(fraction() * 100)}%` : "indeterminate"
      }
      {...rest}
      onSizeChange={(size) => {
        if (trackWidth() !== size.width) trackWidth.set(size.width);
        own.onSizeChange?.(size);
      }}
      style={[
        {
          width: "100%",
          maxWidth: 360,
          height: 6,
          borderRadius: 3,
          backgroundColor: trackBg(),
          borderWidth: 0.5,
          borderColor: highContrast()
            ? DARK_BORDER_TOKENS.highContrastStroke
            : scheme() === "dark"
              ? DARK_BORDER_TOKENS.cardSubtle
              : "rgba(15, 20, 32, 0.08)",
          overflow: "hidden",
          justifyContent: "center",
        },
        own.style,
      ]}
    >
      <View
        ref={fillNode}
        style={{
          height: 6,
          width: fillWidth(),
          borderRadius: 3,
          backgroundColor: ACCENT_TOKENS.blue,
          backgroundImage: `linear-gradient(to right, ${ACCENT_TOKENS.blue}, ${ACCENT_TOKENS.cyan})` as `linear-gradient(${string})`,
          opacity: isIndeterminate() && reduceMotion() ? 0.72 : 1,
        }}
      />
    </View>
  );
}
