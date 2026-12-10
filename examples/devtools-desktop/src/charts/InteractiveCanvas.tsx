import { colorScheme, pointerPosition, signal, effect, untracked, Canvas, View, type CanvasRenderingContext2D, type Node } from "impasto";
import type { ProjectedCanvas } from "@app/devtools-core";
import { Label } from "../components/ui";
import { canvasPalette } from "../theme/tokens";

type Position = { x: number; y: number; width: number; height: number };
export type PlotSize = Pick<Position, "width" | "height">;

function f64(input: Uint8Array | ArrayBuffer): Float64Array {
  const bytes = input instanceof Uint8Array ? input : new Uint8Array(input);
  if (bytes.byteLength % 8 !== 0) return new Float64Array();
  return bytes.byteOffset % 8 === 0
    ? new Float64Array(bytes.buffer, bytes.byteOffset, bytes.byteLength / 8)
    : new Float64Array(bytes.slice().buffer);
}

function withAlpha(color: string, alpha: number): string {
  const hex = color.trim();
  if (hex.startsWith("#") && (hex.length === 7 || hex.length === 9)) {
    const r = Number.parseInt(hex.slice(1, 3), 16);
    const g = Number.parseInt(hex.slice(3, 5), 16);
    const b = Number.parseInt(hex.slice(5, 7), 16);
    if (!Number.isNaN(r) && !Number.isNaN(g) && !Number.isNaN(b)) {
      return `rgba(${r}, ${g}, ${b}, ${alpha})`;
    }
  }
  return color;
}

export function paint(
  ctx: CanvasRenderingContext2D,
  plot: ProjectedCanvas,
  colors: readonly string[],
  fallback: string,
  height = 0,
) {
  for (const { color, rects } of plot.rectBuckets) {
    if (rects.byteLength === 0) continue;
    ctx.fillStyle = colors[color] ?? fallback;
    ctx.fillRects(f64(rects));
  }
  for (const { color, width, dashed, points } of plot.segments) {
    if (points.byteLength === 0) continue;
    ctx.lineWidth = width;
    ctx.strokeStyle = colors[color] ?? fallback;
    ctx.setLineDash(dashed ? [4, 4] : []);
    ctx.beginPath();
    ctx.lineSegments(f64(points));
    ctx.stroke();
  }
  ctx.setLineDash([]);
  for (const { color, width, points } of plot.polylines) {
    if (points.byteLength < 32) continue;
    const pts = f64(points);
    const stroke = colors[color] ?? fallback;
    if (pts.length >= 4 && height > 0) {
      const grad = ctx.createLinearGradient(0, 0, 0, height);
      grad.addColorStop(0, withAlpha(stroke, 0.22));
      grad.addColorStop(1, withAlpha(stroke, 0.01));
      ctx.beginPath();
      ctx.moveTo(pts[0]!, pts[1]!);
      for (let i = 2; i < pts.length; i += 2) {
        ctx.lineTo(pts[i]!, pts[i + 1]!);
      }
      ctx.lineTo(pts[pts.length - 2]!, height);
      ctx.lineTo(pts[0]!, height);
      ctx.closePath();
      ctx.fillStyle = grad;
      ctx.fill();
    }
    ctx.lineWidth = Math.max(1.5, width);
    ctx.lineCap = "round";
    ctx.lineJoin = "round";
    ctx.strokeStyle = stroke;
    ctx.beginPath();
    ctx.polyline(pts);
    ctx.stroke();
  }
  ctx.font = "11px Monospace";
  ctx.textBaseline = "middle";
  for (const label of plot.labels) {
    if (label.maxWidth <= 0) continue;
    ctx.fillStyle = colors[label.color] ?? fallback;
    ctx.textAlign = label.align === 1 ? "center" : label.align === 2 ? "right" : "left";
    ctx.fillText(label.text, label.x, label.y, label.maxWidth);
  }
}

export function InteractiveCanvas(props: {
  label: string;
  height?: number;
  project: (width: number, height: number) => ProjectedCanvas | undefined;
  onSize?: (size: PlotSize) => void;
  onClick?: (point: Position) => void;
  onPress?: (point: Position) => void;
  onContext?: (point: Position, scenePoint: { x: number; y: number }) => void;
  onHover?: (point: Position) => void;
  onLeave?: () => void;
  onDrag?: (point: Position, dx: number, dy: number) => void;
  onDragEnd?: () => void;
  onWheel?: (dx: number, dy: number, size: PlotSize) => void;
  onZoom?: (scale: number, point: Position) => void;
  onViewport?: (start: number, end: number) => void;
  verticalDrag?: boolean;
  onKey?: (key: string) => boolean | void;
  onKeyUp?: (key: string) => void;
  onBlur?: () => void;
  onReset?: () => void;
  tip?: string;
  cursor?: number;
  cursorLabel?: string;
  range?: [number, number];
  interactive?: boolean;
  framed?: boolean;
}) {
  const size = signal<PlotSize>({ width: 0, height: 0 });
  const position = signal<Position | undefined>(undefined);
  const dragging = signal(false);
  let canvas: Node | null = null;
  let view: Node | null = null;
  let prevMinX = Number.NaN;
  let prevMaxX = Number.NaN;
  const projected = signal<ProjectedCanvas | undefined>(undefined);
  effect(() => {
    const { width, height } = size();
    const nextPlot = width > 0 && height > 0 ? props.project(width, height) : undefined;
    projected.set(nextPlot);
    if (nextPlot && (nextPlot.minX !== prevMinX || nextPlot.maxX !== prevMaxX)) {
      prevMinX = nextPlot.minX;
      prevMaxX = nextPlot.maxX;
      untracked(() => props.onViewport?.(nextPlot.minX, nextPlot.maxX));
    }
  });
  const pointer = (scenePoint = pointerPosition()) => {
    const p = canvas?.toLocal(scenePoint);
    if (!p) return;
    return { ...p, ...size() };
  };
  const emitHover = (point?: Position) => {
    if (!point) return;
    if (props.tip !== undefined) position.set(point);
    props.onHover?.(point);
  };
  return (
    <View
      accessibilityLabel={props.label}
      focusable={!!props.onKey}
      class="w-full min-h-0 relative shrink-0 overflow-hidden"
      classList={{
        "flex-1": props.height == null,
        "bg-muted/55 rounded-lg border border-border/60": !!props.framed,
        "bg-background": !props.framed,
        "cursor-grabbing": dragging(),
        "cursor-grab": !dragging() && !!props.interactive,
      }}
      style={props.height != null ? { height: props.height } : undefined}
      ref={element => { view = element; }}
      onLayout={rect => {
        const old = size();
        if (rect.width === old.width && rect.height === old.height) return;
        const next = { width: rect.width, height: rect.height };
        size.set(next);
        props.onSize?.(next);
      }}
      dragClaim={props.onDrag ? (props.verticalDrag ? "free" : "horizontal") : "none"}
      onKey={props.onKey}
      onKeyUp={props.onKeyUp}
      onText={props.onKey ? text => { if (text.length === 1) props.onKey?.(text); } : undefined}
      onBlur={props.onBlur}
      onSecondaryClick={props.onContext ? () => {
        const scenePoint = pointerPosition();
        const point = pointer(scenePoint);
        if (point) props.onContext?.(point, scenePoint);
      } : undefined}
      onPress={() => {
        if (view !== null && props.onKey) view.focus();
        const point = pointer();
        if (point) props.onPress?.(point);
      }}
      onClick={() => { const p = pointer(); if (p) props.onClick?.(p); }}
      onHover={() => emitHover(pointer())}
      onPointerMove={event => {
        if (dragging()) return;
        const p = pointer({ x: event.sceneX, y: event.sceneY }) ?? { x: event.localX, y: event.localY, ...size() };
        emitHover(p);
      }}
      onLeave={() => { position.set(undefined); props.onLeave?.(); }}
      onDragBegin={() => dragging.set(true)}
      onDragBy={(dx, dy) => { const p = pointer(); if (p) props.onDrag?.(p, dx, dy); }}
      onDragEnd={() => { dragging.set(false); props.onDragEnd?.(); }}
      onWheel={(dx, dy) => props.onWheel?.(dx, dy, size())}
      onZoom={(scale, x, y) => {
        if (!props.onZoom || !Number.isFinite(scale) || scale <= 0) return;
        const point = canvas?.toLocal({ x, y }) ?? pointer();
        if (point) props.onZoom(scale, { ...point, ...size() });
      }}
      onDoubleTap={() => props.onReset?.()}
    >
      <View repaintBoundary class="w-full h-full">
        <Canvas
          ref={element => { canvas = element; }}
          deferWhenOffscreen
          class="w-full h-full"
          onError={error => {
            console.error(`${props.label} · ${error.api ?? error.code} · ${error.message}`);
          }}
          draw={(ctx, dimensions) => {
            const plot = projected();
            if (!plot) return;
            const pal = canvasPalette(colorScheme());
            paint(ctx, plot, pal.buckets, pal.primary, dimensions.height);
          }}
        />
      </View>
      <If when={props.range}>
        {range => (
          <View
            repaintBoundary
            pointerEvents="none"
            class="absolute top-0 bg-primary/20"
            style={{
              height: size().height,
              left: range()[0] * size().width,
              width: (range()[1] - range()[0]) * size().width,
            }}
          />
        )}
      </If>
      <If when={props.cursor != null}>
        <View
          pointerEvents="none"
          class="absolute top-0 bottom-0 w-px bg-primary/65"
          style={{ left: (props.cursor ?? 0) * size().width }}
        />
        <If when={props.cursorLabel}>
          {label => (
            <View
              pointerEvents="none"
              class="absolute bottom-1 rounded bg-primary px-1.5 py-0.5 shrink-0"
              style={{
                left: Math.min(
                  Math.max(4, (props.cursor ?? 0) * size().width + 6),
                  Math.max(4, size().width - 68),
                ),
              }}
            >
              <Label size={10} mono onPrimary weight={500}>{label()}</Label>
            </View>
          )}
        </If>
      </If>
      <If when={props.tip && position()}>
        {() => {
          const raw = props.tip ?? "";
          const lines = raw.split("\n").filter(Boolean);
          const first = lines[0] ?? "";
          const dotIdx = lines.length === 1 ? first.indexOf(" · ") : -1;
          const title = dotIdx >= 0 ? first.slice(0, dotIdx) : first;
          const body = dotIdx >= 0 ? first.slice(dotIdx + 3) : lines.slice(1).join("\n");
          return (
            <View
              repaintBoundary
              pointerEvents="none"
              class="absolute px-3 py-2 rounded-xl bg-popover border border-input/90 shadow-2xl flex-col gap-1"
              style={{
                width: Math.min(320, Math.max(180, size().width - 16)),
                left: Math.min((position()?.x ?? 0) + 12, Math.max(0, size().width - 328)),
                top: Math.min(Math.max(0, (position()?.y ?? 0) + 12), Math.max(0, size().height - 54)),
              }}
            >
              <Label size={12} weight={600} lines={2}>{title}</Label>
              <If when={body}>
                <Label size={11} mono subtle lines={6}>{body}</Label>
              </If>
            </View>
          );
        }}
      </If>
    </View>
  );
}
