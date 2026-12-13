import {
  cleanup,
  colorScheme,
  computed,
  createAnimationLoop,
  createOffscreenCanvas,
  effect,
  platformSettings,
  pointerPosition,
  signal,
  untracked,
  windowMetrics,
  Canvas,
  Overlay,
  View,
  type CanvasPattern,
  type CanvasRenderingContext2D,
  type GestureEvent,
  type Node,
  type OffscreenCanvas,
  type PointerEvent,
} from "impasto";
import type { HitRect, ProjectedCanvas } from "@app/devtools-core";
import { Label } from "../components/ui";
import { canvasPalette, type CanvasPalette } from "../theme/tokens";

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

function fitText(ctx: CanvasRenderingContext2D, text: string, maxWidth: number): string {
  if (maxWidth <= 8 || !text) return "";
  if (ctx.measureText(text).width <= maxWidth) return text;
  const ellipsis = "…";
  const ellipsisWidth = ctx.measureText(ellipsis).width;
  if (ellipsisWidth >= maxWidth) return "";
  let lo = 0;
  let hi = text.length;
  while (lo < hi) {
    const mid = (lo + hi + 1) >> 1;
    if (ctx.measureText(text.slice(0, mid)).width + ellipsisWidth <= maxWidth) {
      lo = mid;
    } else {
      hi = mid - 1;
    }
  }
  return lo > 0 ? `${text.slice(0, lo)}${ellipsis}` : "";
}

const hatchCache = new Map<string, OffscreenCanvas>();
function getHatchOffscreen(stroke: string): OffscreenCanvas | null {
  let cached = hatchCache.get(stroke);
  if (cached) return cached;
  try {
    const off = createOffscreenCanvas(8, 8);
    const hctx = off.getContext("2d");
    hctx.strokeStyle = stroke;
    hctx.lineWidth = 1;
    hctx.beginPath();
    hctx.moveTo(0, 8);
    hctx.lineTo(8, 0);
    hctx.moveTo(-4, 4);
    hctx.lineTo(4, -4);
    hctx.moveTo(4, 12);
    hctx.lineTo(12, 4);
    hctx.stroke();
    off.commit();
    hatchCache.set(stroke, off);
    return off;
  } catch {
    return null;
  }
}

export function paint(
  ctx: CanvasRenderingContext2D,
  plot: ProjectedCanvas,
  colors: readonly string[],
  fallback: string,
  height = 0,
  palette?: CanvasPalette,
) {
  const isDark = colorScheme() === "dark";
  const subtleStroke = isDark ? "rgba(255,255,255,0.10)" : "rgba(9,9,11,0.10)";
  let hatchPattern: CanvasPattern | null | undefined;

  for (const { color, style, rects } of plot.rectBuckets) {
    if (rects.byteLength === 0) continue;
    const coords = f64(rects);
    const fill = colors[color] ?? fallback;
    if (style === 2 && coords.length <= 2400) {
      // Rounded spans / flamegraph blocks / treemap tiles with crisp separation.
      ctx.fillStyle = fill;
      ctx.strokeStyle = subtleStroke;
      ctx.lineWidth = 0.75;
      for (let i = 0; i + 3 < coords.length; i += 4) {
        const x = coords[i]!;
        const y = coords[i + 1]!;
        const w = coords[i + 2]!;
        const h = coords[i + 3]!;
        if (w >= 4 && h >= 4) {
          const r = Math.min(3, w / 3, h / 3);
          ctx.beginPath();
          ctx.roundRect(x, y, w, h, r);
          ctx.fill();
          if (w >= 8 && h >= 8) ctx.stroke();
        } else {
          ctx.fillRect(x, y, w, h);
        }
      }
    } else if (style === 3) {
      // Sub-pixel aggregated minor spans rendered with diagonal hatch texture.
      if (hatchPattern === undefined) {
        const tile = getHatchOffscreen(withAlpha(palette?.secondary ?? fallback, 0.55));
        hatchPattern = tile ? ctx.createPattern(tile, "repeat") : null;
      }
      ctx.fillStyle = withAlpha(fill, 0.3);
      ctx.fillRects(coords);
      if (hatchPattern) {
        ctx.fillStyle = hatchPattern;
        ctx.fillRects(coords);
      }
    } else {
      ctx.fillStyle = fill;
      ctx.fillRects(coords);
    }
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

  for (const { color, width, fillArea, points } of plot.polylines) {
    if (points.byteLength < 32) continue;
    const pts = f64(points);
    const stroke = colors[color] ?? fallback;
    if (fillArea && pts.length >= 4 && height > 0) {
      const grad = ctx.createLinearGradient(0, 0, 0, height);
      grad.addColorStop(0, withAlpha(stroke, isDark ? 0.26 : 0.18));
      grad.addColorStop(1, withAlpha(stroke, 0.0));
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
    // Subtle live endpoint halo on single-series tracks (mirrors Gallery chart polish).
    if (fillArea && pts.length >= 2) {
      const lx = pts[pts.length - 2]!;
      const ly = pts[pts.length - 1]!;
      ctx.fillStyle = withAlpha(stroke, 0.25);
      ctx.beginPath();
      ctx.arc(lx, ly, 5.5, 0, Math.PI * 2);
      ctx.fill();
      ctx.fillStyle = stroke;
      ctx.beginPath();
      ctx.arc(lx, ly, 2.3, 0, Math.PI * 2);
      ctx.fill();
    }
  }

  ctx.textBaseline = "middle";
  for (const label of plot.labels) {
    if (label.maxWidth <= 0) continue;
    ctx.textAlign = label.align === 1 ? "center" : label.align === 2 ? "right" : "left";
    if (label.kind === 1) {
      // High-contrast label inside filled span/flamegraph/treemap block with measureText ellipsis.
      ctx.font = "10.5px Monospace";
      const clipped = fitText(ctx, label.text, label.maxWidth);
      if (!clipped) continue;
      ctx.fillStyle = isDark ? "rgba(255,255,255,0.94)" : "rgba(255,255,255,0.96)";
      ctx.fillText(clipped, label.x, label.y);
    } else if (label.kind === 2) {
      // Accent/budget pill badge.
      ctx.font = "10px Monospace";
      const tw = ctx.measureText(label.text).width;
      const pillW = Math.min(label.maxWidth, tw + 10);
      const pillX = label.align === 2 ? label.x - pillW : label.x;
      const badgeColor = colors[label.color] ?? fallback;
      ctx.fillStyle = withAlpha(badgeColor, isDark ? 0.22 : 0.14);
      ctx.beginPath();
      ctx.roundRect(pillX, label.y - 7.5, pillW, 15, 4);
      ctx.fill();
      ctx.fillStyle = badgeColor;
      ctx.textAlign = "center";
      ctx.fillText(label.text, pillX + pillW / 2, label.y);
    } else {
      ctx.font = "10px Monospace";
      const clipped = fitText(ctx, label.text, label.maxWidth);
      if (!clipped) continue;
      ctx.fillStyle = colors[label.color] ?? fallback;
      ctx.fillText(clipped, label.x, label.y);
    }
  }
}

function readModifiers(event: GestureEvent | undefined): {
  shift: boolean;
  meta: boolean;
  ctrl: boolean;
} {
  const pe = event as Partial<PointerEvent> | undefined;
  return {
    shift: !!pe?.shiftKey,
    meta: !!pe?.metaKey,
    ctrl: !!pe?.ctrlKey,
  };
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
  /** Unified primary drag handler (plain drag = pan). Return `false` when clamped at a bound. */
  onPan?: (dx: number, dy: number, size: PlotSize) => boolean | void;
  /** Unified Shift+Drag brush selection handler (normalized 0..1 fractions). */
  onBrush?: (startFrac: number, endFrac: number, done: boolean) => void;
  /** Legacy drag callback preserved for custom consumers & tests. */
  onDrag?: (point: Position, dx: number, dy: number) => void;
  onDragEnd?: () => void;
  onWheel?: (dx: number, dy: number, size: PlotSize, event?: GestureEvent) => void;
  onZoom?: (scale: number, point: Position) => void;
  onViewport?: (start: number, end: number) => void;
  verticalDrag?: boolean;
  /** Enable smooth fling coast inertia after releasing a pan drag. */
  inertia?: boolean;
  /** Show immediate pixel preview shift while panning async charts (e.g. Flamegraph). */
  previewPan?: boolean;
  /** Dynamic Layer 1 hover/focus highlight rectangle (zero Rust re-projection). */
  highlight?: HitRect;
  /** Dynamic Layer 1 persistent selection outline (zero Rust re-projection). */
  selection?: HitRect;
  /** Optional content key: skips re-projection when key and canvas dimensions are unchanged. */
  cacheKey?: string | number;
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
  /** Non-blocking message shown over the canvas when `project()` returns undefined, keeping gestures alive. */
  emptyMessage?: string;
}) {
  const size = signal<PlotSize>({ width: 0, height: 0 });
  const hoverScene = signal<{ x: number; y: number } | undefined>(undefined, {
    equals: (a, b) =>
      a === b || (!!a && !!b && Math.round(a.x) === Math.round(b.x) && Math.round(a.y) === Math.round(b.y)),
  });
  const mode = signal<"idle" | "pan" | "brush">("idle");
  const brushRange = signal<[number, number] | undefined>(undefined);
  const previewShiftX = signal(0);
  const projected = signal<ProjectedCanvas | undefined>(undefined);
  const sameRect = (a: HitRect | undefined, b: HitRect | undefined) =>
    a === b || (!!a && !!b && a.x === b.x && a.y === b.y && a.w === b.w && a.h === b.h);
  const resolvedSelection = signal<HitRect | undefined>(undefined, { equals: sameRect });
  const resolvedHighlight = signal<HitRect | undefined>(undefined, { equals: sameRect });

  let canvas: Node | null = null;
  let view: Node | null = null;
  let prevMinX = Number.NaN;
  let prevMaxX = Number.NaN;

  // Layer 0 OffscreenCanvas GPU texture cache.
  let offscreen: OffscreenCanvas | null = null;
  let offscreenW = 0;
  let offscreenH = 0;
  let offscreenDpr = 0;
  let cachedPlot: ProjectedCanvas | undefined;
  let cachedScheme: string | undefined;

  function disposeOffscreen() {
    if (offscreen) {
      try { offscreen.dispose(); } catch {}
      offscreen = null;
      offscreenW = 0;
      offscreenH = 0;
      cachedPlot = undefined;
      cachedScheme = undefined;
    }
  }
  cleanup(disposeOffscreen);

  // Fling inertia state on the shared FrameClock (auto-manages frame rate, reduceMotion & cleanup).
  let velocityX = 0;
  let activeInertiaV = 0;
  const inertiaLoop = createAnimationLoop(
    (dtMs) => {
      const dt = (dtMs > 0 ? dtMs : 16.6667) / 1000;
      const stepX = activeInertiaV * dt;
      activeInertiaV *= Math.exp(-dt / 0.14);
      if (Math.abs(activeInertiaV) < 18 || Math.abs(stepX) < 0.25) {
        activeInertiaV = 0;
        velocityX = 0;
        return false;
      }
      const s = size();
      if (s.width > 0 && props.onPan?.(stepX, 0, s) === false) {
        activeInertiaV = 0;
        velocityX = 0;
        return false;
      }
      return true;
    },
    { maxDtMs: 32, frameRate: "high", respectReduceMotion: true },
  );

  function cancelInertia() {
    velocityX = 0;
    activeInertiaV = 0;
    inertiaLoop.stop();
  }

  function startInertia() {
    if (!props.inertia || !props.onPan || platformSettings().reduceMotion) return;
    if (Math.abs(velocityX) < 40) {
      velocityX = 0;
      return;
    }
    const clamped = Math.max(-2400, Math.min(2400, velocityX));
    cancelInertia();
    activeInertiaV = clamped;
    inertiaLoop.start();
  }

  let prevCacheKey: string | number | undefined;
  let prevCacheW = 0;
  let prevCacheH = 0;
  effect(() => {
    const { width, height } = size();
    const key = props.cacheKey;
    if (width <= 0 || height <= 0) {
      prevCacheKey = undefined;
      prevCacheW = 0;
      prevCacheH = 0;
      projected.set(undefined);
      return;
    }
    if (
      key !== undefined &&
      key === prevCacheKey &&
      width === prevCacheW &&
      height === prevCacheH &&
      untracked(projected) !== undefined
    ) {
      return;
    }
    const nextPlot = key !== undefined
      ? untracked(() => props.project(width, height))
      : props.project(width, height);
    prevCacheKey = key;
    prevCacheW = width;
    prevCacheH = height;
    projected.set(nextPlot);
    if (untracked(previewShiftX) !== 0) previewShiftX.set(0);
    if (nextPlot && (nextPlot.minX !== prevMinX || nextPlot.maxX !== prevMaxX)) {
      prevMinX = nextPlot.minX;
      prevMaxX = nextPlot.maxX;
      untracked(() => props.onViewport?.(nextPlot.minX, nextPlot.maxX));
    }
  });

  effect(() => {
    resolvedSelection.set(props.selection);
  });
  effect(() => {
    resolvedHighlight.set(props.highlight);
  });

  // Gesture state machine fields.
  let shiftHeldOnDown = false;
  let brushAnchorFrac = 0;
  let draggedDuringGesture = false;
  let lastDragTimeMs = 0;

  const localPoint = (event?: GestureEvent): Position | undefined => {
    const s = size();
    if (s.width <= 0 || s.height <= 0) return undefined;
    if (event && Number.isFinite(event.localX) && Number.isFinite(event.localY)) {
      return { x: event.localX, y: event.localY, ...s };
    }
    const p = canvas?.toLocal(pointerPosition());
    return p ? { ...p, ...s } : undefined;
  };

  const emitHover = (point?: Position, scenePt?: { x: number; y: number }) => {
    if (!point) return;
    if (props.tip !== undefined) {
      hoverScene.set(scenePt ?? pointerPosition());
    }
    props.onHover?.(point);
  };

  function resetGesture() {
    mode.set("idle");
    brushRange.set(undefined);
    previewShiftX.set(0);
    shiftHeldOnDown = false;
    cancelInertia();
  }

  const activeRange = () => brushRange() ?? props.range;

  // Separate tooltip text content from pointer coordinates so moving the cursor
  // across the same bar/span only updates the compositor translate transform and
  // avoids re-setting or re-shaping tooltip Label text.
  const tooltipContent = computed(
    () => {
      const raw = props.tip ?? "";
      if (!raw) return undefined;
      const lines = raw.split("\n").filter(Boolean);
      const first = lines[0] ?? "";
      const dotIdx = lines.length === 1 ? first.indexOf(" · ") : -1;
      return {
        title: dotIdx >= 0 ? first.slice(0, dotIdx) : first,
        body: dotIdx >= 0 ? first.slice(dotIdx + 3) : lines.slice(1).join("\n"),
        estH: Math.min(180, 32 + lines.length * 16),
      };
    },
    {
      equals: (a, b) =>
        a === b || (!!a && !!b && a.title === b.title && a.body === b.body && a.estH === b.estH),
    },
  );

  const tooltipVisible = computed(() => hoverScene() !== undefined && tooltipContent() !== undefined);

  const tooltipPos = computed(
    () => {
      const pt = hoverScene();
      const content = tooltipContent();
      if (!pt || !content) return { left: 0, top: 0, width: 180 };
      const win = windowMetrics();
      const winW = win.width || 1400;
      const winH = win.height || 880;
      const tipW = Math.min(320, Math.max(180, winW - 24));
      const left = pt.x + 14 + tipW <= winW - 8
        ? pt.x + 14
        : Math.max(8, pt.x - tipW - 14);
      const top = pt.y + 14 + content.estH <= winH - 8
        ? pt.y + 14
        : Math.max(8, pt.y - content.estH - 12);
      return { left: Math.round(left), top: Math.round(top), width: tipW };
    },
    {
      equals: (a, b) => a.left === b.left && a.top === b.top && a.width === b.width,
    },
  );

  const hasDrag = () => Boolean(props.onPan || props.onBrush || props.onDrag);

  return (
    <View
      accessibilityLabel={props.label}
      focusable={!!props.onKey}
      class="w-full min-h-0 relative shrink-0 overflow-hidden"
      classList={{
        "flex-1": props.height == null,
        "bg-muted/45 rounded-lg border border-border": !!props.framed,
        "bg-background": !props.framed,
        "cursor-grabbing": mode() === "pan",
        "cursor-crosshair": mode() === "brush",
        "cursor-grab": mode() === "idle" && !!props.interactive,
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
      dragClaim={hasDrag() ? (props.verticalDrag ? "free" : "horizontal") : "none"}
      onKey={props.onKey}
      onKeyUp={props.onKeyUp}
      onText={props.onKey ? text => { if (text.length === 1) props.onKey?.(text); } : undefined}
      onBlur={() => {
        resetGesture();
        props.onBlur?.();
      }}
      onSecondaryClick={props.onContext ? event => {
        const pe = event as Partial<PointerEvent>;
        const scenePt =
          Number.isFinite(pe.sceneX) && Number.isFinite(pe.sceneY)
            ? { x: pe.sceneX!, y: pe.sceneY! }
            : pointerPosition();
        const pt = localPoint(event);
        if (pt) props.onContext?.(pt, scenePt);
      } : undefined}
      onPointerDown={event => {
        cancelInertia();
        draggedDuringGesture = false;
        shiftHeldOnDown = !!event.shiftKey;
        if (view !== null && props.onKey) view.focus();
        const pt = localPoint(event);
        if (pt) {
          brushAnchorFrac = Math.max(0, Math.min(1, pt.x / Math.max(1, pt.width)));
          props.onPress?.(pt);
        }
      }}
      onPointerCancel={() => {
        resetGesture();
        props.onDragEnd?.();
      }}
      onClick={event => {
        if (draggedDuringGesture) {
          draggedDuringGesture = false;
          return;
        }
        const pt = localPoint(event);
        if (pt) props.onClick?.(pt);
      }}
      onHover={event => emitHover(localPoint(event))}
      onPointerMove={event => {
        if (mode() !== "idle") return;
        const pt = localPoint(event);
        emitHover(pt, { x: event.sceneX, y: event.sceneY });
      }}
      onLeave={() => {
        hoverScene.set(undefined);
        props.onLeave?.();
      }}
      onDragBegin={event => {
        cancelInertia();
        draggedDuringGesture = true;
        lastDragTimeMs = performance.now();
        velocityX = 0;
        const mods = readModifiers(event);
        const isBrush = Boolean(props.onBrush) && (shiftHeldOnDown || mods.shift);
        if (isBrush) {
          mode.set("brush");
          const pt = localPoint(event);
          if (pt) {
            const frac = Math.max(0, Math.min(1, pt.x / Math.max(1, pt.width)));
            brushAnchorFrac = frac;
            brushRange.set([frac, frac]);
          }
        } else {
          mode.set("pan");
        }
      }}
      onDragBy={(dx, dy, event) => {
        const s = size();
        if (s.width <= 0) return;
        const now = performance.now();
        const dt = Math.max(1, now - lastDragTimeMs) / 1000;
        lastDragTimeMs = now;
        const pt = localPoint(event);
        if (mode() === "brush" && props.onBrush && pt) {
          const cur = Math.max(0, Math.min(1, pt.x / Math.max(1, pt.width)));
          const lo = Math.min(brushAnchorFrac, cur);
          const hi = Math.max(brushAnchorFrac, cur);
          brushRange.set([lo, hi]);
          props.onBrush(lo, hi, false);
          return;
        }
        if (props.onPan) {
          velocityX = velocityX * 0.45 + (dx / dt) * 0.55;
          if (props.previewPan) {
            previewShiftX.update(prev => prev + dx);
          }
          props.onPan(dx, dy, s);
          return;
        }
        if (pt && props.onDrag) {
          props.onDrag(pt, dx, dy);
        }
      }}
      onDragEnd={() => {
        const currentMode = mode();
        const range = brushRange();
        mode.set("idle");
        brushRange.set(undefined);
        previewShiftX.set(0);
        shiftHeldOnDown = false;
        if (currentMode === "brush" && range && props.onBrush) {
          if (range[1] - range[0] > 0.004) {
            props.onBrush(range[0], range[1], true);
          }
        } else if (currentMode === "pan") {
          startInertia();
        }
        props.onDragEnd?.();
      }}
      onWheel={(dx, dy, event) => {
        cancelInertia();
        const s = size();
        if (s.width <= 0) return;
        const mods = readModifiers(event);
        if ((mods.meta || mods.ctrl) && props.onZoom) {
          event.preventDefault();
          const pt = localPoint(event) ?? { x: s.width / 2, y: s.height / 2, ...s };
          const delta = dy || dx;
          if (delta !== 0) {
            const scale = Math.exp(-delta * 0.0045);
            props.onZoom(scale, pt);
          }
          return;
        }
        if (mods.shift && props.onPan) {
          const horiz = dy || dx;
          if (horiz !== 0) {
            event.preventDefault();
            props.onPan(-horiz, 0, s);
          }
          return;
        }
        if (props.onPan && Math.abs(dx) > Math.abs(dy) * 1.2 && Math.abs(dx) > 0.5) {
          event.preventDefault();
          props.onPan(-dx, 0, s);
          return;
        }
        props.onWheel?.(dx, dy, s, event);
      }}
      onZoom={(scale, x, y) => {
        cancelInertia();
        if (!props.onZoom || !Number.isFinite(scale) || scale <= 0) return;
        const p = canvas?.toLocal({ x, y }) ?? localPoint();
        if (p) props.onZoom(scale, { ...p, ...size() });
      }}
      onDoubleTap={() => {
        cancelInertia();
        props.onReset?.();
      }}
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
            if (!plot || dimensions.width <= 0 || dimensions.height <= 0) {
              if (dimensions.width > 0 && dimensions.height > 0) {
                ctx.clearRect(0, 0, dimensions.width, dimensions.height);
              }
              return;
            }
            const scheme = colorScheme();
            const pal = canvasPalette(scheme);
            const dpr = Math.min(2, Math.max(1, Math.round(dimensions.pixelRatio || 1)));
            const pw = Math.round(dimensions.width * dpr);
            const ph = Math.round(dimensions.height * dpr);
            const canCache = pw >= 1 && ph >= 1 && pw <= 4096 && ph <= 4096;

            if (canCache) {
              if (!offscreen || offscreenW !== pw || offscreenH !== ph || offscreenDpr !== dpr) {
                disposeOffscreen();
                try {
                  offscreen = createOffscreenCanvas(pw, ph);
                  offscreenW = pw;
                  offscreenH = ph;
                  offscreenDpr = dpr;
                } catch {
                  offscreen = null;
                }
              }
              if (offscreen && (cachedPlot !== plot || cachedScheme !== scheme)) {
                const octx = offscreen.getContext("2d");
                octx.resetTransform();
                octx.clearRect(0, 0, pw, ph);
                octx.scale(dpr, dpr);
                paint(octx, plot, pal.buckets, pal.primary, dimensions.height, pal);
                offscreen.commit();
                cachedPlot = plot;
                cachedScheme = scheme;
              }
            } else {
              disposeOffscreen();
            }

            const shiftX = props.previewPan ? previewShiftX() : 0;
            if (offscreen) {
              ctx.drawImage(offscreen, shiftX, 0, dimensions.width, dimensions.height);
            } else {
              if (shiftX !== 0) {
                ctx.save();
                ctx.translate(shiftX, 0);
              }
              paint(ctx, plot, pal.buckets, pal.primary, dimensions.height, pal);
              if (shiftX !== 0) ctx.restore();
            }

            // Layer 1 persistent selection outline — zero Rust re-projection.
            const sel = resolvedSelection();
            if (sel && sel.w > 0 && sel.h > 0) {
              ctx.save();
              ctx.strokeStyle = pal.accent;
              ctx.lineWidth = 1.5;
              const left = sel.x + shiftX;
              const right = left + sel.w;
              ctx.beginPath();
              ctx.moveTo(left, sel.y);
              ctx.lineTo(left, sel.y + sel.h);
              ctx.moveTo(right, sel.y);
              ctx.lineTo(right, sel.y + sel.h);
              ctx.stroke();
              ctx.restore();
            }

            // Layer 1 dynamic hover highlight — zero Rust re-projection.
            const hl = resolvedHighlight();
            if (hl && hl.w > 0 && hl.h > 0) {
              ctx.save();
              ctx.fillStyle = withAlpha(pal.accent, scheme === "dark" ? 0.22 : 0.16);
              ctx.strokeStyle = pal.accent;
              ctx.lineWidth = 1.5;
              const r = Math.min(3, hl.w / 3, hl.h / 3);
              ctx.beginPath();
              ctx.roundRect(hl.x + shiftX, hl.y, hl.w, hl.h, r);
              ctx.fill();
              ctx.stroke();
              ctx.restore();
            }
          }}
        />
      </View>

      {/* Layer 2: Empty-window overlay (keeps canvas mounted & gestures active) */}
      <If when={!projected() && props.emptyMessage}>
        {message => (
          <View
            pointerEvents="none"
            class="absolute inset-0 items-center justify-center"
          >
            <Label size={11} subtle>{message()}</Label>
          </View>
        )}
      </If>

      {/* Layer 2: Compositor-thread range selection overlay */}
      <If when={activeRange()}>
        {range => {
          const left = () => Math.max(0, range()[0] * size().width);
          const width = () => Math.max(2, (range()[1] - range()[0]) * size().width);
          return (
            <View
              repaintBoundary
              pointerEvents="none"
              class="absolute top-0 left-0 bg-primary/18 border-l border-r border-primary/70"
              style={{
                height: size().height,
                width: width(),
                translate: `${left()}px 0px`,
              }}
            />
          );
        }}
      </If>

      {/* Layer 2: Compositor-thread crosshair hairline & label pill (zero Taffy layout) */}
      <If when={props.cursor != null}>
        <View
          repaintBoundary
          pointerEvents="none"
          class="absolute top-0 left-0 bottom-0 w-px bg-primary/75"
          style={{ translate: `${(props.cursor ?? 0) * size().width}px 0px` }}
        />
        <If when={props.cursorLabel}>
          {label => {
            const pillX = () =>
              Math.round(
                Math.min(
                  Math.max(4, (props.cursor ?? 0) * size().width + 6),
                  Math.max(4, size().width - 76),
                ),
              );
            return (
              <View
                repaintBoundary
                pointerEvents="none"
                class="absolute bottom-1 left-0 w-[68px] items-center rounded bg-primary px-1.5 py-0.5 shrink-0"
                style={{ translate: `${pillX()}px 0px` }}
              >
                <Label size={10} mono onPrimary weight={500} lines={1}>{label()}</Label>
              </View>
            );
          }}
        </If>
      </If>

      {/* Layer 2: TopLayer Overlay Tooltip — never clipped by overflow-hidden */}
      <If when={tooltipVisible()}>
        <Overlay pointerEvents="none" class="absolute inset-0">
          <View
            repaintBoundary
            pointerEvents="none"
            class="absolute top-0 left-0 px-3 py-2 rounded-lg bg-popover border border-border shadow-xl flex-col gap-1"
            style={{
              width: tooltipPos().width,
              translate: `${tooltipPos().left}px ${tooltipPos().top}px`,
            }}
          >
            <Label size={12} weight={600} lines={2}>{tooltipContent()?.title ?? ""}</Label>
            <If when={tooltipContent()?.body}>
              {body => <Label size={11} mono subtle lines={6}>{body()}</Label>}
            </If>
          </View>
        </Overlay>
      </If>
    </View>
  );
}
