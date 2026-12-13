import {
  bindKeymap, cleanup, effect, ErrorBoundary, setColorScheme, untracked, View, type Node,
} from "impasto";
import { addEventListener, removeEventListener } from "@impasto/linking";
import { TabPill } from "./widgets/tab-pill.tsx";
import { MarketsPage } from "./pages/stocks.tsx";
import { AccountPage } from "./pages/account.tsx";
import { OrderSheetHost } from "./pages/order.tsx";
import { SearchPage } from "./pages/search.tsx";
import { SettingsPage } from "./pages/settings.tsx";
import { StockPage } from "./pages/stock.tsx";
import { TextSelectionPage } from "./pages/text-selection.tsx";
import { createRouter, RouterView } from "./ui/router.tsx";
import { SafeArea, ToastHost } from "./ui/index.tsx";
import { Action, Label, colors } from "./widgets/stocks/ui.tsx";
import { ensureTheme } from "./widgets/stocks/theme.ts";
import { loc } from "./copy.ts";
import { settings } from "./state/settings.ts";
import { accountRef, AccountContext } from "./state/account-ref.ts";
import { QuotesContext, toggleMarket, wireQuotes } from "./state/quotes-provider.tsx";

const TEXT_SELECTION = "/text-selection";
const ROOTS = ["/markets", "/account", "/settings", TEXT_SELECTION, "/search"];

export function initialPath(url: string | null): string {
  const path = url?.replace(/^impasto:\/\//, "/") ?? "";
  return ROOTS.includes(path) || path.startsWith("/stock/") || path.startsWith("/order/")
    ? path
    : "/markets";
}

export function App(props: { initial?: string }) {
  ensureTheme();
  const router = createRouter(untracked(() => props.initial) ?? "/markets");
  const quotes = wireQuotes();
  const account = accountRef();

  // Subscribes only to `settings.brightness` via the native Solid2 store.
  effect(() => setColorScheme(settings.brightness));

  // Route incoming runtime deep-link URLs (`impasto://stock/AAPL.US`, etc.).
  const onUrl = (payload: { url?: string }) => {
    if (!payload?.url) return;
    const next = initialPath(payload.url);
    if (next.startsWith("/stock/") || next.startsWith("/order/") || next === "/search" || next === TEXT_SELECTION) {
      router.push(next);
    } else {
      router.reset(next);
    }
  };
  try {
    addEventListener("url", onUrl);
    cleanup(() => {
      try {
        removeEventListener("url", onUrl);
      } catch {
        /* unlinked scene */
      }
    });
  } catch {
    /* unlinked scene without linking event emitter */
  }

  let disposeKeymap: (() => void) | undefined;
  cleanup(() => disposeKeymap?.());
  const attachKeymap = (node: Node) => {
    disposeKeymap?.();
    disposeKeymap = bindKeymap(
      node,
      [
        { key: "Escape", action: "back" },
        { key: "/", action: "search" },
        { key: " ", action: "toggle-market" },
      ],
      (action) => {
        if (action === "back") return router.pop();
        if (action === "search") {
          router.push("/search");
          return true;
        }
        if (action === "toggle-market") {
          toggleMarket();
          return true;
        }
        return false;
      },
    );
  };

  function render(path: string) {
    switch (path) {
      case "/account":
        return <AccountPage router={router} />;
      case "/settings":
        return <SettingsPage router={router} />;
      case "/search":
        return <SearchPage router={router} />;
      case TEXT_SELECTION:
        return <TextSelectionPage back={router.pop} />;
      default: {
        const [, kind, symbol] = path.split("/");
        if (kind === "stock" && symbol) {
          return <StockPage router={router} symbol={symbol} transitioning={false} />;
        }
        if (kind === "order" && symbol) {
          return <OrderSheetHost router={router} symbol={symbol} />;
        }
        return (
          <MarketsPage
            router={router}
            title={loc("行情", "Markets")}
            empty={loc("暂无证券", "No symbols")}
          />
        );
      }
    }
  }

  return (
    <QuotesContext.Provider value={quotes}>
      <AccountContext.Provider value={account}>
        <SafeArea ref={attachKeymap} style={{ backgroundColor: colors.bg }}>
          <ToastHost>
            <ErrorBoundary
              fallback={(error, reset) => (
                <View class="flex-1 items-center justify-center p-6 gap-4" style={{ backgroundColor: colors.bg }}>
                  <View
                    class="w-full max-w-sm p-5 gap-3 border"
                    style={{
                      borderRadius: 16,
                      borderCurve: "continuous",
                      backgroundColor: colors.bar,
                      borderColor: colors.line,
                    }}
                  >
                    <Label size={16} weight={600}>
                      {loc("页面发生异常", "Something went wrong")}
                    </Label>
                    <Label size={13} color={colors.dim} style={{ numberOfLines: 4 }}>
                      {String(error)}
                    </Label>
                    <View class="flex-row gap-2">
                      <Action label={loc("重试", "Retry")} primary onClick={reset} style={{ flex: 1 }} />
                      <Action label={loc("返回", "Back")} onClick={router.pop} style={{ flex: 1 }} />
                    </View>
                  </View>
                </View>
              )}
            >
              <RouterView router={router} render={render} />
              <TabPill router={router} />
            </ErrorBoundary>
          </ToastHost>
        </SafeArea>
      </AccountContext.Provider>
    </QuotesContext.Provider>
  );
}
