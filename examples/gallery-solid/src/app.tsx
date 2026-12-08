import { ErrorBoundary, effect, setColorScheme, untracked } from "impasto";
import { TabPill } from "./widgets/tab-pill.tsx";
import { MarketsPage, WatchlistPage } from "./pages/stocks.tsx";
import { AccountPage } from "./pages/account.tsx";
import { OrderSheetHost } from "./pages/order.tsx";
import { SearchPage } from "./pages/search.tsx";
import { SettingsPage } from "./pages/settings.tsx";
import { StockPage } from "./pages/stock.tsx";
import { TextSelectionPage } from "./pages/text-selection.tsx";
import { createRouter, RouterView } from "./ui/router.tsx";
import { SafeArea, ToastHost } from "./ui/index.tsx";
import { Action, Label, colors } from "./widgets/stocks/ui.tsx";
import { loc } from "./copy.ts";
import { settingsSig } from "./state/settings.ts";

const TEXT_SELECTION = "/text-selection";
const ROOTS = ["/watchlist", "/markets", "/account", "/settings", TEXT_SELECTION, "/search"];

export function initialPath(url: string | null): string {
  const path = url?.replace(/^impasto:\/\//, "/") ?? "";
  return ROOTS.includes(path) || path.startsWith("/stock/") || path.startsWith("/order/") ? path : "/watchlist";
}

export function App(props: { initial?: string }) {
  const router = createRouter(untracked(() => props.initial) ?? "/watchlist");
  effect(() => setColorScheme(settingsSig().brightness));

  function render(path: string) {
    switch (path) {
      case "/account": return <AccountPage router={router} />;
      case "/settings": return <SettingsPage router={router} />;
      case "/search": return <SearchPage router={router} />;
      case TEXT_SELECTION: return <TextSelectionPage back={router.pop} />;
      case "/markets": return <MarketsPage router={router} title={loc("行情", "Markets")} empty={loc("暂无证券", "No symbols")} />;
      default: {
        const [, kind, symbol] = path.split("/");
        if (kind === "stock" && symbol) return <StockPage router={router} symbol={symbol} transitioning={false} />;
        if (kind === "order" && symbol) return <OrderSheetHost router={router} symbol={symbol} />;
        return <WatchlistPage router={router} title={loc("自选", "Watchlist")}
          empty={loc("还没有自选，去搜索添加", "Nothing here yet. Search to add symbols")}
          emptyAction={loc("去搜索", "Search")} onEmpty={() => router.push("/search")} />;
      }
    }
  }

  return <SafeArea style={{ backgroundColor: colors.bg }}>
    <ToastHost>
      <ErrorBoundary fallback={(error, reset) => <>
        <Label>{String(error)}</Label>
        <Action label={loc("重试", "Retry")} onClick={reset} />
        <Action label={loc("返回", "Back")} onClick={router.pop} />
      </>}>
        <RouterView router={router} render={render} />
        <TabPill router={router} />
      </ErrorBoundary>
    </ToastHost>
  </SafeArea>;
}
