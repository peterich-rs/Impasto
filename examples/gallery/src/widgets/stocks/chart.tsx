import { computed, signal, effect, cleanup, onLayout, type CanvasRenderingContext2D, type Node, Canvas, Text, View, pointerPosition } from "impasto";
import { Row } from "../../ui/index.tsx";
import { loc } from "../../copy.ts";
import { fmtPrice } from "../../format.ts";
import { series, type MinuteBar, type Period } from "../../engine/analytics.ts";
import type { StockSnapshot } from "../../engine/stock-snapshot.ts";
import { Action, colors, compact, Legend, Label, Section, Segments, tone, useLegendNumberStyle } from "./ui.tsx";
import { barLabel, buildChartGeometry, paintChart, resolveSelection } from "./chart-model.ts";

export { dot, stroke } from "./chart-model.ts";

const periods = ["intraday", "1m", "5m", "15m", "1D"] as const;
const averages = [5, 10, 20] as const;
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
  const symbol = computed(() => props.snapshot.quote.symbol);
  let canvasNode: Node | null = null;
  let hovered = false;
  let dragging = false;
  const intraday = () => period() === "intraday";
  const data = computed(() => {
    const { minutes, history, quote } = props.snapshot;
    return series(period(), minutes, history, quote);
  });
  const ref = computed(() => props.snapshot.quote.prevClose);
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
    });
  });
  const overlayBox = computed(() => {
    const geo = geometry();
    const top = geo?.top ?? 0;
    const plot = geo?.plot ?? 0;
    const volumeBottom = geo?.volumeBottom ?? 0;
    return { top, plot, volumeBottom };
  }, { equals: (a, b) => a.top === b.top && a.plot === b.plot && a.volumeBottom === b.volumeBottom });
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
    const tooltipWidth = Math.min(132, geo.plot - 4);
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
  const tooltipWidth = () => Math.max(0, Math.min(132, overlayBox().plot - 4));
  const tooltipLine = () => ({
    width: Math.max(0, tooltipWidth() - 16), height: 12, flexShrink: 0,
    fontSize: 10, numberOfLines: 1, textOverflow: "ellipsis" as const, color: colors.ink,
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
    startOffset.set(0);
    period.set(next);
  };
  cleanup(onLayout(() => {
    if (canvasNode === null) return;
    const box = canvasNode.rect();
    size.update((previous) => previous && previous.width === box.w && previous.height === box.h ? previous : { width: box.w, height: box.h });
  }));
  // 只读几何。选中点在覆盖层上，不进入这次绘制。
  const draw = (ctx: CanvasRenderingContext2D) => {
    const geo = geometry();
    if (geo) paintChart(ctx, geo);
  };

  const plot = <Canvas style={{ width: "100%", height: props.height }}
    deferWhenOffscreen={false}
    ref={(next) => { canvasNode = next; }}
    draw={draw} />;
  return <Section>
    <Row style={{ alignItems: "center", justifyContent: "space-between", flexWrap: "wrap", gap: 4 }}>
      <Segments options={periods} selected={period()} label={(item) => item === "intraday" ? loc("分时", "Intraday") : item} onSelect={select} />
      <Row style={{ gap: 4 }}>
        <Action label="‹" title={loc("上一个数据点", "Previous chart point")} onClick={() => stepSelection(-1)} />
        <Action label="›" title={loc("下一个数据点", "Next chart point")} onClick={() => stepSelection(1)} />
      </Row>
    </Row>
    <Row style={{ alignItems: "baseline", flexWrap: "wrap", gap: 12, minHeight: 16 }}>
      <If when={intraday()} else={<Each of={averages}>{(item) => {
        const value = computed(() => fmtPrice(average(data(), focusedIndex(), item()) ?? focus()?.c ?? 0));
        return <Legend color={averageColor(item())} label={`MA${item()}`} valueStyle={numberStyle()} value={value()} />;
      }}</Each>}>
        <Legend label={loc("价格", "Price")} value={focusPrice()} color={focusColor()} valueStyle={numberStyle()} />
        <Legend label={loc("均价", "Avg")} value={focusAverage()} color={colors.amber} valueStyle={numberStyle()} />
        <Legend label={loc("量", "Vol")} value={focusVolume()} color={colors.faint} valueStyle={numberStyle()} />
      </If>
    </Row>
    <View style={{ height: props.height, width: "100%" }}
        focusable
        accessibilityLabel={loc(`${symbol()} 走势图`, `${symbol()} chart`)}
        dragClaim="horizontal"
        onPointerDown={event => pick({ x: event.sceneX, y: event.sceneY })}
        onPointerCancel={() => { dragging = false; selectedTime.set(null); }}
        onKey={(key) => {
          if (key === "Left") stepSelection(-1);
          if (key === "Right") stepSelection(1);
          if (key === "Escape") selectedTime.set(null);
        }}
        onHover={() => { hovered = true; pick(); }}
        onLeave={() => { hovered = false; if (!dragging && !insideChart()) selectedTime.set(null); }}
        onRelease={() => { if (!hovered && !dragging) selectedTime.set(null); }}
        onDragBegin={() => { dragging = true; pick(); }}
        onDragBy={() => pick()}
        onDragEnd={() => { dragging = false; if (!hovered) selectedTime.set(null); }}
        onWheel={(dx) => {
          if (intraday() || Math.abs(dx) < 1) return;
          startOffset.update((value) => Math.max(0, Math.min(data().length - 1, value + Math.round(-dx / slot()))));
        }}
        onZoom={(scale) => { if (!intraday()) slot.update((value) => Math.max(3, Math.min(18, value * scale))); }}>
      {plot}
      <View repaintBoundary pointerEvents="none" style={{ position: "absolute", top: 0, left: 0, width: "100%", height: props.height, opacity: readout() ? 1 : 0 }}>
        <View style={{ position: "absolute", left: 0, top: overlayBox().top,
          width: 1, height: overlayBox().volumeBottom - overlayBox().top,
          backgroundColor: colors.dim, translate: `${lastReadout()?.x ?? 0}px 0px` }} />
        <View style={{ position: "absolute", left: 0, top: 0, width: overlayBox().plot, height: 1,
          backgroundColor: colors.dim, translate: `0px ${lastReadout()?.y ?? 0}px` }} />
        <View style={{ position: "absolute", left: 0, top: 0, width: 6, height: 6, borderRadius: 3,
          backgroundColor: lastReadout()?.dot ?? colors.dim,
          translate: `${(lastReadout()?.x ?? 3) - 3}px ${(lastReadout()?.y ?? 3) - 3}px` }} />
        <View style={{ position: "absolute", left: 0, top: 0,
          translate: `${lastReadout()?.boxX ?? 0}px ${overlayBox().top + 4}px`,
          width: tooltipWidth(),
          height: intraday() ? 43 : 73, padding: 8, gap: 3, borderRadius: 6, backgroundColor: colors.raised }}>
          <Text style={tooltipLine()} value={lastReadout()?.title ?? ""} />
          <If when={!intraday()}>
            <Text style={tooltipLine()} value={lastReadout()?.ohlc[0] ?? ""} />
            <Text style={tooltipLine()} value={lastReadout()?.ohlc[1] ?? ""} />
          </If>
          <Text style={[tooltipLine(), { color: colors.dim }]} value={lastReadout()?.volume ?? ""} />
        </View>
      </View>
    </View>
  </Section>;
}
