import type { Child, Component } from "impasto";
import type { BenchStore } from "./store";
import type { IosSceneId } from "./types";
import { BentoMiniPreview, BentoScene } from "./scenes/bento";
import { CardStackMiniPreview, CardStackScene } from "./scenes/card-stack";
import { CarouselMiniPreview, CarouselScene } from "./scenes/carousel";
import { FormMiniPreview, FormScene } from "./scenes/form";
import { GridMiniPreview, GridScene } from "./scenes/grid";
import { ListMiniPreview, ListScene } from "./scenes/list";
import { PagingFeedMiniPreview, PagingFeedScene } from "./scenes/paging-feed";
import { PushMiniPreview, PushScene } from "./scenes/push";
import { SheetMiniPreview, SheetScene } from "./scenes/sheet";
import { StickyHeaderMiniPreview, StickyHeaderScene } from "./scenes/sticky-header";
import { StretchyHeaderMiniPreview, StretchyHeaderScene } from "./scenes/stretchy-header";
import { TabBarMiniPreview, TabBarScene } from "./scenes/tab-bar";

export interface RegisteredScene {
  readonly id: IosSceneId;
  readonly order: number;
  readonly title: string;
  readonly swiftUiApi: string;
  readonly appArchetype: string;
  readonly accent: string;
  readonly Scene: Component<{ store: BenchStore }>;
  readonly MiniPreview: Component<{ active: boolean }>;
}

/**
 * All 12 classic iOS layouts in the exact 3x4 presentation order of @purcelldev's
 * "Types of iOS Layouts", connected into a single shared-state Impasto application.
 */
export const IOS_SCENES: readonly RegisteredScene[] = [
  {
    id: "list",
    order: 1,
    title: "List",
    swiftUiApi: "List",
    appArchetype: "Mail Inbox",
    accent: "#007aff",
    Scene: ListScene,
    MiniPreview: ListMiniPreview,
  },
  {
    id: "grid",
    order: 2,
    title: "Grid",
    swiftUiApi: "LazyVGrid",
    appArchetype: "Photos Library",
    accent: "#0a84ff",
    Scene: GridScene,
    MiniPreview: GridMiniPreview,
  },
  {
    id: "carousel",
    order: 3,
    title: "Carousel",
    swiftUiApi: "ScrollView(.horizontal)",
    appArchetype: "App Store Today",
    accent: "#ff2d55",
    Scene: CarouselScene,
    MiniPreview: CarouselMiniPreview,
  },
  {
    id: "tab-bar",
    order: 4,
    title: "Tab Bar",
    swiftUiApi: "TabView",
    appArchetype: "Liquid Glass Shell",
    accent: "#14b8a6",
    Scene: TabBarScene,
    MiniPreview: TabBarMiniPreview,
  },
  {
    id: "sheet",
    order: 5,
    title: "Sheet",
    swiftUiApi: ".sheet",
    appArchetype: "Maps Detents",
    accent: "#f59e0b",
    Scene: SheetScene,
    MiniPreview: SheetMiniPreview,
  },
  {
    id: "push",
    order: 6,
    title: "Push",
    swiftUiApi: "NavigationStack",
    appArchetype: "4-Level Project",
    accent: "#6366f1",
    Scene: PushScene,
    MiniPreview: PushMiniPreview,
  },
  {
    id: "sticky-header",
    order: 7,
    title: "Sticky Header",
    swiftUiApi: "pinnedViews",
    appArchetype: "Market Directory",
    accent: "#f97316",
    Scene: StickyHeaderScene,
    MiniPreview: StickyHeaderMiniPreview,
  },
  {
    id: "paging-feed",
    order: 8,
    title: "Paging Feed",
    swiftUiApi: ".paging",
    appArchetype: "Vertical Reels",
    accent: "#06b6d4",
    Scene: PagingFeedScene,
    MiniPreview: PagingFeedMiniPreview,
  },
  {
    id: "bento",
    order: 9,
    title: "Bento",
    swiftUiApi: "Grid",
    appArchetype: "Activity Dashboard",
    accent: "#a855f7",
    Scene: BentoScene,
    MiniPreview: BentoMiniPreview,
  },
  {
    id: "form",
    order: 10,
    title: "Form",
    swiftUiApi: "Form",
    appArchetype: "iOS Settings",
    accent: "#22c55e",
    Scene: FormScene,
    MiniPreview: FormMiniPreview,
  },
  {
    id: "card-stack",
    order: 11,
    title: "Card Stack",
    swiftUiApi: "DragGesture",
    appArchetype: "Swipeable Deck",
    accent: "#ef4444",
    Scene: CardStackScene,
    MiniPreview: CardStackMiniPreview,
  },
  {
    id: "stretchy-header",
    order: 12,
    title: "Stretchy Header",
    swiftUiApi: ".visualEffect",
    appArchetype: "Album Detail",
    accent: "#3b82f6",
    Scene: StretchyHeaderScene,
    MiniPreview: StretchyHeaderMiniPreview,
  },
];

export const SCENE_ROWS: readonly (readonly RegisteredScene[])[] = [
  IOS_SCENES.slice(0, 3),
  IOS_SCENES.slice(3, 6),
  IOS_SCENES.slice(6, 9),
  IOS_SCENES.slice(9, 12),
];

export function findScene(id: string): RegisteredScene | undefined {
  return IOS_SCENES.find((s) => s.id === id);
}

export function renderSceneById(id: IosSceneId, store: BenchStore): Child {
  const entry = findScene(id);
  if (!entry) return null;
  return entry.Scene({ store });
}
