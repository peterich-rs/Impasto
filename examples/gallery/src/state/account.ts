import { flush, produce, reconcile, store, unwrap } from "impasto";
import type { QuoteEngine } from "../engine/engine.ts";
import type { Order, OrderSide, OrderType, Position } from "../engine/types.ts";
import { round2 } from "../engine/universe.ts";
import { SEED_CASH, SEED_POSITIONS } from "./portfolio.ts";

const FEE_RATE = 0.0003;
const MIN_FEE = 5;
const SPLIT_QTY = 4000;
const KEY = "impasto.quotes.account.v1";

type Snapshot = {
  cash: number;
  positions: Position[];
  orders: Order[];
};

export type SubmitResult =
  | { ok: true; order: Order }
  | { ok: false; reason: string };

/**
 * Mock brokerage backed by a native Solid2 store.
 * Multi-field mutations (cash + positions + orders) batch atomically inside `flush`,
 * and `reconcile` preserves row identities across hydration and fills.
 */
export function createAccount(engine: QuoteEngine) {
  const [state, setState] = store<Snapshot>({
    cash: SEED_CASH,
    positions: SEED_POSITIONS.map((position) => ({ ...position })),
    orders: [],
  });

  const cash = () => state.cash;
  const positions = (): readonly Position[] => state.positions;
  const orders = (): readonly Order[] => state.orders;

  const feeOf = (amount: number): number =>
    Math.max(MIN_FEE, round2(amount * FEE_RATE));

  // Hydration reads disk after an await. A submit, fill, cancel, or reset that
  // already changed this book must win over that in-flight snapshot.
  let revision = 0;
  function touch(): void {
    revision += 1;
  }

  function holding(symbol: string): number {
    return state.positions.find((p) => p.symbol === symbol)?.qty ?? 0;
  }

  function clipSize(remaining: number, lot: number): number {
    return remaining > SPLIT_QTY
      ? Math.max(lot, Math.floor(remaining / (2 * lot)) * lot)
      : remaining;
  }

  function reservedCost(price: number, qty: number, lot: number): number {
    let total = price * qty;
    for (let remaining = qty; remaining > 0;) {
      const clip = clipSize(remaining, lot);
      total += feeOf(clip * price);
      remaining -= clip;
    }
    return round2(total);
  }

  function availableCash(): number {
    return Math.max(
      0,
      round2(
        state.cash -
          state.orders.reduce(
            (total, order) =>
              order.status === "pending" && order.side === "buy"
                ? total +
                  reservedCost(
                    order.price,
                    order.qty - order.filled,
                    engine.ins(order.symbol).lot,
                  )
                : total,
            0,
          ),
      ),
    );
  }

  function availableHolding(symbol: string): number {
    return Math.max(
      0,
      holding(symbol) -
        state.orders.reduce(
          (total, order) =>
            order.status === "pending" &&
            order.side === "sell" &&
            order.symbol === symbol
              ? total + order.qty - order.filled
              : total,
          0,
        ),
    );
  }

  function limitBand(symbol: string): { lo: number; hi: number } {
    const q = engine.quote(symbol);
    const ins = engine.ins(symbol);
    if (ins.market === "cn") {
      return {
        lo: round2(q.prevClose * 0.9),
        hi: round2(q.prevClose * 1.1),
      };
    }
    const span = q.prevClose * ins.sigma * 0.05;
    return {
      lo: round2(q.prevClose - span),
      hi: round2(q.prevClose + span),
    };
  }

  function applyFillDraft(
    draft: Snapshot,
    live: Order,
    price: number,
    clip: number,
  ): Order {
    const amount = clip * price;
    const fee = feeOf(amount);
    draft.cash = round2(
      draft.cash + (live.side === "buy" ? -amount - fee : amount - fee),
    );
    const index = draft.positions.findIndex((p) => p.symbol === live.symbol);
    if (live.side === "buy") {
      if (index === -1) {
        draft.positions.push({ symbol: live.symbol, qty: clip, avgCost: price });
      } else {
        const pos = draft.positions[index]!;
        const total = pos.avgCost * pos.qty + price * clip;
        pos.qty += clip;
        pos.avgCost = round2(total / Math.max(1, pos.qty));
      }
    } else if (index >= 0) {
      const pos = draft.positions[index]!;
      pos.qty -= clip;
      if (pos.qty <= 0) {
        draft.positions.splice(index, 1);
      }
    }
    const filled = live.filled + clip;
    return {
      ...live,
      filled,
      avgFill: round2((live.avgFill * live.filled + price * clip) / filled),
      status: filled >= live.qty ? "filled" : "pending",
    };
  }

  function submit(
    symbol: string,
    side: OrderSide,
    type: OrderType,
    price: number,
    qty: number,
  ): SubmitResult {
    const lot = engine.ins(symbol).lot;
    price = type === "market" ? engine.quote(symbol).last : round2(price);
    if (
      !Number.isFinite(price) ||
      price <= 0 ||
      !Number.isSafeInteger(qty) ||
      qty <= 0 ||
      qty % lot !== 0
    ) {
      return { ok: false, reason: "价格或数量无效" };
    }
    const band = limitBand(symbol);
    if (price < band.lo || price > band.hi) {
      return {
        ok: false,
        reason: `超出限制价区间 ${band.lo.toFixed(2)}–${band.hi.toFixed(2)}`,
      };
    }
    const amount = price * qty;
    if (
      side === "buy" &&
      (type === "market" ? amount + feeOf(amount) : reservedCost(price, qty, lot)) >
        availableCash()
    ) {
      return { ok: false, reason: "资金不足" };
    }
    if (side === "sell" && availableHolding(symbol) < qty) {
      return { ok: false, reason: "持仓不足" };
    }
    let id = engine.nextId("o");
    while (state.orders.some((order) => order.id === id)) {
      id = engine.nextId("o");
    }
    const order: Order = {
      id,
      symbol,
      side,
      type,
      price: round2(price),
      qty,
      filled: 0,
      avgFill: 0,
      status: "pending",
      createdAt: engine.simNow(),
    };
    let submitted = order;
    touch();
    flush(() => {
      setState(
        produce((draft) => {
          submitted =
            type === "market" ? applyFillDraft(draft, order, price, qty) : order;
          draft.orders.unshift(submitted);
        }),
      );
    });
    void persist();
    return { ok: true, order: submitted };
  }

  function fill(orderId: string, price: number): void {
    touch();
    flush(() => {
      setState(
        produce((draft) => {
          const index = draft.orders.findIndex((item) => item.id === orderId);
          if (index < 0) return;
          const live = draft.orders[index]!;
          if (live.status !== "pending") return;
          const clip = clipSize(
            live.qty - live.filled,
            engine.ins(live.symbol).lot,
          );
          draft.orders[index] = applyFillDraft(draft, live, price, clip);
        }),
      );
    });
    void persist();
  }

  // Matching runs inside the engine tick so a limit fill and its UI land together.
  engine.onTick((symbol, price) => {
    const matched: string[] = [];
    for (const o of state.orders) {
      if (o.symbol !== symbol || o.status !== "pending" || o.type !== "limit") {
        continue;
      }
      const crossed = o.side === "buy" ? price <= o.price : price >= o.price;
      if (crossed) matched.push(o.id);
    }
    for (const id of matched) fill(id, price);
  });

  function cancel(id: string): void {
    touch();
    flush(() => {
      setState(
        produce((draft) => {
          const target = draft.orders.find(
            (o) => o.id === id && o.status === "pending",
          );
          if (target) target.status = "cancelled";
        }),
      );
    });
    void persist();
  }

  /** Back to the opening book. Watchlist and settings are untouched. */
  function reset(): void {
    touch();
    flush(() => {
      setState("cash", SEED_CASH);
      setState(
        "positions",
        reconcile(
          SEED_POSITIONS.map((position) => ({ ...position })),
          { key: "symbol" },
        ),
      );
      setState("orders", reconcile([], { key: "id" }));
    });
    void persist();
  }

  async function persist(): Promise<void> {
    try {
      const { asyncStorage } = await import("@impasto/storage");
      const raw = unwrap(state);
      const snap: Snapshot = {
        cash: raw.cash,
        positions: raw.positions,
        orders: raw.orders,
      };
      await asyncStorage.setItem(KEY, JSON.stringify(snap));
    } catch {
      /* unlinked scene */
    }
  }

  async function hydrate(): Promise<void> {
    const ticket = revision;
    try {
      const { asyncStorage } = await import("@impasto/storage");
      if (ticket !== revision) return;
      const raw = await asyncStorage.getItem(KEY);
      if (ticket !== revision || !raw) return;
      const parsed = JSON.parse(raw) as Partial<Snapshot>;
      flush(() => {
        if (typeof parsed.cash === "number" && Number.isFinite(parsed.cash)) {
          setState("cash", parsed.cash);
        }
        if (Array.isArray(parsed.positions)) {
          setState(
            "positions",
            reconcile(parsed.positions.filter(isPosition), { key: "symbol" }),
          );
        }
        if (Array.isArray(parsed.orders)) {
          setState(
            "orders",
            reconcile(parsed.orders.filter(isOrder), { key: "id" }),
          );
        }
      });
    } catch {
      /* unlinked scene */
    }
  }
  void hydrate();

  function flatten(symbol: string): SubmitResult {
    const qty = availableHolding(symbol);
    if (qty <= 0) {
      return { ok: false, reason: "没有持仓" };
    }
    return submit(symbol, "sell", "market", engine.quote(symbol).last, qty);
  }

  /** Liquidation value of the book at current prices. */
  function marketValue(): number {
    return round2(
      state.positions.reduce(
        (sum, p) => sum + p.qty * engine.quote(p.symbol).last,
        0,
      ),
    );
  }

  return {
    state,
    cash,
    positions,
    orders,
    submit,
    cancel,
    flatten,
    reset,
    holding,
    availableCash,
    availableHolding,
    feeOf,
    marketValue,
    limitBand,
  };
}

function isPosition(value: unknown): value is Position {
  if (value === null || typeof value !== "object") return false;
  const row = value as Position;
  return (
    typeof row.symbol === "string" &&
    Number.isFinite(row.qty) &&
    Number.isFinite(row.avgCost)
  );
}

function isOrder(value: unknown): value is Order {
  if (value === null || typeof value !== "object") return false;
  const row = value as Order;
  return (
    typeof row.id === "string" &&
    typeof row.symbol === "string" &&
    (row.side === "buy" || row.side === "sell") &&
    (row.type === "market" || row.type === "limit") &&
    Number.isFinite(row.price) &&
    Number.isInteger(row.qty)
  );
}

export type Account = ReturnType<typeof createAccount>;
