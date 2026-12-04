import { untrack } from "solid-js";
import { AppRoot } from "@impasto/app";
import { directionFor, type NodeHandle } from "@impasto/solid-renderer";
import {
  ErrorPage as UiErrorPage,
  SafeAreaView,
  messageOf as uiMessageOf,
  stackOf as uiStackOf,
} from "@impasto/solid-ui";
import { settingsSig } from "./state/settings.ts";
import { RouterView, createRouter } from "@impasto/solid-router";
import { TabPill } from "./widgets/tab-pill.tsx";
import { MarketsPage, WatchlistPage } from "./pages/stocks.tsx";
import { colors } from "./widgets/stocks/theme.ts";
import { loc } from "./copy.ts";

const galleryPalette = {
  bg: colors.bg, background: colors.bg, surface: colors.bar, surfaceContainer: colors.raised,
  outline: colors.line, outlineVariant: colors.line, text: colors.ink,
  onBackground: colors.ink, onSurface: colors.ink, onSurfaceContainer: colors.ink, textMuted: colors.dim,
  accent: colors.lime, primary: colors.lime, focusRing: colors.lime, onPrimary: colors.bg,
  primaryContainer: colors.raised, onPrimaryContainer: colors.ink,
  danger: colors.down, success: colors.up, warning: colors.amber,
};

const TEXT_SELECTION = "/text-selection";
const TAB_PATHS = ["/watchlist", "/account", "/settings"];

/** Deep links open on the matching route; anything else lands on the watchlist. */
export function initialPath(url: string | null): string {
  const path = url?.replace(/^impasto:\/\//, "/") ?? "";
  return path.startsWith("/stock/") || path.startsWith("/search") || (TAB_PATHS.includes(path) || path === TEXT_SELECTION) ? path : "/watchlist";
}

export function App(props: { initial?: string }): NodeHandle {
  const router = createRouter(
    [
      { path: "/watchlist", component: () => WatchlistPage({
        router, title: loc("自选", "Watchlist"), empty: loc("还没有自选，去搜索添加", "Nothing here yet. Search to add symbols"),
        emptyAction: loc("去搜索", "Search"), onEmpty: () => void router.push("/search"),
      }) },
      { path: "/markets", component: () => MarketsPage({ router, title: loc("行情", "Markets"), empty: loc("暂无证券", "No symbols") }) },
      {
        path: "/account",
        lazy: () => import("./pages/account.tsx").then(({ AccountPage }) => ({ default: () => AccountPage({ router }) })),
      },
      {
        path: "/settings",
        lazy: () => import("./pages/settings.tsx").then(({ SettingsPage }) => ({ default: () => SettingsPage({ router }) })),
      },
      {
        path: TEXT_SELECTION,
        lazy: () => import("./pages/text-selection.tsx").then(({ TextSelectionPage }) => ({
          default: () => TextSelectionPage({ back: () => void router.pop() }),
        })),
      },
      {
        path: "/search",
        lazy: () => import("./pages/search.tsx").then(({ SearchPage }) => ({ default: () => SearchPage({ router }) })),
      },
      {
        path: "/stock/:symbol",
        lazy: () => import("./pages/stock.tsx").then(({ StockPage }) => ({
          default: (p) => StockPage({
            router,
            symbol: p.params.symbol ?? "",
            get transitioning() { return p.phase !== "live"; },
          }),
        })),
      },
      {
        path: "/order/:symbol",
        lazy: () => import("./pages/order.tsx").then(({ OrderSheetHost }) => ({
          default: (p) => OrderSheetHost({ router, symbol: p.params.symbol ?? "" }),
        })),
      },
    ],
    {
      initial: untrack(() => props.initial) ?? "/watchlist",
      tabs: {
        initial: "watchlist",
        branches: { watchlist: "/watchlist", account: "/account", settings: "/settings" },
        maxRetained: 2,
      },
    },
  );
  return (
    <AppRoot router={router} theme={{ brightness: "dark", tokens: { color: galleryPalette } }}>
      <SafeAreaView
        style={{
          flex: 1,
          width: "100%",
          height: "100%",
          minWidth: 0,
          minHeight: 0,
          backgroundColor: colors.bg,
          layoutDirection: directionFor(settingsSig().locale) === "rtl" ? "rtl" : "ltr",
        }}
      >
        <RouterView
          router={router}
          background={colors.bg}
          opaque
          errorFallback={(err, reset) => (
            <UiErrorPage
              message={uiMessageOf(err)}
              stack={uiStackOf(err)}
              retry={() => reset()}
              onBack={() => void router.pop()}
            />
          )}
        />
        <TabPill router={router} />
      </SafeAreaView>
    </AppRoot>
  );
}
