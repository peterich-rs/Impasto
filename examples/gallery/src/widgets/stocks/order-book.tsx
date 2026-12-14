import { computed, Canvas, Text, View } from "impasto";
import { Column, Pressable, Role, Row } from "../../ui/index.tsx";
import { loc } from "../../copy.ts";
import { fmtPrice } from "../../format.ts";
import { type book, type Level } from "../../engine/analytics.ts";
import { Action, colors, compact, Label, Legend, Rule, Section, sign, tone, useLegendNumberStyle } from "./ui.tsx";
import { dot, stroke } from "./chart.tsx";

type Book = ReturnType<typeof book>;
type Levels = 5 | 10;
const indices = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9];

function QuoteColumn(props: { value: string; height?: number; size?: number; color?: string }) {
  return (
    <Column style={{ width: 58, height: props.height ?? 24, justifyContent: "center" }}>
      <Text
        value={props.value}
        style={{
          width: "100%",
          textAlign: "right",
          fontSize: props.size ?? 13,
          fontFamily: "Monospace",
          color: props.color ?? colors.ink,
          numberOfLines: 1,
          textOverflow: "ellipsis",
        }}
      />
    </Column>
  );
}

/**
 * Pure Solid2 fine-grained order book row: reactive `computed` values bind directly
 * via `<Text value={...} />` (`Op::SetText`) with zero imperative `Node.setText` hacks.
 */
function OrderBookRow(props: {
  read: () => Level;
  largest: () => number;
  previous: number;
  side: "bid" | "ask";
  number: number;
  onSelect: (price: number) => void;
}) {
  const price = computed(() => fmtPrice(props.read().price));
  const color = computed(() => tone(props.read().price - props.previous));
  const size = computed(() => compact(props.read().size));
  const total = computed(() => compact(props.read().total));
  const scale = computed(() => props.read().total / props.largest());

  return (
    <Pressable
      role={Role.Button}
      hoverStyle={{ backgroundColor: `${colors.raised}66` }}
      activeStyle={{ backgroundColor: colors.raised }}
      onClick={() => props.onSelect(props.read().price)}
      style={{
        height: 24,
        flexDirection: "row",
        alignItems: "center",
        gap: 8,
        borderRadius: 4,
      }}
    >
      <View
        pointerEvents="none"
        style={{
          position: "absolute",
          top: 1,
          bottom: 1,
          right: 0,
          width: "57%",
          borderRadius: 3,
          transform: `scaleX(${scale()})`,
          transformOrigin: "right center",
          backgroundColor: `${props.side === "bid" ? colors.up : colors.down}1A`,
        }}
      />
      <Label style={{ width: 28, fontFamily: "Monospace" }} size={11} color={colors.faint}>
        {`${props.side === "bid" ? "B" : "A"}${props.number}`}
      </Label>
      <Text
        value={price()}
        style={{
          flex: 1,
          fontSize: 13,
          fontFamily: "Monospace",
          color: color(),
          numberOfLines: 1,
          textOverflow: "ellipsis",
        }}
      />
      <QuoteColumn value={size()} />
      <QuoteColumn value={total()} size={11} color={colors.faint} />
    </Pressable>
  );
}

export function OrderBook(props: {
  book: Book;
  count: Levels;
  previous: number;
  onToggle: () => void;
  onLevel: (side: "buy" | "sell", price: number) => void;
}) {
  const levels = computed(() => indices.slice(0, props.count));
  const askLevels = computed(() => levels().slice().reverse());
  const bids = computed(() => props.book.bids[props.count - 1]!.total);
  const asks = computed(() => props.book.asks[props.count - 1]!.total);
  const largest = computed(() => Math.max(1, bids(), asks()));
  const share = computed(() => Math.round((bids() / (bids() + asks())) * 100));
  const spread = computed(() => fmtPrice(props.book.asks[0]!.price - props.book.bids[0]!.price));

  return (
    <Section
      title={loc("盘口", "Order book")}
      action={
        <Action
          label={props.count === 5 ? "5 → 10" : "10 → 5"}
          title={props.count === 5 ? loc("显示十档", "Show ten levels") : loc("显示五档", "Show five levels")}
          onClick={props.onToggle}
        />
      }
    >
      <Column style={{ gap: 5 }}>
        <Row style={{ height: 6, backgroundColor: colors.down, borderRadius: 3, overflow: "hidden" }}>
          <View
            style={{
              width: "100%",
              height: 6,
              transform: `scaleX(${share() / 100})`,
              transformOrigin: "left center",
              backgroundColor: colors.up,
            }}
          />
        </Row>
        <Row style={{ justifyContent: "space-between", gap: 4 }}>
          <Label size={11} color={colors.up}>{loc(`委买 ${share()}%`, `BID ${share()}%`)}</Label>
          <Label size={11} color={colors.faint}>{loc(`价差 ${spread()}`, `spread ${spread()}`)}</Label>
          <Label size={11} color={colors.down}>{loc(`${100 - share()}% 委卖`, `${100 - share()}% ASK`)}</Label>
        </Row>
      </Column>
      <Column style={{ gap: 0 }}>
        <Row style={{ height: 22, gap: 8 }}>
          <Label style={{ width: 28 }} size={10} color={colors.faint}>{loc("档位", "LVL")}</Label>
          <Label style={{ flex: 1 }} size={10} color={colors.faint}>{loc("价格", "PRICE")}</Label>
          <QuoteColumn value={loc("数量", "SIZE")} height={22} size={10} color={colors.faint} />
          <QuoteColumn value={loc("累计", "TOTAL")} height={22} size={10} color={colors.faint} />
        </Row>
        <Each of={askLevels()} key={(i) => i}>
          {(index) => (
            <OrderBookRow
              read={() => props.book.asks[index()]!}
              largest={largest}
              previous={props.previous}
              side="ask"
              number={index() + 1}
              onSelect={(price) => props.onLevel("buy", price)}
            />
          )}
        </Each>
        <Rule />
        <Each of={levels()} key={(i) => i}>
          {(index) => (
            <OrderBookRow
              read={() => props.book.bids[index()]!}
              largest={largest}
              previous={props.previous}
              side="bid"
              number={index() + 1}
              onSelect={(price) => props.onLevel("sell", price)}
            />
          )}
        </Each>
      </Column>
    </Section>
  );
}

export function Depth(props: { book: Book }) {
  const numberStyle = useLegendNumberStyle();
  const totalBid = () => props.book.bids.at(-1)!.total;
  const totalAsk = () => props.book.asks.at(-1)!.total;

  return (
    <Section title={loc("深度", "Depth")} note={loc("±12 档 · 累计", "±12 ticks · cumulative")}>
      <Canvas
        style={{ width: "100%", height: 118 }}
        accessibilityLabel={loc("累计深度图", "Cumulative depth chart")}
        deferWhenOffscreen={false}
        draw={(ctx, { width, height }) => {
          if (width < 40) return;
          const bottom = height - 18;
          const mid = width / 2;
          const gap = 6;
          const lane = mid - gap;
          const max = Math.max(1, totalBid(), totalAsk());

          for (let tick = 0; tick <= 3; tick++) {
            stroke(ctx, colors.line, 0, (bottom * tick) / 3, width, (bottom * tick) / 3);
          }
          ctx.setLineDash([2, 3]);
          stroke(ctx, colors.faint, mid, 0, mid, bottom);
          ctx.setLineDash([]);

          for (const [levels, direction, color] of [
            [props.book.bids, -1, colors.up],
            [props.book.asks, 1, colors.down],
          ] as const) {
            ctx.beginPath();
            const origin = mid + gap * direction;
            ctx.moveTo(origin, bottom);
            for (let index = 0; index < levels.length; index++) {
              const at = origin + (direction * lane * index) / levels.length;
              const y = bottom - (levels[index]!.total / max) * (bottom - 5);
              ctx.lineTo(at, y);
              ctx.lineTo(origin + (direction * lane * (index + 1)) / levels.length, y);
            }
            ctx.lineTo(origin + direction * lane, bottom);
            ctx.closePath();

            const fillGrad = ctx.createLinearGradient(0, 0, 0, bottom);
            fillGrad.addColorStop(0, `${color}48`);
            fillGrad.addColorStop(1, `${color}08`);
            ctx.fillStyle = fillGrad;
            ctx.fill();

            ctx.strokeStyle = color;
            ctx.lineWidth = 1.6;
            ctx.lineJoin = "round";
            ctx.stroke();
          }

          dot(ctx, `${colors.lime}30`, mid, bottom, 6);
          dot(ctx, colors.lime, mid, bottom, 2.5);

          ctx.font = "11px Sans";
          ctx.textBaseline = "middle";
          ctx.fillStyle = colors.faint;
          ctx.textAlign = "left";
          ctx.fillText(fmtPrice(props.book.bids.at(-1)!.price), 0, height - 6);
          ctx.textAlign = "right";
          ctx.fillText(fmtPrice(props.book.asks.at(-1)!.price), width, height - 6);
          ctx.textAlign = "center";
          ctx.fillStyle = colors.ink;
          ctx.fillText(`${loc("中间价", "mid")} ${fmtPrice(props.book.mid)}`, mid, height - 6);
        }}
      />
      <Row style={{ gap: 12, alignItems: "baseline", flexWrap: "wrap" }}>
        <Legend label={loc("委买", "Bids")} value={compact(totalBid())} color={colors.up} valueStyle={numberStyle()} />
        <Legend label={loc("委卖", "Asks")} value={compact(totalAsk())} color={colors.down} valueStyle={numberStyle()} />
        <Legend
          label={loc("失衡", "Imbalance")}
          value={`${sign(((totalBid() - totalAsk()) / (totalBid() + totalAsk())) * 100, 0)}%`}
          color={colors.line}
          valueStyle={numberStyle()}
        />
      </Row>
    </Section>
  );
}
