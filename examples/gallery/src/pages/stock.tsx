import { computed, createAnimationLoop, effect, signal, untracked, Canvas, Scroll, View } from "impasto";
import { Column, RepaintBoundary, Row, useTheme } from "../ui/index.tsx";
import { usePageActive, type Router } from "../ui/router.tsx";
import { loc } from "../copy.ts";
import { fmtPrice, fmtSigned } from "../format.ts";
import { marketOpen, minute, sectorOf } from "../engine/analytics.ts";
import type { QuoteEngine } from "../engine/engine.ts";
import { stockSnapshot, type StockSnapshot } from "../engine/stock-snapshot.ts";
import type { OrderSide } from "../engine/types.ts";
import { marketRunning, useMarketPulse, useQuotes } from "../state/quotes-provider.tsx";
import { inWatchlist, toggleWatch } from "../state/watchlist.ts";
import { MarketAura } from "../shaders/index.tsx";
import { Flow, historicalRange, Ranges, Tape } from "../widgets/stocks/analysis.tsx";
import { dot, StockChart, stroke } from "../widgets/stocks/chart.tsx";
import { Depth, OrderBook } from "../widgets/stocks/order-book.tsx";
import { trackStockSections } from "../widgets/stocks/section-visibility.ts";
import {
  priceSlotWidth, Action, change, ClockButton, clock, code, colors, compact, filling, Label, Rule, Section, sectorLabel, sign, tone,
} from "../widgets/stocks/ui.tsx";
import { BackButton, Glyph } from "../widgets/stocks/icons.tsx";
import { TicketOverlay, type TicketSeed } from "./order.tsx";

declare const __STOCK_REPLAY_FREEZE__: "" | "book" | "chart";
const replayFreeze = typeof __STOCK_REPLAY_FREEZE__ === "undefined" ? "" : __STOCK_REPLAY_FREEZE__;

function QuoteHeader(props: { engine: QuoteEngine; data: StockSnapshot; time: string; wide: boolean }) {
  const theme = useTheme();
  const quote = () => props.data.quote;
  const price = computed(() => fmtPrice(quote().last));
  const priceSize = () => (props.wide ? 38 : 36);
  const priceStyle = computed(() => {
    const em = priceSize() * theme().textScale;
    return {
      width: priceSlotWidth(priceSize(), theme().textScale),
      fontFamily: "Monospace",
      textAlign: "right" as const,
      height: Math.ceil(em * 1.2),
      flexShrink: 1,
    };
  });
  const instrument = () => props.engine.ins(quote().symbol);
  const color = computed(() => tone(quote().last - quote().prevClose));
  const stats = [0, 1, 2, 3, 4, 5, 6, 7];
  const labels = () => [
    loc("今开", "Open"),
    loc("昨收", "Prev close"),
    loc("均价", "Avg price"),
    loc("振幅", "Amplitude"),
    loc("成交量", "Volume"),
    loc("成交额", "Turnover"),
    loc("120 日高", "120d high"),
    loc("120 日低", "120d low"),
  ];
  const values = computed(() => {
    const q = quote();
    const { turnover, history } = props.data;
    const [low, high] = historicalRange(history, q, 120);
    return [
      fmtPrice(q.open),
      fmtPrice(q.prevClose),
      fmtPrice(q.volume ? turnover / q.volume : q.open),
      `${(((q.high - q.low) / q.prevClose) * 100).toFixed(2)}%`,
      compact(q.volume),
      compact(turnover),
      fmtPrice(high),
      fmtPrice(low),
    ];
  });

  return (
    <View style={{ position: "relative", overflow: "hidden" }}>
      <MarketAura color={color()} />
      <Section>
        <If when={props.wide}>
          <Row style={{ alignItems: "center", justifyContent: "space-between" }}>
            <Label size={23} weight={600}>{code(quote().symbol)}</Label>
            <Favorite symbol={quote().symbol} />
          </Row>
        </If>
        <Row style={{ gap: 9, alignItems: "center" }}>
          <Label size={15} color={colors.dim} style={{ flex: 1 }}>{instrument().name}</Label>
          <Label size={12} color={colors.faint}>{sectorLabel(sectorOf(instrument()))}</Label>
          <View style={{ width: 6, height: 6, borderRadius: 3, backgroundColor: marketRunning() ? colors.lime : colors.faint }} />
          <Label size={11} color={colors.dim} style={{ fontFamily: "Monospace" }}>{props.time}</Label>
        </Row>
        <Row style={{ gap: 8, alignItems: "center", justifyContent: "space-between" }}>
          <Row style={{ gap: 6, alignItems: "center", minWidth: 0, flexShrink: 1 }}>
            <Label size={priceSize()} style={priceStyle()} weight={600} color={color()}>{price()}</Label>
            <Label size={19} color={color()}>
              {quote().last > quote().prevClose ? "↑" : quote().last < quote().prevClose ? "↓" : "—"}
            </Label>
          </Row>
          <Column style={{ gap: 3, alignItems: "end" }}>
            <Label size={17} weight={600} color={color()} style={{ fontFamily: "Monospace" }}>
              {`${sign(change(quote()))}%`}
            </Label>
            <Label size={12} color={color()} style={{ fontFamily: "Monospace" }}>
              {loc(`${fmtSigned(quote().last - quote().prevClose)} 今日`, `${fmtSigned(quote().last - quote().prevClose)} today`)}
            </Label>
          </Column>
        </Row>
        <Row style={{ alignItems: "center", gap: 10, height: 14 }}>
          <Label size={11} color={colors.dim} style={{ fontFamily: "Monospace" }}>{`L ${fmtPrice(quote().low)}`}</Label>
          <Canvas
            style={{ height: 14, flex: 1, minWidth: 12 }}
            deferWhenOffscreen={false}
            draw={(ctx, { width }) => {
              const q = quote();
              const share = (value: number) =>
                q.high === q.low ? 0.5 : Math.max(0, Math.min(1, (value - q.low) / (q.high - q.low)));
              const x = (value: number) => 5 + Math.max(0, width - 10) * share(value);
              const grad = ctx.createLinearGradient(3, 7, width - 3, 7);
              grad.addColorStop(0, `${colors.down}88`);
              grad.addColorStop(0.5, colors.line);
              grad.addColorStop(1, `${colors.up}88`);
              ctx.beginPath();
              ctx.roundRect(3, 5, Math.max(2, width - 6), 4, 2);
              ctx.fillStyle = grad;
              ctx.fill();
              ctx.lineWidth = 1.5;
              stroke(ctx, colors.dim, x(q.prevClose), 2, x(q.prevClose), 12);
              dot(ctx, colors.bg, x(q.last), 7, 5.2);
              dot(ctx, color(), x(q.last), 7, 3.6);
            }}
          />
          <Label size={11} color={colors.dim} style={{ fontFamily: "Monospace" }}>{`H ${fmtPrice(quote().high)}`}</Label>
        </Row>
        <View style={{ display: "grid", gridTemplateColumns: "repeat(4, minmax(0px, 1fr))", columnGap: 8, rowGap: 9 }}>
          <Each of={stats}>
            {(index) => (
              <Column style={{ gap: 4, minWidth: 0 }}>
                <Label color={colors.dim} size={11}>{labels()[index()]}</Label>
                <Label size={14} style={{ fontFamily: "Monospace" }}>{values()[index()]}</Label>
              </Column>
            )}
          </Each>
        </View>
      </Section>
    </View>
  );
}

function Favorite(props: { symbol: string }) {
  const saved = () => inWatchlist(props.symbol);
  return (
    <Glyph
      name={saved() ? "starFilled" : "star"}
      title={saved() ? loc("移出自选", "Remove from watchlist") : loc("加入自选", "Add to watchlist")}
      onClick={() => toggleWatch(props.symbol)}
      size={20}
      color={saved() ? colors.amber : colors.dim}
      style={{ backgroundColor: "transparent" }}
    />
  );
}

export function StockView(props: {
  engine: QuoteEngine;
  symbol: string;
  wide?: boolean;
  split?: boolean;
  transitioning?: boolean;
}) {
  const sections = ["quote", "chart", "book", "tape", "depth", "flow", "ranges"] as const;
  const ready = signal(0);
  const active = usePageActive();
  const ticket = signal<TicketSeed | null>(null);

  // Progressive frame staging via shared FrameClock (never triggers GlobalFrameHook).
  const stageLoop = createAnimationLoop(
    () => {
      const next = untracked(ready) + 1;
      if (!untracked(active) || next >= sections.length) return false;
      if (next > sections.indexOf("chart") && (props.transitioning || untracked(ticket) !== null)) {
        return false;
      }
      ready.set(next);
      return next + 1 < sections.length;
    },
    { frameRate: false, respectReduceMotion: false },
  );

  effect(() => {
    const next = ready() + 1;
    if (!active() || next >= sections.length) {
      stageLoop.stop();
      return;
    }
    if (next > sections.indexOf("chart") && (props.transitioning || ticket() !== null)) {
      stageLoop.stop();
      return;
    }
    stageLoop.start();
  });

  const mounted = (section: (typeof sections)[number]) => ready() >= sections.indexOf(section);
  const levels = signal<5 | 10>(5);
  const open = signal(false);

  effect(() => {
    props.symbol;
    open.set(false);
    ticket.set(null);
  });

  const revision = useMarketPulse(() => active() && ticket() === null && !props.transitioning);
  let previous: StockSnapshot | undefined;
  const snapshot = computed(() => {
    revision();
    previous = stockSnapshot(props.engine, props.symbol, previous);
    return previous;
  });
  const quote = () => snapshot().quote;
  const time = computed(() => {
    revision();
    return clock(marketOpen * minute + props.engine.simNow() - quote().dayStart);
  });
  const tapeCount = computed(() => snapshot().trades.length);

  const main = trackStockSections();
  const side = trackStockSections();
  const chartSection = main.section();
  const rangeSection = main.section();
  const depthSection = main.section();
  const flowSection = main.section();
  const bookMain = main.section();
  const tapeMain = main.section();
  const bookSide = side.section();
  const tapeSide = side.section();

  const nearViewport = (visible: () => boolean, frozen = false) => {
    let last: StockSnapshot | undefined;
    return computed(() => {
      if (last?.quote.symbol !== props.symbol || (!frozen && visible())) last = snapshot();
      return last ?? snapshot();
    });
  };
  const chart = nearViewport(chartSection.visible, replayFreeze === "chart");
  const range = nearViewport(rangeSection.visible);
  const depth = nearViewport(depthSection.visible);
  const flow = nearViewport(flowSection.visible);
  const orderBook = nearViewport(
    () => (props.split ? bookSide.visible() : bookMain.visible()),
    replayFreeze === "book",
  );
  const tape = nearViewport(() => (props.split ? tapeSide.visible() : tapeMain.visible()));

  const order = (sideChoice: OrderSide, price = quote().last) => {
    if (props.engine.ins(props.symbol).index) return;
    ticket.set({ side: sideChoice, price });
    open.set(true);
  };

  const activity = (bookSection: typeof bookMain, tapeSection: typeof tapeMain) => (
    <>
      <If when={mounted("book")}>
        <Column ref={bookSection.ref}>
          <OrderBook
            book={orderBook().book}
            count={levels()}
            previous={orderBook().quote.prevClose}
            onToggle={() => levels.update((value) => (value === 5 ? 10 : 5))}
            onLevel={order}
          />
          <Rule />
        </Column>
      </If>
      <If when={mounted("tape")}>
        <Column ref={tapeSection.ref}>
          <Tape ticks={tape().trades} dayStart={tape().quote.dayStart} rows={tapeCount()} />
          <Rule />
        </Column>
      </If>
    </>
  );

  const ranges = () => (
    <Column ref={rangeSection.ref}>
      <Ranges bars={range().history} quote={range().quote} />
      <Rule />
    </Column>
  );

  const tradeable = () => !props.engine.ins(props.symbol).index;

  return (
    <Column style={[filling, { backgroundColor: colors.bg }]}>
      <Row style={filling}>
        <Scroll style={filling} scrollController={main.controller}>
          <Column style={{ width: "100%", flexShrink: 0 }}>
            <If when={mounted("quote")}>
              <QuoteHeader engine={props.engine} data={snapshot()} time={time()} wide={!!props.wide} />
              <Rule />
            </If>
            <If when={mounted("chart")}>
              <Column ref={chartSection.ref}>
                <StockChart snapshot={chart()} height={props.split ? 320 : props.wide ? 270 : 204} />
                <Rule />
              </Column>
            </If>
            <If when={props.split && mounted("ranges")}>{ranges()}</If>
            <If when={!props.split}>{activity(bookMain, tapeMain)}</If>
            <If when={mounted("depth")}>
              <Column ref={depthSection.ref}>
                <Depth book={depth().book} />
                <Rule />
              </Column>
            </If>
            <If when={mounted("flow")}>
              <Column ref={flowSection.ref}>
                <Flow data={flow().flow} />
                <Rule />
              </Column>
            </If>
            <If when={!props.split && mounted("ranges")}>{ranges()}</If>
          </Column>
        </Scroll>
        <If when={props.split}>
          <Rule vertical />
          <Scroll
            style={{ width: "39%", height: "100%", flex: 0, flexShrink: 0, minWidth: 290 }}
            scrollController={side.controller}
          >
            <Column style={{ width: "100%", flexShrink: 0 }}>
              {activity(bookSide, tapeSide)}
            </Column>
          </Scroll>
        </If>
      </Row>
      <Rule />
      <Row
        style={{
          backgroundColor: colors.bar,
          minHeight: props.wide ? 64 : 54,
          paddingLeft: 16,
          paddingRight: 16,
          paddingTop: props.wide ? 12 : 8,
          paddingBottom: props.wide ? 12 : 8,
          gap: 10,
          alignItems: "center",
          flexShrink: 0,
        }}
      >
        <RepaintBoundary style={{ flexDirection: "column", width: 92, minWidth: 0, gap: 2 }}>
          <Label size={16} weight={600} style={{ fontFamily: "Monospace", textAlign: "right" }}>
            {fmtPrice(quote().last)}
          </Label>
          <Label size={12} color={tone(change(quote()))} style={{ fontFamily: "Monospace", textAlign: "right" }}>
            {`${sign(change(quote()))}%`}
          </Label>
        </RepaintBoundary>
        <If
          when={tradeable()}
          else={<Label color={colors.dim}>{loc("指数不可交易", "Index · not tradable")}</Label>}
        >
          <Action
            label={loc("卖出", "Sell")}
            onClick={() => order("sell")}
            style={{ flex: 1, height: props.wide ? 40 : 38, minHeight: props.wide ? 40 : 38 }}
          />
          <Action
            label={loc("买入", "Buy")}
            onClick={() => order("buy")}
            style={{ flex: 1, height: props.wide ? 40 : 38, minHeight: props.wide ? 40 : 38 }}
            primary
          />
        </If>
      </Row>
      <If when={ticket()}>
        {(seed) => (
          <TicketOverlay
            engine={props.engine}
            symbol={props.symbol}
            seed={seed()}
            open={open()}
            wide={!!props.wide}
            onClose={() => open.set(false)}
            onClosed={() => {
              if (!open()) ticket.set(null);
            }}
          />
        )}
      </If>
    </Column>
  );
}

export function StockPage(props: { router: Router; symbol: string; transitioning: boolean }) {
  const { engine } = useQuotes();
  return (
    <Column style={[filling, { backgroundColor: colors.bg }]}>
      <Row style={{ minHeight: 52, paddingLeft: 4, paddingRight: 8, alignItems: "center", gap: 4 }}>
        <BackButton onClick={() => void props.router.pop()} />
        <Label size={18} weight={600} style={{ flex: 1 }}>{code(props.symbol)}</Label>
        <Favorite symbol={props.symbol} />
        <ClockButton />
      </Row>
      <Rule />
      <StockView engine={engine} symbol={props.symbol} transitioning={props.transitioning} />
    </Column>
  );
}
