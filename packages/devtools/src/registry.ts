/** Page registry. Built-in pages first; third-party pages append. */

import { signal, type Child } from "impasto";
import { unseenErrors } from "./store.ts";
import { ConsolePage } from "./pages/console.tsx";
import { ErrorsPage } from "./pages/errors.tsx";
import { NetworkPage } from "./pages/network.tsx";
import { PerformancePage } from "./pages/performance.tsx";
import { InspectorPage } from "./pages/inspector.tsx";
import { LayoutPage } from "./pages/layout.tsx";
import { InfoPage } from "./pages/info.tsx";
export type DevtoolPage = {
  id: string;
  title: string;
  badge?: () => number;
  render: () => Child;
};
const builtins: readonly DevtoolPage[] = [
  {
    id: "console",
    title: "日志",
    render: () => ConsolePage(),
  },
  {
    id: "errors",
    title: "错误",
    badge: unseenErrors,
    render: () => ErrorsPage(),
  },
  {
    id: "network",
    title: "网络",
    render: () => NetworkPage(),
  },
  {
    id: "performance",
    title: "性能",
    render: () => PerformancePage(),
  },
  {
    id: "inspector",
    title: "检查",
    render: () => InspectorPage(),
  },
  {
    id: "layout",
    title: "布局",
    render: () => LayoutPage(),
  },
  {
    id: "info",
    title: "信息",
    render: () => InfoPage(),
  },
];

const pages = signal(builtins);

export function registerDevtoolPage(page: DevtoolPage): () => void {
  pages.update(current => [...current, page]);
  return () => pages.update(current => current.filter(entry => entry !== page));
}

export function devtoolPages(): readonly DevtoolPage[] {
  return pages();
}

export function resetPagesForTests(): void {
  pages.set(builtins);
}
