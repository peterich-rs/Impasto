import { flush, produce, reconcile, signal, store, unwrap } from "impasto";
import { UNIVERSE } from "../engine/universe.ts";

const KEY = "impasto.quotes.watchlist.v1";

// Keep the familiar first rows and seed the rest of the simulated market.
const featured = [
  "HSI.HK",
  "HSTECH.HK",
  "SPX.US",
  "NDX.US",
  "CSI300.CN",
  "00700.HK",
  "AAPL.US",
  "NVDA.US",
  "600519.CN",
  "300750.CN",
  "TSLA.US",
  "09988.HK",
];
const defaults = [
  ...featured,
  ...UNIVERSE.filter(({ index, symbol }) => !index && !featured.includes(symbol))
    .map(({ symbol }) => symbol),
];

function buildLookup(symbols: readonly string[]): Record<string, boolean> {
  const lookup: Record<string, boolean> = {};
  for (const symbol of symbols) lookup[symbol] = true;
  return lookup;
}

type WatchlistState = {
  symbols: string[];
  lookup: Record<string, boolean>;
};

/**
 * Watchlist state backed by a native Solid2 store.
 * `lookup[symbol]` provides O(1) membership and O(1) reactive fan-out so toggling
 * one star updates only that symbol's row instead of every visible row.
 */
const [watchlistState, setWatchlist] = store<WatchlistState>({
  symbols: [...defaults],
  lookup: buildLookup(defaults),
});
const loaded = signal(false);

export const watchlistStore = watchlistState;
export const watchlistSig = (): readonly string[] => watchlistState.symbols;
export const watchlistLoaded = loaded;

export function inWatchlist(symbol: string): boolean {
  return Boolean(watchlistState.lookup[symbol]);
}

export function toggleWatch(symbol: string): void {
  flush(() => {
    setWatchlist(
      produce((draft) => {
        const index = draft.symbols.indexOf(symbol);
        if (index >= 0) {
          draft.symbols.splice(index, 1);
          draft.lookup[symbol] = false;
        } else {
          draft.symbols.push(symbol);
          draft.lookup[symbol] = true;
        }
      }),
    );
  });
  void persist();
}

async function persist(): Promise<void> {
  try {
    const { asyncStorage } = await import("@impasto/storage");
    await asyncStorage.setItem(KEY, JSON.stringify(unwrap(watchlistState.symbols)));
  } catch {
    /* unlinked scene */
  }
}

export async function loadWatchlist(): Promise<void> {
  if (loaded()) {
    return;
  }
  loaded.set(true);
  try {
    const { asyncStorage } = await import("@impasto/storage");
    const raw = await asyncStorage.getItem(KEY);
    if (raw) {
      const parsed = JSON.parse(raw) as unknown;
      if (Array.isArray(parsed) && parsed.every((s) => typeof s === "string")) {
        const symbols = parsed as string[];
        flush(() => {
          setWatchlist("symbols", reconcile(symbols));
          setWatchlist("lookup", reconcile(buildLookup(symbols)));
        });
      }
    }
  } catch {
    /* unlinked scene */
  }
}
