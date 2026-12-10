import { Canvas, cleanup, signal, split, type ViewProps } from "impasto";
import { parseColorToLinearRgba, useGlisseTheme } from "./internal/tokens";

export interface SpinnerProps extends ViewProps {
  /** How wide it is: `sm` 16, `md` 20, or `lg` 32 px. */
  size?: "sm" | "md" | "lg";
  /** Optional custom spoke color. */
  color?: string;
}

const SPINNER_SIZES = {
  sm: 16,
  md: 20,
  lg: 32,
} as const;

const SPOKE_COUNT = 8;

/**
 * Spokes that light in turn while something of unknown length goes on,
 * honoring `reduceMotion` from `useGlisseTheme()`.
 */
export function Spinner(props: SpinnerProps) {
  const [own, rest] = split(props, ["size", "color", "style", "accessibilityLabel"]);
  const { tokens, reduceMotion } = useGlisseTheme();
  const phase = signal(0);

  let raf = 0;
  let last = performance.now();
  const step = () => {
    raf = 0;
    if (reduceMotion()) return;
    const now = performance.now();
    const dt = Math.min(100, Math.max(1, now - last));
    last = now;
    phase.update((p) => (p + (dt / 800) * SPOKE_COUNT) % SPOKE_COUNT);
    raf = requestAnimationFrame(step);
  };

  raf = requestAnimationFrame(step);
  cleanup(() => {
    if (raf) cancelAnimationFrame(raf);
  });

  const px = () => SPINNER_SIZES[own.size ?? "md"];

  return (
    <Canvas
      role="progressbar"
      accessibilityLabel={own.accessibilityLabel ?? "Loading"}
      {...rest}
      style={[{ width: px(), height: px() }, own.style]}
      draw={(ctx, bounds) => {
        const w = bounds.width;
        const h = bounds.height;
        ctx.clearRect(0, 0, w, h);
        const cx = w * 0.5;
        const cy = h * 0.5;
        const r = Math.min(w, h) * 0.5;
        const inner = r * 0.44;
        const outer = r * 0.92;
        const spokeW = Math.max(1.5, r * 0.22);
        const head = phase();

        const [lr, lg, lb] = parseColorToLinearRgba(own.color ?? tokens().foreground);
        const toByte = (lin: number) => {
          const s = lin <= 0.0031308 ? lin * 12.92 : 1.055 * Math.pow(lin, 1 / 2.4) - 0.055;
          return Math.round(Math.max(0, Math.min(1, s)) * 255);
        };
        const rB = toByte(lr);
        const gB = toByte(lg);
        const bB = toByte(lb);

        ctx.lineCap = "round";
        ctx.lineWidth = spokeW;
        for (let i = 0; i < SPOKE_COUNT; i++) {
          const angle = (i / SPOKE_COUNT) * Math.PI * 2 - Math.PI * 0.5;
          const dist = ((Math.floor(head) - i + SPOKE_COUNT) % SPOKE_COUNT) / SPOKE_COUNT;
          const alpha = 0.22 + 0.68 * (1 - dist);
          ctx.strokeStyle = `rgba(${rB}, ${gB}, ${bB}, ${alpha.toFixed(3)})`;
          ctx.beginPath();
          ctx.moveTo(cx + Math.cos(angle) * inner, cy + Math.sin(angle) * inner);
          ctx.lineTo(cx + Math.cos(angle) * outer, cy + Math.sin(angle) * outer);
          ctx.stroke();
        }
      }}
    />
  );
}
