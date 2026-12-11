import { cleanup, effect, signal, split, View, type ViewProps } from "impasto";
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

/** A progress bar using luminous pastel gradient (`accent.blue → accent.cyan`) over dark inset track. */
export function Progress(props: ProgressProps) {
  const [own, rest] = split(props, ["value", "max", "style", "accessibilityLabel"]);
  const { scheme, tokens, reduceMotion, reduceTransparency, highContrast } = useGlisseTheme();
  const trackWidth = signal(0);
  const sweep = signal(0);

  let raf = 0;
  let startMs = performance.now();
  const tick = () => {
    raf = 0;
    if (own.value !== undefined) return;
    const reduced = reduceMotion();
    const elapsed = (performance.now() - startMs) % 1400;
    const t = elapsed / 1400;
    if (reduced) {
      sweep.set(0.5 + 0.35 * Math.sin(t * Math.PI * 2));
    } else {
      const ping = t < 0.5 ? t * 2 : 2 - t * 2;
      const eased = ping * ping * (3 - 2 * ping);
      sweep.set(eased);
    }
    raf = requestAnimationFrame(tick);
  };

  effect(() => {
    if (own.value === undefined) {
      if (!raf) {
        startMs = performance.now();
        raf = requestAnimationFrame(tick);
      }
    } else if (raf) {
      cancelAnimationFrame(raf);
      raf = 0;
    }
  });
  cleanup(() => {
    if (raf) {
      cancelAnimationFrame(raf);
      raf = 0;
    }
  });

  const isIndeterminate = () => own.value === undefined;
  const maxVal = () => (own.max !== undefined && own.max > 0 ? own.max : 100);
  const fraction = () => {
    if (own.value === undefined) return 0;
    return Math.max(0, Math.min(1, own.value / maxVal()));
  };

  const fillWidth = () => {
    const w = trackWidth();
    if (w <= 0) return 0;
    return isIndeterminate() ? w * 0.4 : w * fraction();
  };

  const fillTranslate = () => {
    const w = trackWidth();
    if (!isIndeterminate() || w <= 0) return 0;
    return sweep() * (w * 0.6);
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
      onLayout={(rect) => {
        trackWidth.set(rect.width);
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
        style={{
          height: 6,
          width: fillWidth(),
          borderRadius: 3,
          backgroundColor: ACCENT_TOKENS.blue,
          backgroundImage: `linear-gradient(to right, ${ACCENT_TOKENS.blue}, ${ACCENT_TOKENS.cyan})` as `linear-gradient(${string})`,
          translate: `${fillTranslate()}px 0px` as `${number}px ${number}px`,
          opacity: isIndeterminate() && reduceMotion() ? sweep() : 1,
        }}
      />
    </View>
  );
}
