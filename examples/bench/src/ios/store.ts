import { createListStore, signal, type ListStore, type ScrollController } from "impasto";
import { getTargetRect } from "./gestures";
import {
  buildDatasets,
  type AlbumTrack,
  type AppDatasets,
  type CarouselStory,
  type DeckCard,
  type FeedSlide,
  type MailItem,
  type MapPlace,
  type MediaItem,
  type StickyEntry,
} from "./theme";
import type {
  BenchStressLevel,
  BenchThemeMode,
  IosPageId,
  JourneyAssertionName,
} from "./types";
import { datasetCountsFor } from "./types";

export interface BenchStore {
  readonly stress: ReturnType<typeof signal<BenchStressLevel>>;
  readonly theme: ReturnType<typeof signal<BenchThemeMode>>;
  readonly seed: ReturnType<typeof signal<number>>;
  readonly currentPage: ReturnType<typeof signal<IosPageId>>;
  readonly previousPage: ReturnType<typeof signal<IosPageId>>;
  readonly overviewShowcase: ReturnType<typeof signal<boolean>>;
  readonly datasets: ReturnType<typeof signal<AppDatasets>>;

  // 01 List (Inbox)
  readonly mailStore: ListStore<MailItem>;
  readonly mailSearch: ReturnType<typeof signal<string>>;
  readonly mailFilter: ReturnType<typeof signal<"all" | "unread" | "flagged" | "attachments">>;
  readonly mailScrollY: ReturnType<typeof signal<number>>;
  readonly mailInsertedCount: ReturnType<typeof signal<number>>;
  readonly mailSwipedIds: ReturnType<typeof signal<readonly number[]>>;
  readonly mailSelectedId: ReturnType<typeof signal<number | null>>;

  // 02 Grid (Photos)
  readonly mediaItems: ReturnType<typeof signal<readonly MediaItem[]>>;
  readonly favoriteMediaIds: ReturnType<typeof signal<readonly number[]>>;
  readonly gridCols: ReturnType<typeof signal<2 | 3 | 4>>;
  readonly gridCategory: ReturnType<typeof signal<"All" | MediaItem["category"]>>;
  readonly gridScrollY: ReturnType<typeof signal<number>>;

  // 03 Carousel
  readonly stories: ReturnType<typeof signal<readonly CarouselStory[]>>;
  readonly carouselActiveIdx: ReturnType<typeof signal<number>>;
  readonly installedStoryIds: ReturnType<typeof signal<readonly number[]>>;
  readonly carouselScrollX: ReturnType<typeof signal<number>>;

  // 04 Tab Bar
  readonly tabActive: ReturnType<typeof signal<"today" | "explore" | "library" | "search">>;
  readonly tabSearch: ReturnType<typeof signal<string>>;
  readonly tabTodayScrollY: ReturnType<typeof signal<number>>;

  // 05 Sheet
  readonly places: ReturnType<typeof signal<readonly MapPlace[]>>;
  readonly sheetPlaceId: ReturnType<typeof signal<string | null>>;
  readonly sheetDetent: ReturnType<typeof signal<"closed" | "medium" | "large">>;
  readonly sheetCommentsScrollY: ReturnType<typeof signal<number>>;
  readonly sheetDismissCount: ReturnType<typeof signal<number>>;

  // 06 Push
  readonly pushDepth: ReturnType<typeof signal<number>>;
  readonly pushAnimating: ReturnType<typeof signal<boolean>>;
  readonly pushCompletedSubtasks: ReturnType<typeof signal<readonly number[]>>;
  readonly pushCancelCount: ReturnType<typeof signal<number>>;
  readonly pushCommitCount: ReturnType<typeof signal<number>>;

  // 07 Sticky Header
  readonly stickyRows: ReturnType<typeof signal<readonly StickyEntry[]>>;
  readonly stickyIndices: ReturnType<typeof signal<readonly number[]>>;
  readonly stickyFilter: ReturnType<typeof signal<"all" | "gainers" | "followed">>;
  readonly stickyActiveSection: ReturnType<typeof signal<string>>;
  readonly stickyMaxSectionSeen: ReturnType<typeof signal<number>>;
  readonly followedIds: ReturnType<typeof signal<readonly string[]>>;

  // 08 Paging Feed
  readonly feedSlides: ReturnType<typeof signal<readonly FeedSlide[]>>;
  readonly pagingIndex: ReturnType<typeof signal<number>>;
  readonly pagingMaxIndexSeen: ReturnType<typeof signal<number>>;
  readonly likedSlideIds: ReturnType<typeof signal<readonly number[]>>;
  readonly savedSlideIds: ReturnType<typeof signal<readonly number[]>>;
  readonly pagingCommentsOpen: ReturnType<typeof signal<boolean>>;
  readonly pagingCommentsToggleCount: ReturnType<typeof signal<number>>;

  // 09 Bento
  readonly bentoRange: ReturnType<typeof signal<"Live" | "1H" | "24H" | "7D">>;
  readonly bentoFocusedId: ReturnType<typeof signal<string | null>>;
  readonly bentoHighPerf: ReturnType<typeof signal<boolean>>;

  // 10 Form
  readonly formAirplane: ReturnType<typeof signal<boolean>>;
  readonly formWifi: ReturnType<typeof signal<boolean>>;
  readonly formHaptics: ReturnType<typeof signal<boolean>>;
  readonly formBrightness: ReturnType<typeof signal<number>>;
  readonly formRefreshHz: ReturnType<typeof signal<number>>;
  readonly formDiagExpanded: ReturnType<typeof signal<boolean>>;
  readonly formEndpoint: ReturnType<typeof signal<string>>;

  // 11 Card Stack
  readonly deckCards: ReturnType<typeof signal<readonly DeckCard[]>>;
  readonly deckIndex: ReturnType<typeof signal<number>>;
  readonly deckHistory: ReturnType<typeof signal<readonly { id: number; dir: "left" | "right" | "super" }[]>>;
  readonly deckCancelCount: ReturnType<typeof signal<number>>;
  readonly deckUndoCount: ReturnType<typeof signal<number>>;

  // 12 Stretchy Header
  readonly albumTracks: ReturnType<typeof signal<readonly AlbumTrack[]>>;
  readonly albumPlayingTrackId: ReturnType<typeof signal<number>>;
  readonly albumMinPaintY: ReturnType<typeof signal<number>>;
  readonly albumMaxPaintY: ReturnType<typeof signal<number>>;
  readonly albumSawRebound: ReturnType<typeof signal<boolean>>;

  // Benchmark diagnostics & lifecycle coordination
  readonly activeLoopCount: ReturnType<typeof signal<number>>;
  registerProbeScrollController(targetId: string, controller: ScrollController | null): void;
  getProbeScrollController(targetId: string): ScrollController | null;
  prepareNextJourney(): void;

  // Navigation & actions
  navigate(to: IosPageId): void;
  setStress(next: BenchStressLevel): void;
  insertNewMail(): MailItem;
  toggleFavoriteMedia(id: number): void;
  toggleInstallStory(id: number): void;
  toggleSubtask(id: number): void;
  toggleFollow(id: string): void;
  toggleLikeSlide(id: number): void;
  recordDeckSwipe(dir: "left" | "right" | "super"): void;
  undoDeckSwipe(): void;
  injectJsStall(ms: number): number;
  evaluateAssertion(name: JourneyAssertionName): { ok: boolean; detail: string };
}

export function createBenchStore(initial: {
  stress?: BenchStressLevel;
  theme?: BenchThemeMode;
  seed?: number;
  benchmarkMode?: boolean;
}): BenchStore {
  const initStress = initial.stress ?? "standard";
  const initSeed = initial.seed ?? 42;
  const initData = buildDatasets(initStress, initSeed);

  const stress = signal<BenchStressLevel>(initStress);
  const theme = signal<BenchThemeMode>(initial.theme ?? "light");
  const seed = signal<number>(initSeed);
  const currentPage = signal<IosPageId>("overview");
  const previousPage = signal<IosPageId>("overview");
  const overviewShowcase = signal<boolean>(!initial.benchmarkMode);
  const datasets = signal<AppDatasets>(initData);

  const mailStore = createListStore<MailItem>(initData.mails);
  const mailSearch = signal("");
  const mailFilter = signal<"all" | "unread" | "flagged" | "attachments">("all");
  const mailScrollY = signal(0);
  const mailInsertedCount = signal(0);
  const mailSwipedIds = signal<readonly number[]>([]);
  const mailSelectedId = signal<number | null>(initData.mails[0]?.id ?? null);

  const mediaItems = signal<readonly MediaItem[]>(initData.media);
  const favoriteMediaIds = signal<readonly number[]>([]);
  const gridCols = signal<2 | 3 | 4>(3);
  const gridCategory = signal<"All" | MediaItem["category"]>("All");
  const gridScrollY = signal(0);

  const stories = signal<readonly CarouselStory[]>(initData.stories);
  const carouselActiveIdx = signal(0);
  const installedStoryIds = signal<readonly number[]>([]);
  const carouselScrollX = signal(0);

  const tabActive = signal<"today" | "explore" | "library" | "search">("today");
  const tabSearch = signal("");
  const tabTodayScrollY = signal(0);

  const places = signal<readonly MapPlace[]>(initData.places);
  const sheetPlaceId = signal<string | null>(null);
  const sheetDetent = signal<"closed" | "medium" | "large">("closed");
  const sheetCommentsScrollY = signal(0);
  const sheetDismissCount = signal(0);

  const pushDepth = signal(1);
  const pushAnimating = signal(false);
  const pushCompletedSubtasks = signal<readonly number[]>([]);
  const pushCancelCount = signal(0);
  const pushCommitCount = signal(0);

  const stickyRows = signal<readonly StickyEntry[]>(initData.stickyRows);
  const stickyIndices = signal<readonly number[]>(initData.stickyIndices);
  const stickyFilter = signal<"all" | "gainers" | "followed">("all");
  const stickyActiveSection = signal(initData.stickyRows[0]?.section ?? "");
  const stickyMaxSectionSeen = signal(0);
  const followedIds = signal<readonly string[]>([]);

  const feedSlides = signal<readonly FeedSlide[]>(initData.feedSlides);
  const pagingIndex = signal(0);
  const pagingMaxIndexSeen = signal(0);
  const likedSlideIds = signal<readonly number[]>([]);
  const savedSlideIds = signal<readonly number[]>([]);
  const pagingCommentsOpen = signal(false);
  const pagingCommentsToggleCount = signal(0);

  const bentoRange = signal<"Live" | "1H" | "24H" | "7D">("Live");
  const bentoFocusedId = signal<string | null>(null);
  const bentoHighPerf = signal(true);

  const formAirplane = signal(false);
  const formWifi = signal(true);
  const formHaptics = signal(true);
  const formBrightness = signal(0.76);
  const formRefreshHz = signal(120);
  const formDiagExpanded = signal(false);
  const formEndpoint = signal("https://telemetry.impasto.dev/v2");

  const deckCards = signal<readonly DeckCard[]>(initData.deckCards);
  const deckIndex = signal(0);
  const deckHistory = signal<readonly { id: number; dir: "left" | "right" | "super" }[]>([]);
  const deckCancelCount = signal(0);
  const deckUndoCount = signal(0);

  const albumTracks = signal<readonly AlbumTrack[]>(initData.albumTracks);
  const albumPlayingTrackId = signal(1);
  const albumMinPaintY = signal(0);
  const albumMaxPaintY = signal(0);
  const albumSawRebound = signal(false);
  const activeLoopCount = signal(0);

  const probeControllers = new Map<string, ScrollController>();
  let gridTileWidth4 = 0;
  let gridTileWidth2 = 0;
  let nextMailId = initData.mails.length + 100;

  function registerProbeScrollController(
    targetId: string,
    controller: ScrollController | null,
  ): void {
    if (controller) {
      probeControllers.set(targetId, controller);
    } else {
      probeControllers.delete(targetId);
    }
  }

  function getProbeScrollController(targetId: string): ScrollController | null {
    return probeControllers.get(targetId) ?? null;
  }

  function prepareNextJourney(): void {
    mailSearch.set("");
    mailFilter.set("all");
    mailScrollY.set(0);
    mailSwipedIds.set([]);
    favoriteMediaIds.set([]);
    gridCols.set(3);
    gridCategory.set("All");
    gridScrollY.set(0);
    gridTileWidth4 = 0;
    gridTileWidth2 = 0;
    carouselActiveIdx.set(0);
    installedStoryIds.set([]);
    carouselScrollX.set(0);
    tabActive.set("today");
    tabSearch.set("");
    tabTodayScrollY.set(0);
    sheetPlaceId.set(null);
    sheetDetent.set("closed");
    sheetCommentsScrollY.set(0);
    sheetDismissCount.set(0);
    pushDepth.set(1);
    pushAnimating.set(false);
    pushCompletedSubtasks.set([]);
    pushCancelCount.set(0);
    pushCommitCount.set(0);
    stickyFilter.set("all");
    stickyMaxSectionSeen.set(0);
    followedIds.set([]);
    pagingIndex.set(0);
    pagingMaxIndexSeen.set(0);
    likedSlideIds.set([]);
    savedSlideIds.set([]);
    pagingCommentsOpen.set(false);
    pagingCommentsToggleCount.set(0);
    bentoRange.set("Live");
    bentoFocusedId.set(null);
    formAirplane.set(false);
    formDiagExpanded.set(false);
    theme.set("light");
    deckIndex.set(0);
    deckHistory.set([]);
    deckCancelCount.set(0);
    deckUndoCount.set(0);
    albumPlayingTrackId.set(1);
    albumMinPaintY.set(0);
    albumMaxPaintY.set(0);
    albumSawRebound.set(false);
  }

  function navigate(to: IosPageId): void {
    const from = currentPage();
    if (from === to) return;
    previousPage.set(from);
    currentPage.set(to);
    console.log(
      `@@jank page ${JSON.stringify({ page: to, from, mono_ms: Number(performance.now().toFixed(3)) })}`,
    );
  }

  function setStress(next: BenchStressLevel): void {
    if (stress() === next) return;
    stress.set(next);
    const rebuilt = buildDatasets(next, seed());
    datasets.set(rebuilt);
    mailStore.reset(rebuilt.mails);
    mediaItems.set(rebuilt.media);
    stories.set(rebuilt.stories);
    places.set(rebuilt.places);
    stickyRows.set(rebuilt.stickyRows);
    stickyIndices.set(rebuilt.stickyIndices);
    feedSlides.set(rebuilt.feedSlides);
    deckCards.set(rebuilt.deckCards);
    albumTracks.set(rebuilt.albumTracks);
    nextMailId = rebuilt.mails.length + 100;
  }

  function insertNewMail(): MailItem {
    const id = nextMailId++;
    const item: MailItem = {
      id,
      sender: "Release Bot",
      initials: "RB",
      subject: `Live Build #${id} · Off-Thread Compositor Report`,
      preview: "Inserted live during active scroll to verify ListStore FLIP & recycling pool stability.",
      time: "Now",
      unread: true,
      pinned: false,
      flagged: true,
      hasAttachment: true,
      linkedMediaId: 1,
      tag: "Release",
      avatarColor: "#007aff",
    };
    mailStore.insert(0, item);
    mailInsertedCount.update((c) => c + 1);
    return item;
  }

  function toggleFavoriteMedia(id: number): void {
    favoriteMediaIds.update((list) =>
      list.includes(id) ? list.filter((x) => x !== id) : [...list, id],
    );
  }

  function toggleInstallStory(id: number): void {
    installedStoryIds.update((list) =>
      list.includes(id) ? list.filter((x) => x !== id) : [...list, id],
    );
  }

  function toggleSubtask(id: number): void {
    pushCompletedSubtasks.update((list) =>
      list.includes(id) ? list.filter((x) => x !== id) : [...list, id],
    );
  }

  function toggleFollow(id: string): void {
    followedIds.update((list) =>
      list.includes(id) ? list.filter((x) => x !== id) : [...list, id],
    );
  }

  function toggleLikeSlide(id: number): void {
    likedSlideIds.update((list) =>
      list.includes(id) ? list.filter((x) => x !== id) : [...list, id],
    );
  }

  function recordDeckSwipe(dir: "left" | "right" | "super"): void {
    const cards = deckCards();
    const cur = cards[deckIndex() % cards.length];
    if (!cur) return;
    deckHistory.update((h) => [...h, { id: cur.id, dir }]);
    deckIndex.update((i) => i + 1);
  }

  function undoDeckSwipe(): void {
    const hist = deckHistory();
    if (hist.length === 0) return;
    deckHistory.set(hist.slice(0, -1));
    deckIndex.update((i) => Math.max(0, i - 1));
    deckUndoCount.update((c) => c + 1);
  }

  function injectJsStall(ms: number): number {
    const start = Date.now();
    const deadline = start + ms;
    while (Date.now() < deadline) {
      // Intentional synchronous JS spin to test off-thread compositor isolation.
    }
    return Date.now() - start;
  }

  function evaluateAssertion(name: JourneyAssertionName): { ok: boolean; detail: string } {
    switch (name) {
      case "overview-mounted":
        return { ok: currentPage() === "overview", detail: `page=${currentPage()}` };
      case "inbox-opened":
        return { ok: currentPage() === "list", detail: `page=${currentPage()}` };
      case "inbox-filtered":
        return {
          ok: mailSearch().toLowerCase().includes("design"),
          detail: `mailSearch=${JSON.stringify(mailSearch())}`,
        };
      case "inbox-scrolled":
        return {
          ok: mailScrollY() > 40,
          detail: `scrollY=${mailScrollY().toFixed(1)}`,
        };
      case "inbox-mutated":
        return {
          ok: mailScrollY() > 40 && mailInsertedCount() > 0,
          detail: `scrollY=${mailScrollY().toFixed(1)}, inserted=${mailInsertedCount()}`,
        };
      case "inbox-row-swiped":
        return {
          ok: mailSwipedIds().length > 0,
          detail: `swiped=${mailSwipedIds().length}`,
        };
      case "grid-opened-from-mail":
        return { ok: currentPage() === "grid", detail: `page=${currentPage()}` };
      case "grid-favorited":
        return {
          ok: favoriteMediaIds().length > 0,
          detail: `favs=${favoriteMediaIds().length}`,
        };
      case "grid-cols-4": {
        const rect = getTargetRect("grid-tile-0");
        const w = rect?.width ?? 0;
        if (gridCols() === 4 && w > 0) gridTileWidth4 = w;
        return {
          ok: gridCols() === 4 && w > 0,
          detail: `cols=${gridCols()}, tileW=${w.toFixed(1)}`,
        };
      }
      case "grid-cols-2": {
        const rect = getTargetRect("grid-tile-0");
        const w = rect?.width ?? 0;
        if (gridCols() === 2 && w > 0) gridTileWidth2 = w;
        return {
          ok: gridCols() === 2 && gridTileWidth4 > 0 && w > gridTileWidth4 * 1.4,
          detail: `cols=${gridCols()}, tileW=${w.toFixed(1)}, w4=${gridTileWidth4.toFixed(1)}`,
        };
      }
      case "grid-cols-3": {
        const rect = getTargetRect("grid-tile-0");
        const w = rect?.width ?? 0;
        return {
          ok:
            gridCols() === 3 &&
            gridTileWidth4 > 0 &&
            gridTileWidth2 > 0 &&
            w > gridTileWidth4 * 1.15 &&
            w < gridTileWidth2 * 0.85,
          detail: `cols=${gridCols()}, tileW=${w.toFixed(1)}, w4=${gridTileWidth4.toFixed(1)}, w2=${gridTileWidth2.toFixed(1)}`,
        };
      }
      case "grid-scrolled":
        return {
          ok: favoriteMediaIds().length > 0 && gridScrollY() > 20,
          detail: `favs=${favoriteMediaIds().length}, gridScrollY=${gridScrollY().toFixed(1)}`,
        };
      case "inbox-revisited-with-anchor":
        return {
          ok: currentPage() === "list" && favoriteMediaIds().length > 0,
          detail: `page=${currentPage()}, mailScrollY=${mailScrollY().toFixed(1)}, favs=${favoriteMediaIds().length}`,
        };
      case "carousel-opened":
        return { ok: currentPage() === "carousel", detail: `page=${currentPage()}` };
      case "carousel-swiped":
        return {
          ok: carouselActiveIdx() >= 2 && carouselScrollX() > 200,
          detail: `scrollX=${carouselScrollX().toFixed(1)}, idx=${carouselActiveIdx()}`,
        };
      case "carousel-installed": {
        const list = stories();
        const activeStory = list[carouselActiveIdx() % Math.max(1, list.length)];
        const ok = activeStory !== undefined && installedStoryIds().includes(activeStory.id);
        return {
          ok,
          detail: `idx=${carouselActiveIdx()}, activeId=${activeStory?.id ?? -1}, installed=${JSON.stringify(installedStoryIds())}`,
        };
      }
      case "tabbar-opened":
        return { ok: currentPage() === "tab-bar", detail: `page=${currentPage()}` };
      case "tabbar-scrolled-today":
        return {
          ok: currentPage() === "tab-bar" && tabActive() === "today" && tabTodayScrollY() > 20,
          detail: `tab=${tabActive()}, todayScrollY=${tabTodayScrollY().toFixed(1)}`,
        };
      case "tabbar-explore-active":
        return {
          ok: currentPage() === "tab-bar" && tabActive() === "explore",
          detail: `tab=${tabActive()}`,
        };
      case "tabbar-library-has-favorite":
        return {
          ok: tabActive() === "library" && favoriteMediaIds().length > 0,
          detail: `tab=${tabActive()}, favs=${favoriteMediaIds().length}`,
        };
      case "tabbar-search-active":
        return {
          ok: currentPage() === "tab-bar" && tabActive() === "search",
          detail: `tab=${tabActive()}`,
        };
      case "tabbar-search-filtered":
        return {
          ok: tabSearch().toLowerCase().includes("aurora"),
          detail: `tabSearch=${JSON.stringify(tabSearch())}`,
        };
      case "tabbar-today-anchor-preserved":
        return {
          ok: tabActive() === "today" && tabTodayScrollY() > 20,
          detail: `tab=${tabActive()}, todayScrollY=${tabTodayScrollY().toFixed(1)}`,
        };
      case "sheet-opened-from-today":
        return { ok: currentPage() === "sheet", detail: `page=${currentPage()}` };
      case "sheet-medium":
        return {
          ok: sheetDetent() === "medium",
          detail: `detent=${sheetDetent()}`,
        };
      case "sheet-large":
        return {
          ok: sheetDetent() === "large",
          detail: `detent=${sheetDetent()}`,
        };
      case "sheet-scrolled":
        return {
          ok: sheetDetent() === "large" && sheetCommentsScrollY() >= 80,
          detail: `detent=${sheetDetent()}, commentsScrollY=${sheetCommentsScrollY().toFixed(1)}`,
        };
      case "sheet-dismissed-cleanly":
        return {
          ok: sheetDetent() === "closed" && sheetDismissCount() > 0,
          detail: `detent=${sheetDetent()}, dismissCount=${sheetDismissCount()}`,
        };
      case "push-opened":
        return { ok: currentPage() === "push", detail: `page=${currentPage()}, depth=${pushDepth()}` };
      case "push-depth-2":
        return {
          ok: currentPage() === "push" && pushDepth() === 2 && !pushAnimating(),
          detail: `depth=${pushDepth()}, animating=${pushAnimating()}`,
        };
      case "push-depth-3":
        return {
          ok: currentPage() === "push" && pushDepth() === 3 && !pushAnimating(),
          detail: `depth=${pushDepth()}, animating=${pushAnimating()}`,
        };
      case "push-depth-3-subtask":
        return {
          ok: currentPage() === "push" && pushDepth() === 3 && !pushAnimating() && pushCompletedSubtasks().length > 0,
          detail: `depth=${pushDepth()}, subtasks=${pushCompletedSubtasks().length}`,
        };
      case "push-depth-4-and-subtask":
        return {
          ok: pushDepth() === 4 && !pushAnimating() && pushCompletedSubtasks().length > 0,
          detail: `depth=${pushDepth()}, animating=${pushAnimating()}, subtasks=${pushCompletedSubtasks().length}`,
        };
      case "push-cancel-preserves-depth":
        return {
          ok: pushDepth() === 4 && pushCancelCount() > 0,
          detail: `depth=${pushDepth()}, cancels=${pushCancelCount()}`,
        };
      case "push-commit-pops-one":
        return {
          ok: pushDepth() === 3 && pushCommitCount() > 0,
          detail: `depth=${pushDepth()}, commits=${pushCommitCount()}`,
        };
      case "sticky-opened":
        return { ok: currentPage() === "sticky-header", detail: `page=${currentPage()}` };
      case "sticky-scrolled-momentum":
        return {
          ok: stickyMaxSectionSeen() >= 2,
          detail: `maxSection=${stickyMaxSectionSeen()}, active=${stickyActiveSection()}`,
        };
      case "sticky-crossed-20-sections":
        return {
          ok: stickyMaxSectionSeen() >= 19,
          detail: `maxSection=${stickyMaxSectionSeen()}, active=${stickyActiveSection()}`,
        };
      case "sticky-filtered-and-followed":
        return {
          ok: followedIds().length > 0,
          detail: `followed=${followedIds().length}`,
        };
      case "paging-opened":
        return { ok: currentPage() === "paging-feed", detail: `page=${currentPage()}` };
      case "paging-swiped-8":
        return {
          ok: pagingMaxIndexSeen() >= 8,
          detail: `maxIdx=${pagingMaxIndexSeen()}, cur=${pagingIndex()}`,
        };
      case "paging-liked": {
        const slides = feedSlides();
        const activeSlide =
          slides[Math.min(slides.length - 1, Math.max(0, pagingIndex()))] ?? slides[0];
        const ok = activeSlide !== undefined && likedSlideIds().includes(activeSlide.id);
        return {
          ok,
          detail: `cur=${pagingIndex()}, activeId=${activeSlide?.id ?? -1}, likes=${JSON.stringify(likedSlideIds())}`,
        };
      }
      case "paging-comments-opened":
        return {
          ok: pagingCommentsOpen() === true && pagingCommentsToggleCount() >= 1,
          detail: `open=${pagingCommentsOpen()}, toggles=${pagingCommentsToggleCount()}`,
        };
      case "paging-comments-closed":
        return {
          ok: pagingCommentsOpen() === false && pagingCommentsToggleCount() >= 2,
          detail: `open=${pagingCommentsOpen()}, toggles=${pagingCommentsToggleCount()}`,
        };
      case "bento-opened":
        return { ok: currentPage() === "bento", detail: `page=${currentPage()}` };
      case "bento-range-24h":
        return {
          ok: bentoRange() === "24H",
          detail: `range=${bentoRange()}`,
        };
      case "bento-focused-hero":
        return {
          ok: bentoRange() === "24H" && bentoFocusedId() === "hero",
          detail: `range=${bentoRange()}, focus=${bentoFocusedId()}`,
        };
      case "form-opened":
        return { ok: currentPage() === "form", detail: `page=${currentPage()}` };
      case "form-airplane-on":
        return {
          ok: formAirplane() === true,
          detail: `airplane=${formAirplane()}`,
        };
      case "form-dark-theme":
        return {
          ok: formAirplane() === true && theme() === "dark",
          detail: `airplane=${formAirplane()}, theme=${theme()}`,
        };
      case "form-diag-expanded":
        return {
          ok: formAirplane() === true && theme() === "dark" && formDiagExpanded() === true,
          detail: `airplane=${formAirplane()}, theme=${theme()}, diag=${formDiagExpanded()}`,
        };
      case "bento-reflects-form-settings":
        return {
          ok: currentPage() === "bento" && theme() === "dark" && formAirplane() === true,
          detail: `page=${currentPage()}, theme=${theme()}, airplane=${formAirplane()}`,
        };
      case "card-stack-opened":
        return { ok: currentPage() === "card-stack", detail: `page=${currentPage()}` };
      case "card-stack-cancelled":
        return {
          ok: deckCancelCount() >= 1 && deckIndex() === 0,
          detail: `cancels=${deckCancelCount()}, idx=${deckIndex()}`,
        };
      case "card-stack-threw-1":
        return {
          ok: deckHistory().length >= 1,
          detail: `swipes=${deckHistory().length}, idx=${deckIndex()}`,
        };
      case "card-stack-threw-2":
        return {
          ok: deckHistory().length >= 2,
          detail: `swipes=${deckHistory().length}, idx=${deckIndex()}`,
        };
      case "card-stack-undo-order":
        return {
          ok: deckUndoCount() >= 1 && deckHistory().length === 1 && deckIndex() === 1,
          detail: `undoCount=${deckUndoCount()}, swipes=${deckHistory().length}, idx=${deckIndex()}`,
        };
      case "stretchy-opened":
        return { ok: currentPage() === "stretchy-header", detail: `page=${currentPage()}` };
      case "stretchy-rebound":
        return {
          ok: albumMinPaintY() <= -40 && albumSawRebound(),
          detail: `minPaintY=${albumMinPaintY().toFixed(1)}, rebound=${albumSawRebound()}`,
        };
      case "stretchy-collapsed":
        return {
          ok: albumMaxPaintY() >= 120,
          detail: `maxPaintY=${albumMaxPaintY().toFixed(1)}`,
        };
      case "stretchy-track-playing":
        return {
          ok: albumPlayingTrackId() === 2,
          detail: `playingTrack=${albumPlayingTrackId()}`,
        };
      case "revisit-library-inbox-grid-consistent":
        return {
          ok:
            currentPage() === "tab-bar" &&
            tabActive() === "library" &&
            favoriteMediaIds().length > 0 &&
            albumPlayingTrackId() === 2,
          detail: `page=${currentPage()}, tab=${tabActive()}, favs=${favoriteMediaIds().length}, track=${albumPlayingTrackId()}`,
        };
      case "overview-checkpoint-clean": {
        const expected = datasetCountsFor(stress());
        const ok =
          currentPage() === "overview" &&
          activeLoopCount() === 0 &&
          mailStore.length >= expected.mailCount;
        return {
          ok,
          detail: `page=${currentPage()}, activeLoops=${activeLoopCount()}, mails=${mailStore.length}/${expected.mailCount}`,
        };
      }
    }
  }

  return {
    stress,
    theme,
    seed,
    currentPage,
    previousPage,
    overviewShowcase,
    datasets,
    mailStore,
    mailSearch,
    mailFilter,
    mailScrollY,
    mailInsertedCount,
    mailSwipedIds,
    mailSelectedId,
    mediaItems,
    favoriteMediaIds,
    gridCols,
    gridCategory,
    gridScrollY,
    stories,
    carouselActiveIdx,
    installedStoryIds,
    carouselScrollX,
    tabActive,
    tabSearch,
    tabTodayScrollY,
    places,
    sheetPlaceId,
    sheetDetent,
    sheetCommentsScrollY,
    sheetDismissCount,
    pushDepth,
    pushAnimating,
    pushCompletedSubtasks,
    pushCancelCount,
    pushCommitCount,
    stickyRows,
    stickyIndices,
    stickyFilter,
    stickyActiveSection,
    stickyMaxSectionSeen,
    followedIds,
    feedSlides,
    pagingIndex,
    pagingMaxIndexSeen,
    likedSlideIds,
    savedSlideIds,
    pagingCommentsOpen,
    pagingCommentsToggleCount,
    bentoRange,
    bentoFocusedId,
    bentoHighPerf,
    formAirplane,
    formWifi,
    formHaptics,
    formBrightness,
    formRefreshHz,
    formDiagExpanded,
    formEndpoint,
    deckCards,
    deckIndex,
    deckHistory,
    deckCancelCount,
    deckUndoCount,
    albumTracks,
    albumPlayingTrackId,
    albumMinPaintY,
    albumMaxPaintY,
    albumSawRebound,
    activeLoopCount,
    registerProbeScrollController,
    getProbeScrollController,
    prepareNextJourney,
    navigate,
    setStress,
    insertNewMail,
    toggleFavoriteMedia,
    toggleInstallStory,
    toggleSubtask,
    toggleFollow,
    toggleLikeSlide,
    recordDeckSwipe,
    undoDeckSwipe,
    injectJsStall,
    evaluateAssertion,
  };
}
