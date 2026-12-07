import { pointerPosition, signal, effect, untracked, Canvas, View, type CanvasRenderingContext2D, type Node } from "impasto";
import type { ProjectedCanvas } from "@app/devtools-core";
import { Label } from "../components/ui";
import { canvasPalette, schemeSignal } from "../theme/tokens";

type Position = { x: number; y: number; width: number; height: number };
export type PlotSize = Pick<Position, "width" | "height">;

function f64(input: Uint8Array | ArrayBuffer): Float64Array {
  const bytes = input instanceof Uint8Array ? input : new Uint8Array(input);
  if (bytes.byteLength % 8 !== 0) return new Float64Array();
  return bytes.byteOffset % 8 === 0
    ? new Float64Array(bytes.buffer, bytes.byteOffset, bytes.byteLength / 8)
    : new Float64Array(bytes.slice().buffer);
}

export function paint(ctx: CanvasRenderingContext2D, plot: ProjectedCanvas, colors: readonly string[], fallback: string) {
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
    ctx.lineWidth = width;
    ctx.strokeStyle = colors[color] ?? fallback;
    ctx.beginPath();
    ctx.polyline(f64(points));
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
  range?: [number, number];
  interactive?: boolean;
}) {
  const scheme = schemeSignal();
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
  return (
    <View
      accessibilityLabel={props.label}
      focusable={!!props.onKey}
      class="w-full min-h-0 relative shrink-0 bg-background overflow-hidden"
      classList={{
        "flex-1": props.height == null,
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
      onHover={() => {
        const p = pointer();
        if (p) {
          if (props.tip !== undefined) position.set(p);
          props.onHover?.(p);
        }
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
          draw={ctx => {
            const plot = projected();
            if (!plot) return;
            const pal = canvasPalette(scheme());
            paint(ctx, plot, pal.buckets, pal.primary);
          }}
        />
      </View>
      <If when={props.range}>
        {range => (
          <View
            repaintBoundary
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
          repaintBoundary
          class="absolute top-0 w-px bg-muted-foreground"
          style={{ height: size().height, left: (props.cursor ?? 0) * size().width }}
        />
      </If>
      <If when={props.tip && position()}>
        <View
          repaintBoundary
          class="absolute p-1.5 rounded bg-popover border border-input"
          style={{
            width: Math.min(300, size().width),
            left: Math.min((position()?.x ?? 0) + 12, Math.max(0, size().width - 300)),
            top: Math.min(Math.max(0, (position()?.y ?? 0) + 12), Math.max(0, size().height - 26)),
          }}
        >
          <Label size={11} mono lines={8}>{props.tip}</Label>
        </View>
      </If>
    </View>
  );
}
