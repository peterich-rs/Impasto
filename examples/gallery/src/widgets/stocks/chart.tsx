import { computed, signal, effect, cleanup, createAnimationLoop, onLayout, platformSettings, untracked, type CanvasRenderingContext2D, type Node, Canvas, Text, View, pointerPosition } from "impasto";
import { Row } from "../../ui/index.tsx";
import { loc } from "../../copy.ts";
import { fmtPrice } from "../../format.ts";
import { series, type MinuteBar, type Period } from "../../engine/analytics.ts";
import type { StockSnapshot } from "../../engine/stock-snapshot.ts";
import { LivePulseDot } from "../../shaders/index.tsx";
import { marketRunning } from "../../state/quotes-provider.tsx";
import { Action, colors, compact, Legend, Section, Segments, tone, useLegendNumberStyle } from "./ui.tsx";
import { barLabel, buildChartGeometry, computeChartScale, paintChart, resolveSelection, type ChartScale } from "./chart-model.ts";

export { dot, stroke } from "./chart-model.ts";

const periods = ["intraday", "1m", "5m", "15m", "1D"] as const;
const averages = [5, 10, 20] as const;
const PULSE_SIZE = 32;
const averageColor = (length: number) => length === 5 ? colors.lime : length === 10 ? colors.blue : colors.amber;

function average(bars: readonly { c: number }[], index: number, length: number): number | undefined {
  if (index < length - 1) return undefined;
  let sum = 0;
  for (let offset = 0; offset < length; offset++) sum += bars[index - offset]!.c;
  return sum / length;
}

export function StockChart(props: { snapshot: StockSnapshot; height: number }) {
  const numberStyle = useLegendNumberStyle();
  const period = signal<Period>("intraday");
  const selectedTime = signal<number | null>(null);
  const startOffset = signal(0);
  const slot = signal(6);
  const size = signal<{ width: number; height: number } | null>(null);
  const animatedScale = signal<ChartScale | null>(null);
  const symbol = computed(() => props.snapshot.quote.symbol);
  let canvasNode: Node | null = null;
  let hovered = false;
  let dragging = false;
  let wheelAxis: "none" | "horizontal" | "vertical" = "none";
  let wheelAccX = 0;
  let wheelAccY = 0;
  let lastWheelMs = 0;

  const intraday = () => period() === "intraday";
  const data = computed(() => {
    const { minutes, history, quote } = props.snapshot;
    return series(period(), minutes, history, quote);
  });
  const ref = computed(() => props.snapshot.quote.prevClose);
  const targetScale = computed(() => {
    const box = size();
    if (!box) return null;
    return computeChartScale({
      bars: data(),
      period: period(),
      startOffset: startOffset(),
      slot: slot(),
      width: box.width,
      height: box.height,
      previous: ref(),
    });
  });

  const scaleSettled = (current: ChartScale, goal: ChartScale) => {
    const span = Math.max(goal.high - goal.low, 0.01);
    const priceEps = span * 0.001;
    const volumeEps = Math.max(goal.volumeScale * 0.003, 1);
    return (
      Math.abs(current.low - goal.low) <= priceEps &&
      Math.abs(current.high - goal.high) <= priceEps &&
      Math.abs(current.volumeScale - goal.volumeScale) <= volumeEps
    );
  };

  // Demand-driven animation loop on the shared FrameClock (never triggers GlobalFrameHook).
  const scaleLoop = createAnimationLoop(
    (dtMs) => {
      const current = untracked(animatedScale);
      const goal = untracked(targetScale);
      if (!current || !goal || platformSettings().reduceMotion) {
        animatedScale.set(null);
        return false;
      }
      const dt = dtMs > 0 ? dtMs : 16;
      const alpha = 1 - Math.exp(-dt / 80);
      const next: ChartScale = {
        low: current.low + (goal.low - current.low) * alpha,
        high: current.high + (goal.high - current.high) * alpha,
        volumeScale: current.volumeScale + (goal.volumeScale - current.volumeScale) * alpha,
      };
      if (scaleSettled(next, goal)) {
        animatedScale.set(null);
        return false;
      }
      animatedScale.set(next);
      return true;
    },
    { maxDtMs: 50, frameRate: "high", respectReduceMotion: true },
  );

  const animateScaleFrom = (before: ChartScale | null) => {
    const after = targetScale();
    if (!before || !after || platformSettings().reduceMotion || scaleSettled(before, after)) {
      scaleLoop.stop();
      animatedScale.set(null);
      return;
    }
    if (!untracked(animatedScale)) {
      animatedScale.set(before);
    }
    scaleLoop.start();
  };

  effect(() => {
    symbol();
    scaleLoop.stop();
    animatedScale.set(null);
    startOffset.set(0);
    wheelAxis = "none";
    wheelAccX = 0;
    wheelAccY = 0;
  });

  const geometry = computed(() => {
    const box = size();
    if (!box) return null;
    return buildChartGeometry({
      bars: data(),
      period: period(),
      startOffset: startOffset(),
      slot: slot(),
      width: box.width,
      height: box.height,
      previous: ref(),
      scale: animatedScale() ?? undefined,
    });
  });

  const overlayBox = computed(() => {
    const geo = geometry();
    const top = geo?.top ?? 0;
    const plot = geo?.plot ?? 0;
    const volumeBottom = geo?.volumeBottom ?? 0;
    return { top, plot, volumeBottom };
  }, { equals: (a, b) => a.top === b.top && a.plot === b.plot && a.volumeBottom === b.volumeBottom });

  const liveMarker = computed(() => {
    const geo = geometry();
    if (!geo?.marker) return null;
    return { x: geo.marker.x, y: geo.marker.y, color: geo.lastTone };
  });
  const hasLiveMarker = computed(() => liveMarker() !== null);

  effect(() => {
    const time = selectedTime();
    if (time === null) return;
    const geo = geometry();
    const bars = data();
    if (!geo || resolveSelection(time, bars, geo.first, geo.end) === null) selectedTime.set(null);
  });

  const focusedIndex = () => {
    const bars = data();
    const time = selectedTime();
    if (time === null) return bars.length - 1;
    const geo = geometry();
    const selected = geo ? resolveSelection(time, bars, geo.first, geo.end) : null;
    return Math.min(bars.length - 1, selected ?? bars.length - 1);
  };
  const focus = () => data()[focusedIndex()];
  const focusPrice = computed(() => fmtPrice(focus()?.c ?? 0));
  const focusColor = computed(() => tone((focus()?.c ?? ref()) - ref()));
  const focusAverage = computed(() => fmtPrice((focus() as MinuteBar | undefined)?.avg ?? 0));
  const focusVolume = computed(() => compact(focus()?.v ?? 0));

  const stepSelection = (direction: -1 | 1) => {
    const geo = geometry();
    if (!geo) return;
    const current = resolveSelection(selectedTime(), data(), geo.first, geo.end);
    const next = current === null ? geo.end - 1 : Math.max(geo.first, Math.min(geo.end - 1, current + direction));
    selectedTime.set(data()[next]?.t ?? null);
  };

  const readout = computed(() => {
    const time = selectedTime();
    if (time === null) return null;
    const geo = geometry();
    const bars = data();
    const index = geo ? resolveSelection(time, bars, geo.first, geo.end) : null;
    if (!geo || index === null) return null;
    const bar = bars[index]!;
    const x = geo.xAt(index);
    const y = geo.yAt(bar.c);
    const tooltipWidth = Math.min(138, geo.plot - 4);
    return {
      x,
      y,
      boxX: x > geo.plot / 2 ? Math.max(1, x - tooltipWidth - 8) : Math.min(geo.plot - tooltipWidth, x + 8),
      title: `${barLabel(period(), bars, bar)} · ${fmtPrice(bar.c)}`,
      ohlc: geo.intraday ? [] : [
        `${loc("开", "O")} ${fmtPrice(bar.o)}  ${loc("高", "H")} ${fmtPrice(bar.h)}`,
        `${loc("低", "L")} ${fmtPrice(bar.l)}  ${loc("收", "C")} ${fmtPrice(bar.c)}`,
      ],
      volume: `${loc("成交量", "Volume")} ${compact(bar.v)}`,
      dot: tone(bar.c - geo.previous),
    };
  });

  const lastReadout = signal<ReturnType<typeof readout>>(null);
  effect(() => {
    const next = readout();
    if (next) lastReadout.set(next);
  });

  const tooltipWidth = () => Math.max(0, Math.min(138, overlayBox().plot - 4));
  const tooltipLine = () => ({
    width: Math.max(0, tooltipWidth() - 16),
    height: 12,
    flexShrink: 0,
    fontSize: 10,
    numberOfLines: 1,
    textOverflow: "ellipsis" as const,
    color: colors.ink,
  });

  const pick = (position = pointerPosition()) => {
    const point = canvasNode?.toLocal(position);
    const geo = geometry();
    if (!point || !geo) return;
    const index = geo.hit(point.x);
    const bar = index === null ? undefined : data()[index];
    selectedTime.set(bar ? bar.t : null);
  };

  const insideChart = () => {
    const point = canvasNode?.toLocal(pointerPosition());
    const geo = geometry();
    if (!point || !geo) return false;
    return point.x >= 0 && point.y >= 0 && point.x <= geo.width && point.y <= geo.height;
  };

  const select = (next: Period) => {
    scaleLoop.stop();
    animatedScale.set(null);
    startOffset.set(0);
    wheelAxis = "none";
    wheelAccX = 0;
    wheelAccY = 0;
    period.set(next);
  };

  const panByPixels = (pixelDeltaX: number) => {
    const geo = geometry();
    if (!geo || geo.intraday || geo.step <= 0) return;
    const before = untracked(animatedScale) ?? geo.targetScale;
    const deltaBars = -pixelDeltaX / geo.step;
    let moved = false;
    startOffset.update((value) => {
      const next = Math.max(0, Math.min(geo.maxOffset, value + deltaBars));
      if (Math.abs(next - value) < 1e-6) return value;
      moved = true;
      return next;
    });
    if (moved) {
      animateScaleFrom(before);
      if (hovered && selectedTime() !== null) pick();
    }
  };

  cleanup(onLayout(() => {
    if (canvasNode === null) return;
    const box = canvasNode.rect();
    size.update((previous) =>
      previous && previous.width === box.width && previous.height === box.height
        ? previous
        : { width: box.width, height: box.height },
    );
  }));

  // Reads only chart geometry; crosshair stays on its own repaintBoundary layer.
  const draw = (ctx: CanvasRenderingContext2D) => {
    const geo = geometry();
    if (geo) paintChart(ctx, geo);
  };

  const plot = (
    <Canvas
      style={{ width: "100%", height: props.height }}
      deferWhenOffscreen={false}
      ref={(next) => { canvasNode = next; }}
      draw={draw}
    />
  );

  return (
    <Section>
      <Row style={{ alignItems: "center", justifyContent: "space-between", flexWrap: "wrap", gap: 4 }}>
        <Segments
          options={periods}
          selected={period()}
          label={(item) => item === "intraday" ? loc("分时", "Intraday") : item}
          onSelect={select}
        />
        <Row style={{ gap: 4 }}>
          <Action label="‹" title={loc("上一个数据点", "Previous chart point")} onClick={() => stepSelection(-1)} />
          <Action label="›" title={loc("下一个数据点", "Next chart point")} onClick={() => stepSelection(1)} />
        </Row>
      </Row>
      <Row style={{ alignItems: "baseline", flexWrap: "wrap", gap: 12, minHeight: 16 }}>
        <If
          when={intraday()}
          else={
            <Each of={averages}>
              {(item) => {
                const value = computed(() => fmtPrice(average(data(), focusedIndex(), item()) ?? focus()?.c ?? 0));
                return <Legend color={averageColor(item())} label={`MA${item()}`} valueStyle={numberStyle()} value={value()} />;
              }}
            </Each>
          }
        >
          <Legend label={loc("价格", "Price")} value={focusPrice()} color={focusColor()} valueStyle={numberStyle()} />
          <Legend label={loc("均价", "Avg")} value={focusAverage()} color={colors.amber} valueStyle={numberStyle()} />
          <Legend label={loc("量", "Vol")} value={focusVolume()} color={colors.faint} valueStyle={numberStyle()} />
        </If>
      </Row>
      <View
        style={{ height: props.height, width: "100%" }}
        focusable
        accessibilityLabel={loc(`${symbol()} 走势图`, `${symbol()} chart`)}
        dragClaim="horizontal"
        onPointerDown={(event) => pick({ x: event.sceneX, y: event.sceneY })}
        onPointerCancel={() => { dragging = false; selectedTime.set(null); }}
        onKey={(key) => {
          if (key === "Left") stepSelection(-1);
          if (key === "Right") stepSelection(1);
          if (key === "Escape") selectedTime.set(null);
        }}
        onPointerEnter={() => { hovered = true; pick(); }}
        onPointerLeave={() => { hovered = false; if (!dragging && !insideChart()) selectedTime.set(null); }}
        onRelease={() => { if (!hovered && !dragging) selectedTime.set(null); }}
        onDragBegin={() => { dragging = true; pick(); }}
        onDragBy={() => pick()}
        onDragEnd={() => { dragging = false; if (!hovered) selectedTime.set(null); }}
        onWheel={(dx, dy, event) => {
          if (intraday()) return;
          const now = Date.now();
          if (dx === 0 && dy === 0) {
            wheelAxis = "none";
            wheelAccX = 0;
            wheelAccY = 0;
            return;
          }
          if (now - lastWheelMs > 120) {
            wheelAxis = "none";
            wheelAccX = 0;
            wheelAccY = 0;
          }
          lastWheelMs = now;

          if ("shiftKey" in event && event.shiftKey) {
            const horiz = dx !== 0 ? dx : dy;
            if (horiz !== 0) {
              wheelAxis = "horizontal";
              event.preventDefault();
              panByPixels(horiz);
            }
            return;
          }

          if (wheelAxis === "horizontal") {
            event.preventDefault();
            if (dx !== 0) panByPixels(dx);
            return;
          }
          if (wheelAxis === "vertical") return;

          wheelAccX += dx;
          wheelAccY += dy;
          const absX = Math.abs(wheelAccX);
          const absY = Math.abs(wheelAccY);

          if (Math.abs(dx) > 0 && absX >= absY) {
            wheelAxis = "horizontal";
            const total = wheelAccX;
            wheelAccX = 0;
            wheelAccY = 0;
            event.preventDefault();
            panByPixels(total);
            return;
          }
          if (absY >= 5 && absY > absX * 1.4) {
            wheelAxis = "vertical";
            return;
          }
          if (Math.abs(dx) > 0 && absX + absY < 6) {
            event.preventDefault();
          }
        }}
        onZoom={(scale) => {
          if (intraday()) return;
          const geo = geometry();
          const before = untracked(animatedScale) ?? geo?.targetScale ?? null;
          const nextSlot = Math.max(3, Math.min(18, slot() * scale));
          slot.set(nextSlot);
          const box = size();
          if (box) {
            const plot = box.width - 52;
            const count = Math.max(1, Math.floor(plot / nextSlot));
            const maxOffset = Math.max(0, data().length - Math.min(data().length, count));
            startOffset.update((value) => Math.max(0, Math.min(maxOffset, value)));
          }
          animateScaleFrom(before);
        }}
      >
        {plot}
        <If when={hasLiveMarker()}>
          <View
            repaintBoundary
            pointerEvents="none"
            style={{
              position: "absolute",
              top: 0,
              left: 0,
              width: PULSE_SIZE,
              height: PULSE_SIZE,
              translate: `${(liveMarker()?.x ?? 0) - PULSE_SIZE / 2}px ${(liveMarker()?.y ?? 0) - PULSE_SIZE / 2}px`,
            }}
          >
            <LivePulseDot
              color={liveMarker()?.color ?? colors.dim}
              size={PULSE_SIZE}
              active={marketRunning()}
              style={{ left: 0, top: 0 }}
            />
          </View>
        </If>
        <View
          repaintBoundary
          pointerEvents="none"
          style={{
            position: "absolute",
            top: 0,
            left: 0,
            width: "100%",
            height: props.height,
            opacity: readout() ? 1 : 0,
          }}
        >
          <View
            style={{
              position: "absolute",
              left: 0,
              top: overlayBox().top,
              width: 1,
              height: overlayBox().volumeBottom - overlayBox().top,
              backgroundColor: colors.dim,
              translate: `${lastReadout()?.x ?? 0}px 0px`,
            }}
          />
          <View
            style={{
              position: "absolute",
              left: 0,
              top: 0,
              width: overlayBox().plot,
              height: 1,
              backgroundColor: colors.dim,
              translate: `0px ${lastReadout()?.y ?? 0}px`,
            }}
          />
          <View
            style={{
              position: "absolute",
              left: 0,
              top: 0,
              width: 8,
              height: 8,
              borderRadius: 4,
              borderWidth: 1.5,
              borderColor: colors.bg,
              backgroundColor: lastReadout()?.dot ?? colors.dim,
              translate: `${(lastReadout()?.x ?? 4) - 4}px ${(lastReadout()?.y ?? 4) - 4}px`,
            }}
          />
          <View
            style={{
              position: "absolute",
              left: 0,
              top: 0,
              translate: `${lastReadout()?.boxX ?? 0}px ${overlayBox().top + 4}px`,
              width: tooltipWidth(),
              height: intraday() ? 45 : 75,
              padding: 8,
              gap: 3,
              borderRadius: 8,
              borderCurve: "continuous",
              borderWidth: 1,
              borderColor: colors.line,
              backgroundColor: `${colors.bar}E6`,
              backdropFilter: platformSettings().reduceTransparency ? "none" : "blur(12px)",
              boxShadow: "0 6 18 #00000048",
            }}
          >
            <Text style={tooltipLine()} value={lastReadout()?.title ?? ""} />
            <If when={!intraday()}>
              <Text style={tooltipLine()} value={lastReadout()?.ohlc[0] ?? ""} />
              <Text style={tooltipLine()} value={lastReadout()?.ohlc[1] ?? ""} />
            </If>
            <Text style={[tooltipLine(), { color: colors.dim }]} value={lastReadout()?.volume ?? ""} />
          </View>
        </View>
      </View>
    </Section>
  );
}
