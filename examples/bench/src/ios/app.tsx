import { cleanup, effect, Scroll, signal, Text, untracked, View, type Child } from "impasto";
import { GlisseProvider } from "@impasto/glisse";
import { parseBenchmarkUrl, startHostJourneyCoordinator } from "./driver";
import { registerTarget } from "./gestures";
import { PhoneFrameTile } from "./phone-frame";
import { IOS_SCENES, SCENE_ROWS } from "./registry";
import { BentoScene } from "./scenes/bento";
import { CardStackScene } from "./scenes/card-stack";
import { CarouselScene } from "./scenes/carousel";
import { FormScene } from "./scenes/form";
import { GridScene } from "./scenes/grid";
import { ListScene } from "./scenes/list";
import { PagingFeedScene } from "./scenes/paging-feed";
import { PushScene } from "./scenes/push";
import { SheetScene } from "./scenes/sheet";
import { StickyHeaderScene } from "./scenes/sticky-header";
import { StretchyHeaderScene } from "./scenes/stretchy-header";
import { TabBarScene } from "./scenes/tab-bar";
import { createBenchStore, type BenchStore } from "./store";
import { paletteFor } from "./theme";
import type { BenchStressLevel, BenchThemeMode } from "./types";
import { ActionPill } from "./widgets";

export interface BenchAppProps {
  /** Optional launch URL (e.g. `impasto://bench/run?...`) for formal whole-app benchmark mode. */
  launchUrl?: string | null;
  /** Optional externally constructed store (used by headless tests to inspect assertions directly). */
  store?: BenchStore;
  initialStress?: BenchStressLevel;
  initialTheme?: BenchThemeMode;
}

export function BenchApp(props: BenchAppProps): Child {
  const { runConfig, store } = untracked(() => {
    const cfg = parseBenchmarkUrl(props.launchUrl);
    const st =
      props.store ??
      createBenchStore({
        stress: cfg.benchmarkMode ? cfg.stress : (props.initialStress ?? "standard"),
        theme: props.initialTheme ?? "light",
        seed: cfg.seed,
        benchmarkMode: cfg.benchmarkMode,
      });
    return { runConfig: cfg, store: st };
  });

  const pal = () => paletteFor(store.theme());
  const showcaseIdx = signal(0);

  // Showcase cycle timer ONLY runs while Overview is visible & showcase toggle is enabled;
  // stops immediately upon navigating away from Overview so zero preview timers leak in background!
  effect(() => {
    const onOverview = store.currentPage() === "overview";
    const enabled = store.overviewShowcase();
    if (!onOverview || !enabled) return;
    const handle = setInterval(() => {
      showcaseIdx.update((i) => (i + 1) % IOS_SCENES.length);
    }, 1250);
    cleanup(() => clearInterval(handle));
  });

  if (runConfig.benchmarkMode) {
    const stopCoordinator = startHostJourneyCoordinator(store, runConfig);
    cleanup(() => stopCoordinator());
  }

  return (
    <GlisseProvider theme={store.theme()}>
      <View style={{ flex: 1, backgroundColor: pal().bg }}>
        {/* Unified App Shell Top Chrome */}
        <View
          style={{
            paddingHorizontal: 14,
            paddingVertical: 9,
            flexDirection: "row",
            alignItems: "center",
            justifyContent: "space-between",
            backgroundColor: pal().surface,
            borderBottomWidth: 0.5,
            borderColor: pal().border,
            gap: 8,
          }}
        >
          <View style={{ flexDirection: "row", alignItems: "center", gap: 8 }}>
            <ActionPill
              testID="shell-overview-btn"
              label={store.currentPage() === "overview" ? "12 iOS Layouts" : "‹ Overview"}
              accent={pal().accent}
              palette={pal()}
              filled={store.currentPage() !== "overview"}
              onPress={() => store.navigate("overview")}
            />
            <Text style={{ fontSize: 13, fontWeight: "700", color: pal().ink }}>
              Impasto Benchmark — 12 iOS Layouts & Motion
            </Text>
          </View>

          <View style={{ flexDirection: "row", alignItems: "center", gap: 6 }}>
            <ActionPill
              testID="shell-stress-btn"
              label={store.stress() === "heavy" ? "Stress: Heavy" : "Stress: Standard"}
              accent={pal().purple}
              palette={pal()}
              filled={store.stress() === "heavy"}
              onPress={() => store.setStress(store.stress() === "heavy" ? "standard" : "heavy")}
            />
            <ActionPill
              testID="shell-theme-btn"
              label={store.theme() === "dark" ? "Dark" : "Light"}
              palette={pal()}
              onPress={() => store.theme.update((t) => (t === "dark" ? "light" : "dark"))}
            />
            <ActionPill
              testID="shell-stall-btn"
              label="Stall 80ms"
              accent={pal().orange}
              palette={pal()}
              onPress={() => {
                store.injectJsStall(80);
              }}
            />
          </View>
        </View>

        {/* Main Viewport: either 3x4 Overview Matrix or the active full business page */}
        <View style={{ flex: 1, minHeight: 0 }}>
          <If when={store.currentPage() === "overview"}>
            <Scroll style={{ flex: 1, padding: 14 }}>
              <View
                ref={(n) => registerTarget("overview-grid", n)}
                testID="overview-grid"
                style={{ gap: 10, maxWidth: 960, alignSelf: "center", width: "100%", paddingBottom: 20 }}
              >
                <View style={{ alignItems: "center", gap: 2, paddingVertical: 4 }}>
                  <Text style={{ fontSize: 11, fontWeight: "700", color: pal().inkMuted, letterSpacing: 1.4 }}>
                    UNIFIED APP BENCHMARK · 12 CONNECTED REAL-WORLD WORKLOADS
                  </Text>
                  <Text style={{ fontSize: 22, fontWeight: "800", color: pal().ink }}>
                    Types of iOS Layouts
                  </Text>
                </View>

                <Each of={SCENE_ROWS}>
                  {(row, rowIdx) => (
                    <View style={{ flexDirection: "row", gap: 10 }}>
                      <Each of={row()}>
                        {(scene, colIdx) => {
                          const flatIdx = () => rowIdx() * 3 + colIdx();
                          return (
                            <PhoneFrameTile
                              meta={{
                                id: scene().id,
                                order: scene().order,
                                title: scene().title,
                                swiftUiApi: scene().swiftUiApi,
                                appArchetype: scene().appArchetype,
                                impastoApis: [],
                                accent: scene().accent,
                                stressFocus: scene().appArchetype,
                                Component: () => null,
                                MiniPreview: scene().MiniPreview,
                              }}
                              active={store.overviewShowcase() && showcaseIdx() === flatIdx()}
                              palette={pal()}
                              onSelect={() => store.navigate(scene().id)}
                            />
                          );
                        }}
                      </Each>
                    </View>
                  )}
                </Each>
              </View>
            </Scroll>
          </If>

          <If when={store.currentPage() === "list"}>
            <ListScene store={store} />
          </If>
          <If when={store.currentPage() === "grid"}>
            <GridScene store={store} />
          </If>
          <If when={store.currentPage() === "carousel"}>
            <CarouselScene store={store} />
          </If>
          <If when={store.currentPage() === "tab-bar"}>
            <TabBarScene store={store} />
          </If>
          <If when={store.currentPage() === "sheet"}>
            <SheetScene store={store} />
          </If>
          <If when={store.currentPage() === "push"}>
            <PushScene store={store} />
          </If>
          <If when={store.currentPage() === "sticky-header"}>
            <StickyHeaderScene store={store} />
          </If>
          <If when={store.currentPage() === "paging-feed"}>
            <PagingFeedScene store={store} />
          </If>
          <If when={store.currentPage() === "bento"}>
            <BentoScene store={store} />
          </If>
          <If when={store.currentPage() === "form"}>
            <FormScene store={store} />
          </If>
          <If when={store.currentPage() === "card-stack"}>
            <CardStackScene store={store} />
          </If>
          <If when={store.currentPage() === "stretchy-header"}>
            <StretchyHeaderScene store={store} />
          </If>
        </View>
      </View>
    </GlisseProvider>
  );
}
