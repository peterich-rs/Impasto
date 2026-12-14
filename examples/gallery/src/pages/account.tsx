import { computed, List, signal, View } from "impasto";
import { Column, Row, Pressable, Role, Dialog, useToast } from "../ui/index.tsx";
import { usePageActive, type Router } from "../ui/router.tsx";
import type { QuoteEngine } from "../engine/engine.ts";
import { loc } from "../copy.ts";
import { fmtPrice, fmtQty } from "../format.ts";
import type { Position, Order } from "../engine/types.ts";
import { accountRef } from "../state/account-ref.ts";
import { useMarketPulse, useQuotes } from "../state/quotes-provider.tsx";
import { MarketAura } from "../shaders/index.tsx";
import {
  Action, change, code, colors, filling, Label, PriceTag, Rule, Section, Segments, sign, tone,
} from "../widgets/stocks/ui.tsx";

type Book = "positions" | "open" | "fills";
const books: readonly Book[] = ["positions", "open", "fills"];
const bookLabel = (book: Book) =>
  book === "positions" ? loc("持仓", "Positions") : book === "open" ? loc("待成交", "Open") : loc("已成交", "Fills");

type PositionSummary = {
  position: Position;
  qty: number;
  cost: number;
  last: number;
  prevClose: number;
  marketValue: number;
  weight: number;
  dayPnl: number;
  dayPct: number;
  totalPnl: number;
  totalPct: number;
};

type AccountListItem =
  | { kind: "position"; id: string; row: PositionSummary }
  | { kind: "order"; id: string; order: Order };

export function AccountPage(props: { router: Router }) {
  const { engine } = useQuotes();
  const account = accountRef();
  const active = usePageActive();
  const toast = useToast();
  const book = signal<Book>("positions");
  const closing = signal<string | null>(null);

  const liveRevision = useMarketPulse(active);

  const rows = computed<PositionSummary[]>(() => {
    liveRevision();
    const positions = account.positions();
    let marketValue = 0;
    const priced = positions.map((position) => {
      const quote = engine.quote(position.symbol);
      const value = position.qty * quote.last;
      marketValue += value;
      return { position, quote, value };
    });
    const equity = account.cash() + marketValue;
    return priced
      .map(({ position, quote, value }) => ({
        position,
        qty: position.qty,
        cost: position.avgCost,
        last: quote.last,
        prevClose: quote.prevClose,
        marketValue: value,
        weight: equity > 0 ? (value / equity) * 100 : 0,
        dayPnl: position.qty * (quote.last - quote.prevClose),
        dayPct: change(quote),
        totalPnl: position.qty * (quote.last - position.avgCost),
        totalPct: position.avgCost > 0 ? ((quote.last - position.avgCost) / position.avgCost) * 100 : 0,
      }))
      .sort((a, b) => b.marketValue - a.marketValue);
  });

  const totals = computed(() => {
    const list = rows();
    const marketValue = list.reduce((sum, row) => sum + row.marketValue, 0);
    const cost = list.reduce((sum, row) => sum + row.qty * row.cost, 0);
    const dayPnl = list.reduce((sum, row) => sum + row.dayPnl, 0);
    const cash = account.cash();
    const equity = cash + marketValue;
    const openCount = account.orders().filter((order) => order.status === "pending").length;
    return {
      cash,
      marketValue,
      cost,
      dayPnl,
      equity,
      totalPnl: marketValue - cost,
      openCount,
      dayPct: equity - dayPnl > 0 ? (dayPnl / (equity - dayPnl)) * 100 : 0,
    };
  });

  const listItems = computed<readonly AccountListItem[]>(() => {
    const current = book();
    if (current === "positions") {
      return rows().map((row) => ({ kind: "position", id: `pos:${row.position.symbol}`, row }));
    }
    const status = current === "open" ? "pending" : "filled";
    return account
      .orders()
      .filter((order) => order.status === status)
      .map((order) => ({ kind: "order", id: `ord:${order.id}`, order }));
  });

  const header = (
    <Column style={{ gap: 0 }}>
      <View style={{ position: "relative", overflow: "hidden" }}>
        <MarketAura color={tone(totals().dayPct)} />
        <Section title={loc("账户", "Account")} note={loc("模拟盘 · 数据为虚构", "Paper · fictional data")}>
          <Column style={{ gap: 6 }}>
            <Label size={12} color={colors.dim}>{loc("总资产", "Equity")}</Label>
            <Label size={32} weight={600} style={{ fontFamily: "Monospace" }}>{fmtPrice(totals().equity)}</Label>
            <Row style={{ gap: 8, alignItems: "baseline" }}>
              <Label size={12} color={colors.dim}>{loc("今日盈亏", "Today")}</Label>
              <Label size={14} weight={600} color={tone(totals().dayPct)} style={{ fontFamily: "Monospace" }}>
                {fmtSignedPnl(totals().dayPnl)}
              </Label>
              <Label size={12} color={tone(totals().dayPct)} style={{ fontFamily: "Monospace" }}>
                {`${sign(totals().dayPct)}%`}
              </Label>
            </Row>
          </Column>
          <View style={{ display: "grid", gridTemplateColumns: "repeat(3, minmax(0px, 1fr))", columnGap: 8 }}>
            <Stat label={loc("可用资金", "Cash")} value={fmtPrice(totals().cash)} />
            <Stat label={loc("持仓市值", "Market value")} value={fmtPrice(totals().marketValue)} />
            <Stat label={loc("累计盈亏", "Total P&L")} value={fmtSignedPnl(totals().totalPnl)} tone={tone(totals().totalPnl)} />
          </View>
        </Section>
      </View>
      <Rule />
      <Section>
        <Segments
          options={books}
          selected={book()}
          label={(item) => {
            const count = item === "positions" ? rows().length : item === "open" ? totals().openCount : undefined;
            return `${bookLabel(item)}${count !== undefined ? ` ${count}` : ""}`;
          }}
          onSelect={book.set}
        />
      </Section>
    </Column>
  );

  const emptyView = (
    <If
      when={book() === "positions"}
      else={
        <Label color={colors.dim} style={{ padding: 24, textAlign: "center" }}>
          {book() === "open" ? loc("没有待成交委托", "No open orders") : loc("暂无已成交", "No fills yet")}
        </Label>
      }
    >
      <Column style={{ padding: 24, gap: 12, alignItems: "center" }}>
        <Label color={colors.dim}>{loc("暂无持仓，去行情页买入", "No positions yet. Buy from the markets board")}</Label>
        <Action label={loc("去行情", "Markets")} onClick={() => void props.router.reset("/markets")} primary />
      </Column>
    </If>
  );

  return (
    <Column style={[filling, { backgroundColor: colors.bg }]}>
      <List
        items={listItems()}
        key={(item) => item.id}
        itemType={(item) => item.kind}
        estimatedItemHeight={104}
        overscan={6}
        separator={{ color: colors.line, thickness: 1, insetStart: 16, insetEnd: 16 }}
        header={header}
        footer={<View style={{ height: 90, flexShrink: 0 }} />}
        empty={emptyView}
        style={filling}
        renderItem={(item, _index, kind) =>
          kind === "position" ? (
            <PositionRow
              row={(item() as Extract<AccountListItem, { kind: "position" }>).row}
              name={(symbol) => engine.ins(symbol).name}
              onClick={() => void props.router.push(`/stock/${(item() as Extract<AccountListItem, { kind: "position" }>).row.position.symbol}`)}
              onClosePosition={() => closing.set((item() as Extract<AccountListItem, { kind: "position" }>).row.position.symbol)}
            />
          ) : (
            <OrderRow
              order={(item() as Extract<AccountListItem, { kind: "order" }>).order}
              engine={engine}
              onCancel={(id) => {
                account.cancel(id);
                toast.show({ text: loc("已撤单", "Cancelled") });
              }}
              onOpen={(symbol) => void props.router.push(`/stock/${symbol}`)}
            />
          )
        }
      />
      <Dialog open={closing() !== null} onClose={() => closing.set(null)} title={loc("平仓", "Close position")}>
        <Column style={{ gap: 12 }}>
          <Label size={14} style={{ numberOfLines: 3 }}>
            {closing() ? loc(`确认平掉 ${engine.ins(closing()!).name} 全部持仓？`, `Close all ${engine.ins(closing()!).name}?`) : ""}
          </Label>
          <Row style={{ gap: 8 }}>
            <Action label={loc("取消", "Cancel")} onClick={() => closing.set(null)} style={{ flex: 1 }} />
            <Action
              label={loc("确认平仓", "Close")}
              primary
              onClick={() => {
                const symbol = closing();
                closing.set(null);
                if (!symbol) return;
                const result = account.flatten(symbol);
                toast.show({ text: result.ok ? loc("已平仓", "Closed") : result.reason });
              }}
              style={{ flex: 1 }}
            />
          </Row>
        </Column>
      </Dialog>
    </Column>
  );
}

function Stat(props: { label: string; value: string; tone?: string }) {
  return (
    <Column style={{ gap: 4, minWidth: 0 }}>
      <Label size={11} color={colors.faint}>{props.label}</Label>
      <Label size={14} weight={600} color={props.tone ?? colors.ink} style={{ fontFamily: "Monospace" }}>
        {props.value}
      </Label>
    </Column>
  );
}

/**
 * Two-band position row with direct quick-flatten action.
 */
function PositionRow(props: {
  row: PositionSummary;
  name: (symbol: string) => string;
  onClick: () => void;
  onClosePosition: () => void;
}) {
  const row = () => props.row;
  return (
    <Pressable
      role={Role.Button}
      onClick={props.onClick}
      hoverStyle={{ backgroundColor: `${colors.raised}66` }}
      activeStyle={{ backgroundColor: `${colors.raised}AA` }}
      accessibilityLabel={`${code(row().position.symbol)} ${fmtQty(row().qty)}`}
      style={{
        paddingLeft: 16,
        paddingRight: 16,
        paddingTop: 12,
        paddingBottom: 12,
        flexDirection: "column",
        gap: 10,
      }}
    >
      <Row style={{ gap: 8, alignItems: "center", minWidth: 0 }}>
        <Column style={{ flex: 1, minWidth: 0, gap: 3 }}>
          <Row style={{ gap: 6, alignItems: "baseline", minWidth: 0 }}>
            <Label size={15} weight={600}>{code(row().position.symbol)}</Label>
            <Label size={12} color={colors.dim} style={{ flex: 1 }}>
              {`${props.name(row().position.symbol)} · ${loc(`${fmtQty(row().qty)}股`, `${fmtQty(row().qty)} sh`)}`}
            </Label>
          </Row>
          <Label size={11} color={colors.faint} style={{ fontFamily: "Monospace" }}>
            {loc(`成本 ${fmtPrice(row().cost)}`, `cost ${fmtPrice(row().cost)}`)}
          </Label>
        </Column>
        <Pressable
          role={Role.Button}
          accessibilityLabel={loc(`平仓 ${code(row().position.symbol)}`, `Close ${code(row().position.symbol)}`)}
          hoverStyle={{ backgroundColor: colors.raised }}
          activeStyle={{ opacity: 0.78 }}
          onClick={(event) => {
            event.stopPropagation();
            props.onClosePosition();
          }}
          style={{
            height: 28,
            paddingLeft: 9,
            paddingRight: 9,
            borderRadius: 7,
            borderCurve: "continuous",
            borderWidth: 1,
            borderColor: colors.line,
            justifyContent: "center",
            alignItems: "center",
          }}
        >
          <Label size={11} weight={500} color={colors.dim}>{loc("平仓", "Close")}</Label>
        </Pressable>
        <PriceTag value={fmtPrice(row().last)} change={row().dayPct} />
      </Row>
      <View style={{ display: "grid", gridTemplateColumns: "repeat(3, minmax(0px, 1fr))", columnGap: 8 }}>
        <Stat label={loc("成本价", "Cost")} value={fmtPrice(row().cost)} />
        <Stat label={loc("仓位", "Weight")} value={`${row().weight.toFixed(1)}%`} />
        <Column style={{ gap: 4, minWidth: 0, alignItems: "flex-end" }}>
          <Label size={11} color={colors.faint}>{loc("今日盈亏", "Today")}</Label>
          <Row style={{ gap: 6, alignItems: "baseline", justifyContent: "flex-end" }}>
            <Label size={13} weight={600} color={tone(row().dayPct)} style={{ fontFamily: "Monospace" }}>
              {fmtSignedPnl(row().dayPnl)}
            </Label>
            <Label size={12} color={tone(row().dayPct)} style={{ fontFamily: "Monospace" }}>
              {`${sign(row().dayPct)}%`}
            </Label>
          </Row>
        </Column>
      </View>
    </Pressable>
  );
}

function OrderRow(props: {
  order: Order;
  engine: QuoteEngine;
  onCancel: (id: string) => void;
  onOpen: (symbol: string) => void;
}) {
  const order = () => props.order;
  return (
    <Pressable
      role={Role.Button}
      onClick={() => props.onOpen(order().symbol)}
      hoverStyle={{ backgroundColor: `${colors.raised}66` }}
      style={{
        paddingLeft: 16,
        paddingRight: 16,
        paddingTop: 12,
        paddingBottom: 12,
        flexDirection: "row",
        gap: 10,
        alignItems: "center",
      }}
    >
      <View
        style={{
          width: 4,
          height: 36,
          borderRadius: 2,
          backgroundColor: order().side === "buy" ? tone(1) : tone(-1),
        }}
      />
      <Column style={{ flex: 1, minWidth: 0, gap: 3 }}>
        <Row style={{ gap: 6, alignItems: "baseline" }}>
          <Label size={14} weight={600}>{code(order().symbol)}</Label>
          <Label size={12} color={colors.dim}>{props.engine.ins(order().symbol).name}</Label>
        </Row>
        <Label size={11} color={colors.faint} style={{ fontFamily: "Monospace" }}>
          {`${order().type === "market" ? loc("市价", "Mkt") : loc("限价", "Lmt")} ${fmtPrice(order().price)} · ${fmtQty(order().qty)}${loc("股", " sh")} · ${order().status === "pending" ? loc("待成交", "open") : loc("已成交", "filled")}`}
        </Label>
      </Column>
      <If when={order().status === "pending"}>
        <Action label={loc("撤单", "Cancel")} onClick={() => props.onCancel(order().id)} style={{ minHeight: 30 }} />
      </If>
    </Pressable>
  );
}

function fmtSignedPnl(value: number): string {
  return `${value >= 0 ? "+" : "-"}${fmtPrice(Math.abs(value))}`;
}
