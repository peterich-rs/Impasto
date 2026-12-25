import {
  computed,
  createScrollController,
  List,
  Text,
  View,
  type Child,
} from "impasto";
import { registerTarget } from "../gestures";
import type { BenchStore } from "../store";
import { paletteFor, type StickyEntry } from "../theme";
import { ActionPill, SparklineCanvas, StatusTag } from "../widgets";

export function StickyHeaderScene(props: { store: BenchStore }): Child {
  const pal = () => paletteFor(props.store.theme());
  const controller = createScrollController();

  const filteredView = computed(() => {
    const mode = props.store.stickyFilter();
    const followed = props.store.followedIds();
    const raw = props.store.stickyRows();
    if (mode === "all") {
      return { rows: raw, indices: props.store.stickyIndices() };
    }
    const rows: StickyEntry[] = [];
    const indices: number[] = [];
    let currentHeader: StickyEntry | null = null;
    let bucket: StickyEntry[] = [];
    const flush = (): void => {
      if (currentHeader && bucket.length > 0) {
        indices.push(rows.length);
        rows.push(currentHeader);
        rows.push(...bucket);
      }
      bucket = [];
    };
    for (const entry of raw) {
      if (entry.kind === "header") {
        flush();
        currentHeader = entry;
      } else {
        const keep =
          mode === "gainers" ? entry.deltaPct >= 0 : followed.includes(entry.id);
        if (keep) bucket.push(entry);
      }
    }
    flush();
    return { rows, indices };
  });

  return (
    <View style={{ flex: 1, backgroundColor: pal().bg }}>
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
              Pinned Market Directory
            </Text>
            <Text style={{ fontSize: 11, color: pal().inkMuted }}>
              {`Pinned: ${props.store.stickyActiveSection()} · max group #${props.store.stickyMaxSectionSeen() + 1} · following ${props.store.followedIds().length}`}
            </Text>
          </View>
          <ActionPill
            testID="sticky-open-paging-btn"
            label="Following Feed →"
            accent={pal().teal}
            palette={pal()}
            filled
            onPress={() => props.store.navigate("paging-feed")}
          />
        </View>

        <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 6 }}>
          <View style={{ flexDirection: "row", gap: 6 }}>
            <Each of={["all", "gainers", "followed"] as const}>
              {(mode) => (
                <ActionPill
                  testID={`sticky-filter-${mode()}`}
                  label={mode() === "all" ? "All Groups" : mode() === "gainers" ? "Gainers" : "Following"}
                  accent={pal().orange}
                  palette={pal()}
                  filled={props.store.stickyFilter() === mode()}
                  onPress={() => props.store.stickyFilter.set(mode())}
                />
              )}
            </Each>
          </View>
          <ActionPill
            testID="sticky-follow-btn"
            label={props.store.followedIds().length > 0 ? "★ Following" : "+ Follow Top"}
            accent={pal().green}
            palette={pal()}
            filled={props.store.followedIds().length > 0}
            onPress={() => {
              const firstItem = filteredView().rows.find((r) => r.kind === "item");
              if (firstItem) props.store.toggleFollow(firstItem.id);
            }}
          />
        </View>
      </View>

      <View
        ref={(n) => registerTarget("sticky-list", n)}
        testID="sticky-list"
        style={{ flex: 1, minHeight: 0 }}
      >
        <List
          items={filteredView().rows}
          key={(r) => r.id}
          stickyIndices={filteredView().indices}
          itemType={(r) => r.kind}
          controller={controller}
          estimatedItemHeight={58}
          separator={{ color: pal().border, thickness: 0.5, insetStart: 14 }}
          onRangeChange={({ visible }) => {
            const rows = filteredView().rows;
            const head = rows[Math.min(rows.length - 1, Math.max(0, visible.start))];
            if (head) {
              props.store.stickyActiveSection.set(head.section);
              props.store.stickyMaxSectionSeen.update((m) => Math.max(m, head.sectionIndex));
            }
          }}
          style={{ flex: 1 }}
          renderItem={(entry) => (
            <If
              when={entry().kind === "header"}
              else={
                <View
                  focusable
                  role="button"
                  onClick={() => props.store.toggleFollow(entry().id)}
                  style={{
                    flexDirection: "row",
                    alignItems: "center",
                    justifyContent: "space-between",
                    paddingHorizontal: 14,
                    paddingVertical: 10,
                    backgroundColor: pal().card,
                    gap: 10,
                  }}
                >
                  <View style={{ flex: 1, gap: 2 }}>
                    <Text style={{ fontSize: 13, fontWeight: "700", color: pal().ink }}>
                      {entry().symbol}
                    </Text>
                    <Text style={{ fontSize: 11, color: pal().inkMuted }}>
                      {entry().name}
                    </Text>
                  </View>
                  <SparklineCanvas
                    values={entry().spark}
                    color={entry().deltaPct >= 0 ? pal().green : pal().red}
                    width={64}
                    height={24}
                  />
                  <View style={{ alignItems: "flex-end", minWidth: 68, gap: 2 }}>
                    <Text style={{ fontSize: 13, fontWeight: "700", color: pal().ink }}>
                      {entry().price.toFixed(2)}
                    </Text>
                    <StatusTag
                      label={`${entry().deltaPct >= 0 ? "+" : ""}${entry().deltaPct.toFixed(2)}%`}
                      color={entry().deltaPct >= 0 ? pal().green : pal().red}
                    />
                  </View>
                </View>
              }
            >
              <View
                style={{
                  flexDirection: "row",
                  alignItems: "center",
                  justifyContent: "space-between",
                  paddingHorizontal: 14,
                  paddingVertical: 8,
                  backgroundColor: pal().chromeBg,
                  borderBottomWidth: 0.5,
                  borderColor: pal().border,
                }}
              >
                <View style={{ flexDirection: "row", alignItems: "center", gap: 8 }}>
                  <View
                    style={{
                      width: 10,
                      height: 10,
                      borderRadius: 5,
                      backgroundColor: entry().badgeColor,
                    }}
                  />
                  <Text style={{ fontSize: 12, fontWeight: "800", color: pal().ink }}>
                    {`${entry().sectionIndex + 1}. ${entry().section}`}
                  </Text>
                </View>
                <StatusTag label={`${entry().count} symbols`} color={entry().badgeColor} />
              </View>
            </If>
          )}
        />
      </View>
    </View>
  );
}

export function StickyHeaderMiniPreview(props: { active: boolean }): Child {
  return (
    <View style={{ flex: 1, padding: 5, gap: 4 }}>
      <View
        style={{
          height: 12,
          borderRadius: 4,
          backgroundColor: props.active ? "#f97316" : "#fdba74",
        }}
      />
      <View style={{ height: 10, borderRadius: 3, backgroundColor: "#e2e8f0" }} />
      <View style={{ height: 10, borderRadius: 3, backgroundColor: "#e2e8f0" }} />
      <View style={{ height: 12, borderRadius: 4, backgroundColor: "#fed7aa" }} />
      <View style={{ height: 10, borderRadius: 3, backgroundColor: "#e2e8f0" }} />
    </View>
  );
}
