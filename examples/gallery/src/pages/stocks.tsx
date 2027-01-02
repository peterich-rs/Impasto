import {
  Canvas, cleanup, computed, createListPool, createScrollController, effect, List, onLayout, selector, signal, View, windowMetrics,
  type Node,
} from "impasto";
import { Column, Pressable, Role, Row, useToast } from "../ui/index.tsx";
import { usePageActive, type Router } from "../ui/router.tsx";
import { fmtPrice, fmtSigned } from "../format.ts";
import { loc } from "../copy.ts";
import { marketOpen, minute, sectorOf, sectors } from "../engine/analytics.ts";
import { hashString } from "../engine/rng.ts";
import { downsampleTicks } from "../engine/universe.ts";
import type { QuoteEngine } from "../engine/engine.ts";
import type { Instrument, Quote } from "../engine/types.ts";
import { marketRunning, refreshMarketNow, useMarketPulse, useQuotes } from "../state/quotes-provider.tsx";
import { inWatchlist, toggleWatch, watchlistSig } from "../state/watchlist.ts";
import { GlassBackdrop, LivePulseDot } from "../shaders/index.tsx";
import { dot, stroke } from "../widgets/stocks/chart.tsx";
import {
  Action, change, ClockButton, clock, code, colors, filling, Label, PriceTag, Rule, sectorLabel, Segments, sign, tone,
} from "../widgets/stocks/ui.tsx";
import { Glyph, Icon } from "../widgets/stocks/icons.tsx";
import { StockView } from "./stock.tsx";

const filters = ["all", "gainers", "losers", "active"] as const;
type Filter = (typeof filters)[number];
const initialIndex = 4120.0;

/** Shared cell recycling pool across Watchlist and Markets boards. */
const stockListPool = createListPool({ maxPerType: 24 });
/**
 * Shared reactive bridge for recycled `StockRow` cells across Watchlist and Markets tabs.
 * Because `createListPool` reuses cell subtrees without re-running `renderItem`, reading
 * per-page closures inside `StockRow` would bind recycled cells to an unmounted page's
 * disposed signals.
 */
const activeBoardRevision = signal(0);
const activeBoardSymbol = signal("");
const isBoardRowSelected = selector(activeBoardSymbol);
let activeBoardOpenSymbol: ((symbol: string) => void) | null = null;

function filterLabel(filter: Filter): string {
  switch (filter) {
    case "all": return loc("全部", "All");
    case "gainers": return loc("上涨", "Gainers");
    case "losers": return loc("下跌", "Losers");
    case "active": return loc("活跃", "Active");
  }
}

function marketSummary(engine: QuoteEngine, instruments: readonly Instrument[]) {
  let total = 0;
  let up = 0;
  let down = 0;
  const groups = sectors.map(() => ({ sum: 0, count: 0 }));
  for (const instrument of instruments) {
    const value = change(engine.quote(instrument.symbol));
    if (value > 0) up++;
    if (value < 0) down++;
    total += value;
    const sector = sectorOf(instrument);
    const group = sector ? groups[sectors.indexOf(sector)] : undefined;
    if (group) {
      group.sum += value;
      group.count++;
    }
  }
  return {
    up,
    down,
    flat: instruments.length - up - down,
    change: total / Math.max(1, instruments.length),
    groups: groups.map(({ sum, count }) => (count === 0 ? undefined : sum / count)),
  };
}

function IndexCard(props: {
  instrument: Instrument;
  engine: QuoteEngine;
  revision: number;
  onClick: () => void;
}) {
  const quote = computed(() => {
    props.revision;
    const { last, prevClose } = props.engine.quote(props.instrument.symbol);
    return { last, prevClose };
  }, { equals: (a, b) => a.last === b.last && a.prevClose === b.prevClose });
  const pct = computed(() => change(quote()));
  const accent = computed(() => tone(pct()));

  return (
    <Pressable
      role={Role.Button}
      accessibilityLabel={`${code(props.instrument.symbol)} ${props.instrument.name}`}
      onClick={props.onClick}
      hoverStyle={{ backgroundColor: colors.raised }}
      activeStyle={{ opacity: 0.85 }}
      style={{
        width: 118,
        height: 62,
        paddingLeft: 10,
        paddingRight: 10,
        paddingTop: 8,
        paddingBottom: 8,
        borderRadius: 10,
        borderCurve: "continuous",
        borderWidth: 1,
        borderColor: colors.line,
        backgroundColor: colors.surface,
        justifyContent: "space-between",
      }}
    >
      <Row style={{ gap: 4, alignItems: "center", justifyContent: "space-between" }}>
        <Label size={11} weight={600} color={colors.dim}>
          {code(props.instrument.symbol)}
        </Label>
        <Label size={11} weight={600} color={accent()}>
          {`${sign(pct())}%`}
        </Label>
      </Row>
      <Label size={14} weight={600} style={{ fontFamily: "Monospace" }}>
        {fmtPrice(quote().last)}
      </Label>
    </Pressable>
  );
}

function BoardHeader(props: {
  engine: QuoteEngine;
  revision: number;
  indices: readonly Instrument[];
  time: number;
  summary: ReturnType<typeof marketSummary>;
  count: number;
  wide: boolean;
  router: Router;
  selected: Filter;
  onSelect: (value: Filter) => void;
  onSelectSymbol: (symbol: string) => void;
  onSearch: () => void;
}) {
  const expanded = signal(false);
  const scale = () => Math.max(0.5, ...props.summary.groups.map((value) => Math.abs(value ?? 0))) * 1.1;
  const width = (value: number) => `${(value * 100) / Math.max(1, props.count)}%` as const;

  return (
    <Column repaintBoundary style={{ gap: 8, padding: 12, flexShrink: 0 }}>
      <Row style={{ gap: 8, alignItems: "center" }}>
        <Pressable
          role={Role.Button}
          onClick={() => expanded.update((value) => !value)}
          accessibilityLabel={loc("展开综合指数", "Toggle composite breadth")}
          hoverStyle={{ opacity: 0.88 }}
          style={{
            flex: 1,
            minWidth: 0,
            minHeight: 34,
            gap: 7,
            alignItems: "center",
            flexDirection: "row",
          }}
        >
          <Label size={12} color={colors.dim}>{loc("综合指数", "Composite")}</Label>
          <Label size={15} weight={600}>
            {fmtPrice(initialIndex * (1 + props.summary.change / 100))}
          </Label>
          <Label size={12} weight={600} color={tone(props.summary.change)}>
            {`${sign(props.summary.change)}%`}
          </Label>
          <Icon name={expanded() ? "chevronUp" : "chevronDown"} size={16} color={colors.faint} />
        </Pressable>
        <Label size={11} color={colors.faint} style={{ flexShrink: 0 }}>
          {clock(props.time, !props.wide)}
        </Label>
        <ClockButton />
      </Row>

      <If when={expanded()}>
        <Column style={{ gap: 10, paddingBottom: 6 }}>
          <If when={props.indices.length > 0}>
            <View style={{ height: 64 }}>
              <List
                axis="horizontal"
                items={props.indices}
                key={(item) => item.symbol}
                estimatedItemHeight={118}
                gap={8}
                style={{ flex: 1 }}
                renderItem={(item) => (
                  <IndexCard
                    instrument={item()}
                    engine={props.engine}
                    revision={props.revision}
                    onClick={() => props.onSelectSymbol(item().symbol)}
                  />
                )}
              />
            </View>
          </If>
          <Row style={{ height: 6, borderRadius: 3, overflow: "hidden" }}>
            <View style={{ height: 6, width: width(props.summary.up), backgroundColor: tone(1) }} />
            <View style={{ height: 6, width: width(props.summary.flat), backgroundColor: colors.faint }} />
            <View style={{ height: 6, width: width(props.summary.down), backgroundColor: tone(-1) }} />
          </Row>
          <Row style={{ gap: 6, justifyContent: "space-between" }}>
            <Label size={12} color={tone(1)}>{loc(`${props.summary.up} 上涨`, `${props.summary.up} up`)}</Label>
            <Label size={12} color={colors.faint}>
              {loc(`${props.summary.flat} 平 · ${props.count} 只`, `${props.summary.flat} flat · ${props.count} issues`)}
            </Label>
            <Label size={12} color={tone(-1)}>{loc(`${props.summary.down} 下跌`, `${props.summary.down} down`)}</Label>
          </Row>
          <Each of={sectors}>
            {(sector, index) => {
              const value = () => props.summary.groups[index()];
              const bar = (positive: boolean) =>
                `${value() !== undefined && (value()! > 0) === positive ? (Math.abs(value()!) * 100) / scale() : 0}%` as const;
              return (
                <Row style={{ height: 18, gap: 8, alignItems: "center" }}>
                  <Label size={12} color={colors.dim} style={{ width: 80 }}>
                    {sectorLabel(sector())}
                  </Label>
                  <Row style={{ flex: 1, gap: 1, alignItems: "center" }}>
                    <View style={{ flex: 1, alignItems: "end" }}>
                      <View style={{ width: bar(false), height: 7, borderRadius: 3, backgroundColor: tone(-1) }} />
                    </View>
                    <View style={{ width: 1, height: 13, backgroundColor: colors.line }} />
                    <View style={{ flex: 1 }}>
                      <View style={{ width: bar(true), height: 7, borderRadius: 3, backgroundColor: tone(1) }} />
                    </View>
                  </Row>
                  <Label size={12} color={tone(value() ?? 0)} style={{ width: 54, textAlign: "right", fontFamily: "Monospace" }}>
                    {value() === undefined ? "—" : `${sign(value()!)}%`}
                  </Label>
                </Row>
              );
            }}
          </Each>
        </Column>
      </If>

      <Row style={{ gap: 5, alignItems: "center", justifyContent: "space-between" }}>
        <Segments
          options={filters}
          selected={props.selected}
          label={filterLabel}
          onSelect={props.onSelect}
          count={(filter) =>
            filter === "all"
              ? props.count
              : filter === "gainers"
                ? props.summary.up
                : filter === "losers"
                  ? props.summary.down
                  : undefined
          }
        />
        <Glyph
          name="search"
          title={loc("搜索", "Search")}
          onClick={props.onSearch}
          size={18}
          color={colors.dim}
          compact
        />
      </Row>
    </Column>
  );
}

const SPARK_HEIGHT = 36;
const SPARK_PULSE_SIZE = 20;

function sparkLastY(prices: readonly number[], height: number): number | null {
  if (prices.length < 2) return null;
  let min = prices[0]!;
  let max = prices[0]!;
  for (let i = 1; i < prices.length; i++) {
    const p = prices[i]!;
    if (p < min) min = p;
    if (p > max) max = p;
  }
  const span = Math.max(0.01, max - min);
  return height - 6 - ((prices.at(-1)! - min + (max - min < 0.01 ? span / 2 : 0)) / span) * (height - 12);
}

function Spark(props: { prices: readonly number[]; color: string; phase: number }) {
  let hostNode: Node | null = null;
  const wideEnough = signal(false);
  cleanup(onLayout(() => {
    if (hostNode === null) return;
    wideEnough.set(hostNode.rect().width >= 18);
  }));
  const lastY = computed(() => sparkLastY(props.prices, SPARK_HEIGHT));
  const showPulse = computed(() => wideEnough() && lastY() !== null && marketRunning());

  return (
    <View
      ref={(next) => { hostNode = next; }}
      style={{ width: 96, maxWidth: "26%", minWidth: 0, flexShrink: 4, height: SPARK_HEIGHT, position: "relative" }}
    >
      <Canvas
        style={{ width: "100%", height: SPARK_HEIGHT }}
        deferWhenOffscreen={false}
        draw={(ctx, { width, height }) => {
          const prices = props.prices;
          if (prices.length < 2 || width < 18) return;
          const color = props.color;
          let min = prices[0]!;
          let max = prices[0]!;
          for (let i = 1; i < prices.length; i++) {
            const p = prices[i]!;
            if (p < min) min = p;
            if (p > max) max = p;
          }
          const span = Math.max(0.01, max - min);
          const y = (price: number) =>
            height - 6 - ((price - min + (max - min < 0.01 ? span / 2 : 0)) / span) * (height - 12);
          const plot = width - 9;
          const x = (index: number) => 1 + (index * (plot - 1)) / (prices.length - 1);
          const curve = () => {
            ctx.beginPath();
            ctx.moveTo(x(0), y(prices[0]!));
            for (let index = 1; index < prices.length - 1; index++) {
              ctx.quadraticCurveTo(
                x(index),
                y(prices[index]!),
                (x(index) + x(index + 1)) / 2,
                (y(prices[index]!) + y(prices[index + 1]!)) / 2,
              );
            }
            ctx.lineTo(plot, y(prices.at(-1)!));
          };

          ctx.setLineDash([1, 3]);
          stroke(ctx, colors.faint, 0, y(prices[0]!), plot, y(prices[0]!));
          ctx.setLineDash([]);

          curve();
          ctx.lineTo(plot, height);
          ctx.lineTo(0, height);
          ctx.closePath();
          const gradient = ctx.createLinearGradient(0, 0, 0, height);
          gradient.addColorStop(0, `${color}42`);
          gradient.addColorStop(1, `${color}00`);
          ctx.fillStyle = gradient;
          ctx.fill();

          curve();
          ctx.strokeStyle = color;
          ctx.lineWidth = 1.5;
          ctx.lineCap = "round";
          ctx.stroke();

          const endY = y(prices.at(-1)!);
          const halo = ctx.createRadialGradient(plot, endY, 1, plot, endY, 8);
          halo.addColorStop(0, `${color}55`);
          halo.addColorStop(1, `${color}00`);
          ctx.fillStyle = halo;
          ctx.beginPath();
          ctx.arc(plot, endY, 8, 0, Math.PI * 2);
          ctx.fill();
          dot(ctx, color, plot, endY, 2.7);
        }}
      />
      <If when={showPulse()}>
        <LivePulseDot
          color={props.color}
          size={SPARK_PULSE_SIZE}
          phaseOffset={props.phase}
          strength={0.92}
          style={{
            right: 9 - SPARK_PULSE_SIZE / 2,
            top: 0,
            translate: `0px ${(lastY() ?? SPARK_HEIGHT / 2) - SPARK_PULSE_SIZE / 2}px`,
          }}
        />
      </If>
    </View>
  );
}

/**
 * Two-band row shared by the market and watchlist boards.
 * Dividers are drawn natively by `<List separator>` (zero extra View nodes per row).
 */
function StockRow(props: {
  instrument: Instrument;
  engine: QuoteEngine;
  revision: number;
  selected: boolean;
  onClick: () => void;
  saved?: boolean;
  onSave?: () => void;
}) {
  const quote = computed<Pick<Quote, "last" | "prevClose">>(
    () => {
      props.revision;
      const { last, prevClose } = props.engine.quote(props.instrument.symbol);
      return { last, prevClose };
    },
    { equals: (a, b) => a.last === b.last && a.prevClose === b.prevClose },
  );
  const prices = computed(
    () => {
      props.revision;
      return downsampleTicks(props.engine.ring(props.instrument.symbol), 24);
    },
    { equals: sameItems },
  );
  const percent = computed(() => change(quote()));
  const color = computed(() => tone(percent()));

  return (
    <Pressable
      role={Role.Button}
      onClick={props.onClick}
      accessibilityLabel={`${code(props.instrument.symbol)} ${props.instrument.name}`}
      state={{ selected: props.selected }}
      hoverStyle={{ backgroundColor: `${colors.raised}66` }}
      activeStyle={{ backgroundColor: `${colors.raised}AA` }}
      selectedStyle={{ backgroundColor: colors.raised }}
      style={{
        height: 72,
        paddingLeft: 14,
        paddingRight: 14,
        paddingTop: 10,
        paddingBottom: 10,
        flexDirection: "column",
        gap: 4,
        backgroundColor: props.selected ? colors.raised : colors.bg,
        transitionProperty: "background-color",
        transitionDuration: "120ms",
      }}
    >
      <If when={props.selected}>
        <View
          style={{
            position: "absolute",
            left: 0,
            top: 12,
            bottom: 12,
            width: 3,
            borderRadius: 2,
            backgroundColor: colors.lime,
          }}
        />
      </If>
      <Row style={{ flex: 1, minHeight: 0, minWidth: 0, gap: 8, alignItems: "center" }}>
        <Column style={{ flex: 1, minWidth: 96, gap: 3 }}>
          <Row style={{ gap: 6, alignItems: "baseline", minWidth: 0 }}>
            <Label size={15} weight={600} style={{ flexShrink: 0 }}>
              {code(props.instrument.symbol)}
            </Label>
            <Label size={12} color={colors.dim} style={{ flex: 1 }}>
              {props.instrument.name}
            </Label>
          </Row>
          <Row style={{ gap: 10, alignItems: "baseline" }}>
            <Label size={12} color={color()}>
              {fmtSigned(quote().last - quote().prevClose)}
            </Label>
            <Label size={12} color={color()}>
              {`${sign(percent())}%`}
            </Label>
          </Row>
        </Column>
        <If when={props.onSave}>
          <Glyph
            name={props.saved ? "starFilled" : "star"}
            title={props.saved ? loc("移出自选", "Remove from watchlist") : loc("加入自选", "Add to watchlist")}
            onClick={props.onSave!}
            size={18}
            color={props.saved ? colors.amber : colors.faint}
            compact
            style={{ backgroundColor: "transparent" }}
          />
        </If>
        <Spark
          prices={prices()}
          color={color()}
          phase={(hashString(props.instrument.symbol) % 1000) / 1000}
        />
        <PriceTag value={fmtPrice(quote().last)} change={percent()} />
      </Row>
    </Pressable>
  );
}

export type BoardProps = {
  router: Router;
  title: string;
  empty: string;
  emptyAction?: string;
  onEmpty?: () => void;
};

/** Market board over the full universe. */
export function MarketsPage(props: BoardProps) {
  const { engine } = useQuotes();
  const marketStocks = engine.instruments().filter((instrument) => !instrument.index);
  return (
    <QuoteBoard
      {...props}
      engine={engine}
      instruments={() => marketStocks}
      scrollKey="markets"
      savable
    />
  );
}

/** Watchlist board: same rows and cadence, sourced from the saved store. */
export function WatchlistPage(props: BoardProps) {
  const { engine } = useQuotes();
  const bySymbol = new Map(
    engine
      .instruments()
      .filter((instrument) => !instrument.index)
      .map((instrument) => [instrument.symbol, instrument]),
  );
  const instruments = computed(() =>
    watchlistSig().flatMap((symbol) => {
      const instrument = bySymbol.get(symbol);
      return instrument ? [instrument] : [];
    }),
  );
  return (
    <QuoteBoard
      {...props}
      engine={engine}
      instruments={instruments}
      scrollKey="watchlist"
      savable
    />
  );
}

function QuoteBoard(
  props: BoardProps & {
    engine: QuoteEngine;
    instruments: () => readonly Instrument[];
    scrollKey: string;
    savable?: boolean;
  },
) {
  const toast = useToast();
  const instruments = () => props.instruments();
  const indices = computed(() => props.engine.instruments().filter((instrument) => instrument.index));

  // Pure reactive windowMetrics — no manual signal + onLayout mirroring.
  const wide = computed(() => windowMetrics().width >= 800);
  const split = computed(() => windowMetrics().width >= 1240);

  const filter = signal<Filter>("all");
  const selected = signal<string | null>(null);
  const refreshing = signal(false);
  const showBackTop = signal(false);
  const controller = createScrollController();
  let refreshTimer: ReturnType<typeof setTimeout> | undefined;
  cleanup(() => clearTimeout(refreshTimer));

  // Compositor-friendly threshold observer for the floating Back-to-Top glass pill.
  effect(() => {
    if (!controller.node()) return;
    return controller.onThreshold({ axis: "y", value: 280, hysteresis: 30 }, showBackTop.set);
  });

  const active = usePageActive();
  const revision = useMarketPulse(active);
  const time = computed(() => {
    revision();
    return engineTime(props.engine);
  });
  const summary = computed(() => {
    revision();
    return marketSummary(props.engine, instruments());
  });

  const items = computed<readonly Instrument[]>(
    () => {
      const source = instruments();
      const choice = filter();
      if (choice === "all") return source;
      revision();
      const percent = (instrument: Instrument) => change(props.engine.quote(instrument.symbol));
      const turnover = (instrument: Instrument) => props.engine.analytics(instrument.symbol).turnover;
      return choice === "active"
        ? [...source].sort((a, b) => turnover(b) - turnover(a)).slice(0, 10)
        : source
            .filter((instrument) => (choice === "gainers" ? percent(instrument) > 0 : percent(instrument) < 0))
            .sort((a, b) => (choice === "gainers" ? percent(b) - percent(a) : percent(a) - percent(b)));
    },
    { equals: sameItems },
  );

  const current = computed(() => selected() ?? instruments()[0]?.symbol ?? "");

  const openSymbol = (symbol: string) => {
    selected.set(symbol);
    if (!wide()) void props.router.push(`/stock/${symbol}`);
  };

  // Keep shared board state synced to whichever QuoteBoard is currently active so
  // cells recycled via `stockListPool` stay live across Watchlist <-> Markets switches.
  effect(() => {
    const rev = revision();
    if (active()) activeBoardRevision.set(rev);
  });
  effect(() => {
    const sym = current();
    if (active()) activeBoardSymbol.set(sym);
  });
  effect(() => {
    if (active()) activeBoardOpenSymbol = openSymbol;
  });
  cleanup(() => {
    if (activeBoardOpenSymbol === openSymbol) activeBoardOpenSymbol = null;
  });

  const handleRefresh = () => {
    if (refreshing()) return;
    refreshing.set(true);
    refreshMarketNow();
    clearTimeout(refreshTimer);
    refreshTimer = setTimeout(() => {
      refreshing.set(false);
      toast.show({ text: loc("行情已刷新", "Quotes refreshed") });
    }, 320);
  };

  return (
    <Row style={[filling, { backgroundColor: colors.bg }]}>
      <Column
        style={[
          filling,
          { position: "relative" },
          wide() ? { flex: 0, width: "28%", minWidth: 280, maxWidth: 380 } : { width: "100%" },
        ]}
      >
        <BoardHeader
          engine={props.engine}
          revision={revision()}
          indices={indices()}
          time={time()}
          summary={summary()}
          count={instruments().length}
          wide={wide()}
          router={props.router}
          selected={filter()}
          onSearch={() => void props.router.push("/search")}
          onSelectSymbol={openSymbol}
          onSelect={(value) => {
            if (filter() !== value) {
              controller.stopScroll();
              controller.scrollTo(0, 0, false);
              filter.set(value);
            }
          }}
        />
        <Rule />
        <List
          items={items()}
          key={(instrument) => instrument.symbol}
          itemType={() => "stock"}
          pool={stockListPool}
          maxPoolSizePerType={24}
          controller={controller}
          estimatedItemHeight={72}
          overscan={8}
          separator={{ color: colors.line, thickness: 1, insetStart: 14, insetEnd: 14 }}
          itemAnimation={
            filter() === "all"
              ? { enabled: true, stiffness: 320, damping: 32, insert: true, remove: true, move: false }
              : false
          }
          onRefresh={handleRefresh}
          refreshing={refreshing()}
          style={filling}
          footer={<View style={{ height: 92, flexShrink: 0 }} />}
          empty={
            <Column style={{ gap: 12, padding: 24, alignItems: "center" }}>
              <Label color={colors.dim} style={{ textAlign: "center" }}>{props.empty}</Label>
              <If when={props.onEmpty}>
                <Action label={props.emptyAction ?? loc("去搜索", "Search")} onClick={props.onEmpty!} primary />
              </If>
            </Column>
          }
          renderItem={(instrument) => (
            <StockRow
              instrument={instrument()}
              engine={props.engine}
              revision={activeBoardRevision()}
              selected={windowMetrics().width >= 800 && isBoardRowSelected(instrument().symbol)}
              saved={props.savable && inWatchlist(instrument().symbol)}
              onSave={props.savable ? () => toggleWatch(instrument().symbol) : undefined}
              onClick={() => activeBoardOpenSymbol?.(instrument().symbol)}
            />
          )}
        />
        <If when={showBackTop()}>
          <Pressable
            role={Role.Button}
            accessibilityLabel={loc("返回顶部", "Back to top")}
            hoverStyle={{ opacity: 0.92 }}
            activeStyle={{ opacity: 0.78 }}
            onClick={() => controller.scrollToIndex(0, { align: "start", animated: true })}
            style={{
              position: "absolute",
              right: 16,
              bottom: wide() ? 68 : 76,
              width: 40,
              height: 40,
              borderRadius: 20,
              overflow: "hidden",
              alignItems: "center",
              justifyContent: "center",
              boxShadow: "0 6 18 #00000048",
            }}
          >
            <GlassBackdrop radius={20} refract={0.8} />
            <Icon name="arrowUp" size={18} color={colors.ink} />
          </Pressable>
        </If>
      </Column>
      <If when={wide()}>
        <Rule vertical />
        <StockView engine={props.engine} symbol={current()} wide split={split()} />
      </If>
    </Row>
  );
}

function sameItems<T>(a: readonly T[], b: readonly T[]): boolean {
  return a.length === b.length && a.every((item, index) => item === b[index]);
}

function engineTime(engine: QuoteEngine): number {
  return marketOpen * minute + engine.simNow() - engine.dayStart();
}
