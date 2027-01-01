import {
  cleanup,
  computed,
  createScrollController,
  effect,
  List,
  Scroll,
  Text,
  untracked,
  View,
  type Child,
} from "impasto";
import { bindMotion, motionValue, play, spring, timing } from "impasto/motion";
import { InsetCard, SearchField, TabBar, type TabBarItem } from "@impasto/glisse";
import { registerTarget } from "../gestures";
import type { BenchStore } from "../store";
import { paletteFor } from "../theme";
import { ActionPill, ArtworkCanvas, StatusTag } from "../widgets";

const TAB_ITEMS: readonly TabBarItem[] = [
  { value: "today", label: "Today" },
  { value: "explore", label: "Explore" },
  { value: "library", label: "Library" },
  { value: "search", label: "Search" },
];

export function TabBarScene(props: { store: BenchStore }): Child {
  const pal = () => paletteFor(props.store.theme());
  const todayController = createScrollController();
  const contentOpacity = motionValue(1);
  const contentY = motionValue(0);

  effect(() => {
    const tab = props.store.tabActive();
    contentOpacity.set(0.45);
    contentY.set(10);
    play(timing(contentOpacity, 1, { duration: 150, easing: "easeOut" }));
    play(spring(contentY, 0, { stiffness: 360, damping: 28 }));
    if (tab === "today") {
      const saved = untracked(() => props.store.tabTodayScrollY());
      if (saved > 1) {
        queueMicrotask(() => todayController.scrollTo(0, saved, false));
      }
    }
  });

  const unsubTodayPhase = todayController.onPhaseChange((phase) => {
    if (phase === "idle") {
      const y = todayController.offset().y;
      if (y > 0) props.store.tabTodayScrollY.set(y);
    }
  });

  cleanup(() => {
    unsubTodayPhase();
    contentOpacity.dispose();
    contentY.dispose();
  });

  const favMedia = computed(() => {
    const ids = props.store.favoriteMediaIds();
    return props.store.mediaItems().filter((m) => ids.includes(m.id));
  });

  const searchResults = computed(() => {
    const q = props.store.tabSearch().trim().toLowerCase();
    const stories = props.store.stories();
    if (!q) return stories.slice(0, 8);
    return stories.filter(
      (s) =>
        s.title.toLowerCase().includes(q) ||
        s.appName.toLowerCase().includes(q) ||
        s.eyebrow.toLowerCase().includes(q),
    );
  });

  const playingTrack = () =>
    props.store.albumTracks().find((t) => t.id === props.store.albumPlayingTrackId()) ??
    props.store.albumTracks()[0]!;

  return (
    <View style={{ flex: 1, backgroundColor: pal().bg, position: "relative" }}>
      {/* Top context bar + explicit semantic tab pills (ensuring deterministic tap targeting alongside Liquid Glass TabBar) */}
      <View
        style={{
          paddingHorizontal: 14,
          paddingVertical: 10,
          gap: 8,
          backgroundColor: pal().surface,
          borderBottomWidth: 0.5,
          borderColor: pal().border,
        }}
      >
        <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between" }}>
          <View>
            <Text style={{ fontSize: 18, fontWeight: "700", color: pal().ink }}>
              {props.store.tabActive() === "today"
                ? "Today"
                : props.store.tabActive() === "explore"
                  ? "Explore"
                  : props.store.tabActive() === "library"
                    ? "Library"
                    : "Search"}
            </Text>
            <Text style={{ fontSize: 11, color: pal().inkMuted }}>
              {`Favorites: ${props.store.favoriteMediaIds().length} · Track: ${playingTrack().title}`}
            </Text>
          </View>
          <ActionPill
            testID="tabbar-open-sheet-btn"
            label="Explore Map Sheet →"
            accent={pal().orange}
            palette={pal()}
            filled
            onPress={() => props.store.navigate("sheet")}
          />
        </View>
        <View style={{ flexDirection: "row", gap: 6 }}>
          <Each of={TAB_ITEMS}>
            {(tab) => (
              <ActionPill
                testID={`tabbar-tab-${tab().value}`}
                label={String(tab().label)}
                accent={pal().teal}
                palette={pal()}
                filled={props.store.tabActive() === tab().value}
                onPress={() => props.store.tabActive.set(tab().value as "today" | "explore" | "library" | "search")}
              />
            )}
          </Each>
        </View>
      </View>

      {/* Active tab content container passing underneath the floating Liquid Glass TabBar */}
      <View
        ref={(n) => {
          if (n) bindMotion(n, { opacity: contentOpacity, translateY: contentY });
        }}
        style={{ flex: 1, minHeight: 0 }}
      >
        <If when={props.store.tabActive() === "today"}>
          <View
            ref={(n) => registerTarget("tabbar-today-scroll", n)}
            testID="tabbar-today-scroll"
            style={{ flex: 1, minHeight: 0 }}
          >
            <List
              items={props.store.stories()}
              key={(s) => s.id}
              controller={todayController}
              estimatedItemHeight={196}
              onRangeChange={() => {
                const y = todayController.offset().y;
                if (y > 0) props.store.tabTodayScrollY.set(y);
              }}
              footer={<View style={{ height: 84 }} />}
              style={{ flex: 1, paddingHorizontal: 14, paddingTop: 12 }}
              renderItem={(story) => (
                <View style={{ marginBottom: 12 }}>
                  <View
                    style={{
                      borderRadius: 18,
                      cornerSmoothing: true,
                      overflow: "hidden",
                      backgroundColor: pal().card,
                      borderWidth: 0.5,
                      borderColor: pal().border,
                    }}
                  >
                    <ArtworkCanvas
                      seed={story().id * 5}
                      palette={story().palette}
                      width={760}
                      height={120}
                    />
                    <View style={{ padding: 12, gap: 4 }}>
                      <Text style={{ fontSize: 10, fontWeight: "700", color: pal().accent }}>
                        {story().eyebrow}
                      </Text>
                      <Text style={{ fontSize: 15, fontWeight: "700", color: pal().ink }}>
                        {story().title}
                      </Text>
                      <Text style={{ fontSize: 12, color: pal().inkSecondary }}>
                        {story().subtitle}
                      </Text>
                    </View>
                  </View>
                </View>
              )}
            />
          </View>
        </If>

        <If when={props.store.tabActive() === "explore"}>
          <Scroll style={{ flex: 1, padding: 14 }}>
            <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 10, paddingBottom: 88 }}>
              <Each of={props.store.mediaItems().slice(0, 12)}>
                {(item) => (
                  <View
                    style={{
                      width: 170,
                      borderRadius: 14,
                      overflow: "hidden",
                      backgroundColor: pal().card,
                      borderWidth: 0.5,
                      borderColor: pal().border,
                    }}
                  >
                    <ArtworkCanvas seed={item().id} palette={item().palette} width={170} height={86} />
                    <View style={{ padding: 8, gap: 2 }}>
                      <Text style={{ fontSize: 12, fontWeight: "700", color: pal().ink }}>
                        {item().title}
                      </Text>
                      <Text style={{ fontSize: 10, color: pal().inkMuted }}>{item().category}</Text>
                    </View>
                  </View>
                )}
              </Each>
            </View>
          </Scroll>
        </If>

        <If when={props.store.tabActive() === "library"}>
          <Scroll style={{ flex: 1, padding: 14 }}>
            <View style={{ gap: 12, paddingBottom: 88 }}>
              <InsetCard style={{ padding: 14, gap: 6 }}>
                <View style={{ flexDirection: "row", justifyContent: "space-between", alignItems: "center" }}>
                  <Text style={{ fontSize: 15, fontWeight: "700", color: pal().ink }}>
                    Now Playing (Shared Album State)
                  </Text>
                  <StatusTag label={`Track #${playingTrack().number}`} color={pal().accent} />
                </View>
                <Text style={{ fontSize: 13, fontWeight: "600", color: pal().inkSecondary }}>
                  {`${playingTrack().title} — ${playingTrack().artist}`}
                </Text>
              </InsetCard>

              <InsetCard style={{ padding: 14, gap: 8 }}>
                <Text style={{ fontSize: 15, fontWeight: "700", color: pal().ink }}>
                  {`Saved Media (${favMedia().length})`}
                </Text>
                <If
                  when={favMedia().length > 0}
                  else={
                    <Text style={{ fontSize: 12, color: pal().inkMuted }}>
                      Favorite items in Media Library to see them appear live here.
                    </Text>
                  }
                >
                  <Each of={favMedia()}>
                    {(m) => (
                      <View
                        style={{
                          flexDirection: "row",
                          alignItems: "center",
                          justifyContent: "space-between",
                          paddingVertical: 6,
                          borderBottomWidth: 0.5,
                          borderColor: pal().border,
                        }}
                      >
                        <Text style={{ fontSize: 13, fontWeight: "600", color: pal().ink }}>
                          {m().title}
                        </Text>
                        <StatusTag label={m().category} color={pal().pink} />
                      </View>
                    )}
                  </Each>
                </If>
              </InsetCard>
            </View>
          </Scroll>
        </If>

        <If when={props.store.tabActive() === "search"}>
          <View style={{ flex: 1, padding: 14, gap: 10 }}>
            <View testID="tabbar-search-input">
              <SearchField
                inputRef={(n) => registerTarget("tabbar-search-input", n)}
                value={props.store.tabSearch()}
                placeholder="Search Aurora, Shaders, Fluid..."
                onValueChange={(t) => props.store.tabSearch.set(t)}
              />
            </View>
            <Scroll style={{ flex: 1 }}>
              <View style={{ gap: 8, paddingBottom: 88 }}>
                <Each of={searchResults()}>
                  {(story) => (
                    <InsetCard style={{ padding: 12, gap: 3 }}>
                      <Text style={{ fontSize: 14, fontWeight: "700", color: pal().ink }}>
                        {story().title}
                      </Text>
                      <Text style={{ fontSize: 12, color: pal().inkMuted }}>{story().appName}</Text>
                    </InsetCard>
                  )}
                </Each>
              </View>
            </Scroll>
          </View>
        </If>
      </View>

      {/* Floating iOS 26 Liquid Glass TabBar overlapping scrolled content */}
      <View
        pointerEvents="box-none"
        style={{
          position: "absolute",
          left: 16,
          right: 16,
          bottom: 12,
          alignItems: "center",
        }}
      >
        <TabBar
          items={TAB_ITEMS}
          value={props.store.tabActive()}
          onValueChange={(v) =>
            props.store.tabActive.set(v as "today" | "explore" | "library" | "search")
          }
        />
      </View>
    </View>
  );
}

export function TabBarMiniPreview(props: { active: boolean }): Child {
  const pill = motionValue(0);
  let handle: { stop(): void } | null = null;
  effect(() => {
    handle?.stop();
    handle = play(spring(pill, props.active ? 22 : 0, { stiffness: 320, damping: 22 }));
  });
  cleanup(() => {
    handle?.stop();
    pill.dispose();
  });

  return (
    <View style={{ flex: 1, padding: 6, justifyContent: "space-between" }}>
      <View style={{ flex: 1, borderRadius: 6, backgroundColor: props.active ? "#ccfbf1" : "#e2e8f0", marginBottom: 6 }} />
      <View style={{ height: 14, borderRadius: 7, backgroundColor: "#f1f5f9", padding: 2, flexDirection: "row" }}>
        <View
          ref={(n) => {
            if (n) bindMotion(n, { translateX: pill });
          }}
          style={{ width: 18, height: 10, borderRadius: 5, backgroundColor: "#14b8a6" }}
        />
      </View>
    </View>
  );
}
