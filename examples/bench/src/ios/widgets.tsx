import { Canvas, Text, View, type Child, type Node } from "impasto";
import type { BenchPalette } from "./theme";
import { registerTarget } from "./gestures";

export function AvatarBadge(props: {
  initials: string;
  color: string;
  size?: number;
  unread?: boolean;
}): Child {
  const size = () => props.size ?? 38;
  return (
    <View
      style={{
        width: size(),
        height: size(),
        borderRadius: size() / 2,
        backgroundColor: props.color,
        alignItems: "center",
        justifyContent: "center",
      }}
    >
      <Text style={{ color: "#ffffff", fontSize: Math.round(size() * 0.36), fontWeight: "700" }}>
        {props.initials}
      </Text>
      <If when={Boolean(props.unread)}>
        <View
          style={{
            position: "absolute",
            top: -1,
            right: -1,
            width: 10,
            height: 10,
            borderRadius: 5,
            backgroundColor: "#0a84ff",
            borderWidth: 1.5,
            borderColor: "#ffffff",
          }}
        />
      </If>
    </View>
  );
}

/**
 * Rich procedural artwork Canvas for album covers, photo tiles, carousel heroes, and cards.
 * Uses `deferWhenOffscreen={false}` for static/virtualized covers so off-thread scrolling stays unblocked.
 */
export function ArtworkCanvas(props: {
  seed: number;
  palette: readonly [string, string, string];
  width: number;
  height: number;
  phase?: number;
  canvasRef?: (node: Node | null) => void;
}): Child {
  return (
    <Canvas
      ref={props.canvasRef}
      deferWhenOffscreen={false}
      style={{ width: props.width, height: props.height }}
      draw={(ctx, size) => {
        const w = size.width;
        const h = size.height;
        const [c0, c1, c2] = props.palette;
        const grad = ctx.createLinearGradient(0, 0, w, h);
        grad.addColorStop(0, c0);
        grad.addColorStop(0.55, c1);
        grad.addColorStop(1, c2);
        ctx.fillStyle = grad;
        ctx.fillRect(0, 0, w, h);

        const p = (props.phase ?? 0) + props.seed * 0.73;
        ctx.globalAlpha = 0.24;
        ctx.fillStyle = "#ffffff";
        for (let i = 0; i < 3; i++) {
          const cx = w * (0.22 + 0.32 * i + 0.08 * Math.sin(p + i * 1.4));
          const cy = h * (0.3 + 0.22 * Math.cos(p * 0.8 + i * 1.7));
          const r = Math.min(w, h) * (0.28 + (i % 2) * 0.14);
          ctx.beginPath();
          ctx.arc(cx, cy, r, 0, Math.PI * 2);
          ctx.fill();
        }
        ctx.globalAlpha = 0.18;
        ctx.strokeStyle = "#ffffff";
        ctx.lineWidth = 1.5;
        ctx.beginPath();
        for (let x = 0; x <= w; x += Math.max(8, Math.floor(w / 18))) {
          const y = h * 0.68 + Math.sin(x * 0.03 + p) * (h * 0.12);
          if (x === 0) ctx.moveTo(x, y);
          else ctx.lineTo(x, y);
        }
        ctx.stroke();
        ctx.globalAlpha = 1;
      }}
    />
  );
}

let sparklineScratch = new Float64Array(128);

export function SparklineCanvas(props: {
  values: readonly number[];
  color: string;
  width: number;
  height: number;
}): Child {
  return (
    <Canvas
      deferWhenOffscreen={false}
      style={{ width: props.width, height: props.height }}
      draw={(ctx, size) => {
        const vals = props.values;
        const len = vals.length;
        if (len < 2) return;
        const needed = len * 2;
        if (needed > sparklineScratch.length) {
          let nextCap = sparklineScratch.length;
          while (nextCap < needed) nextCap *= 2;
          sparklineScratch = new Float64Array(nextCap);
        }
        let min = vals[0]!;
        let max = vals[0]!;
        for (let i = 1; i < len; i++) {
          const v = vals[i]!;
          if (v < min) min = v;
          if (v > max) max = v;
        }
        const span = Math.max(0.001, max - min);
        const stepX = size.width / (len - 1);
        const innerH = size.height - 4;
        const baseY = size.height - 2;
        for (let i = 0; i < len; i++) {
          sparklineScratch[i * 2] = i * stepX;
          sparklineScratch[i * 2 + 1] = baseY - ((vals[i]! - min) / span) * innerH;
        }
        const pts = sparklineScratch.subarray(0, needed);
        ctx.strokeStyle = props.color;
        ctx.lineWidth = 1.8;
        ctx.beginPath();
        ctx.polyline(pts);
        ctx.stroke();
      }}
    />
  );
}

export function MetricRingCanvas(props: {
  progress: number;
  color: string;
  trackColor: string;
  size: number;
  strokeWidth?: number;
}): Child {
  return (
    <Canvas
      deferWhenOffscreen={false}
      style={{ width: props.size, height: props.size }}
      draw={(ctx, s) => {
        const sw = props.strokeWidth ?? 7;
        const cx = s.width / 2;
        const cy = s.height / 2;
        const r = Math.max(4, Math.min(cx, cy) - sw);
        ctx.lineWidth = sw;
        ctx.lineCap = "round";
        ctx.strokeStyle = props.trackColor;
        ctx.beginPath();
        ctx.arc(cx, cy, r, 0, Math.PI * 2);
        ctx.stroke();

        ctx.strokeStyle = props.color;
        ctx.beginPath();
        const start = -Math.PI / 2;
        const end = start + Math.PI * 2 * Math.max(0.02, Math.min(1, props.progress));
        ctx.arc(cx, cy, r, start, end);
        ctx.stroke();
      }}
    />
  );
}

export function StatusTag(props: { label: string; color: string }): Child {
  return (
    <View
      style={{
        paddingHorizontal: 7,
        paddingVertical: 2,
        borderRadius: 6,
        backgroundColor: `${props.color}22`,
      }}
    >
      <Text style={{ fontSize: 10, fontWeight: "700", color: props.color }}>{props.label}</Text>
    </View>
  );
}

export function ActionPill(props: {
  testID: string;
  label: string;
  accent?: string;
  palette: BenchPalette;
  onPress: () => void;
  filled?: boolean;
}): Child {
  const color = () => props.accent ?? props.palette.accent;
  return (
    <View
      ref={(n) => registerTarget(props.testID, n)}
      testID={props.testID}
      focusable
      role="button"
      accessibilityLabel={props.label}
      onClick={props.onPress}
      style={{
        paddingHorizontal: 10,
        paddingVertical: 6,
        borderRadius: 999,
        backgroundColor: props.filled ? color() : props.palette.cardMuted,
        borderWidth: props.filled ? 0 : 0.5,
        borderColor: props.palette.border,
      }}
    >
      <Text
        style={{
          fontSize: 12,
          fontWeight: "600",
          color: props.filled ? "#ffffff" : props.palette.ink,
        }}
      >
        {props.label}
      </Text>
    </View>
  );
}
