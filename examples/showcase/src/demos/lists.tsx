import {
  cleanup,
  computed,
  createScrollController,
  Input,
  List,
  onLayout,
  signal,
  Text,
  View,
} from "impasto";
import { ActionButton, Card, Chip, PageHeader, Section, usePalette } from "../components/chrome";

interface RowEntry {
  id: number;
  kind: "header" | "item";
  title: string;
  tag: string;
}

const TOTAL_ROWS = 2000;
const ALL_ROWS: readonly RowEntry[] = Array.from({ length: TOTAL_ROWS }, (_, idx) =>
  idx % 40 === 0
    ? { id: idx, kind: "header", title: `Group ${Math.floor(idx / 40) + 1}`, tag: "SECTION" }
    : { id: idx, kind: "item", title: `Entry ${idx}`, tag: `#${(idx * 17) % 1000}` },
);
const HORIZONTAL_CARDS = Array.from({ length: 48 }, (_, i) => ({
  id: i,
  title: `Card ${i + 1}`,
  value: ((i * 29 + 11) % 100).toString(),
}));

export function ListsDemo() {
  const palette = usePalette();
  const query = signal("");
  const columns = signal<1 | 2>(1);
  const showBackTop = signal(false);
  const controller = createScrollController();
  let disposeThreshold: (() => void) | undefined;

  cleanup(
    onLayout(() => {
      if (!disposeThreshold && controller.node()) {
        disposeThreshold = controller.onThreshold(
          { axis: "y", value: 220, hysteresis: 30 },
          (passed) => showBackTop.set(passed),
        );
      }
    }),
  );
  cleanup(() => disposeThreshold?.());

  const filtered = computed(() => {
    const q = query().trim().toLowerCase();
    if (!q) return ALL_ROWS;
    return ALL_ROWS.filter((row) => row.title.toLowerCase().includes(q));
  });

  const stickyIndices = computed(() => {
    if (columns() !== 1 || query().trim()) return [];
    const list = filtered();
    const out: number[] = [];
    for (let i = 0; i < list.length; i++) {
      if (list[i]!.kind === "header") out.push(i);
    }
    return out;
  });

  return (
    <View style={{ gap: 16 }}>
      <PageHeader
        title="Lists & Scrolling"
        subtitle="Virtualized 2,000-row <List>, 1/2 column grid layout, sticky section headers, ScrollController jumps, and horizontal carousel."
        badge="Layout"
      />

      <Section title="Horizontal Virtualized Strip">
        <View style={{ height: 78 }}>
          <List
            axis="horizontal"
            items={HORIZONTAL_CARDS}
            key={(card) => card.id}
            estimatedItemHeight={120}
            gap={10}
            style={{ flex: 1 }}
            renderItem={(card) => (
              <View
                style={{
                  width: 120,
                  height: 74,
                  padding: 10,
                  borderRadius: 10,
                  borderWidth: 1,
                  borderColor: palette().border,
                  backgroundColor: palette().surface,
                  justifyContent: "space-between",
                }}
              >
                <Text style={{ fontSize: 12, fontWeight: "600", color: palette().text }}>
                  {card().title}
                </Text>
                <Text style={{ fontSize: 16, fontWeight: "700", color: palette().accent }}>
                  {card().value}%
                </Text>
              </View>
            )}
          />
        </View>
      </Section>

      <Section title="2,000-Row Virtualized List">
        <Card>
          <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 8, alignItems: "center" }}>
            <Input
              accessibilityLabel="Filter rows"
              value={query()}
              placeholder="Filter 2,000 rows..."
              onChange={(value) => query.set(value)}
              style={{
                flex: 1,
                minWidth: 160,
                paddingHorizontal: 10,
                paddingVertical: 8,
                borderRadius: 8,
                borderWidth: 1,
                borderColor: palette().border,
                backgroundColor: palette().surfaceAlt,
                color: palette().text,
                fontSize: 13,
              }}
            />
            <Chip
              label="1 Col"
              selected={columns() === 1}
              onClick={() => columns.set(1)}
            />
            <Chip
              label="2 Cols"
              selected={columns() === 2}
              onClick={() => columns.set(2)}
            />
          </View>

          <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 8, alignItems: "center" }}>
            <ActionButton label="Jump Top" onClick={() => controller.scrollTo(0, 0, false)} />
            <ActionButton
              label="Jump Mid"
              onClick={() => controller.scrollTo(0, 12000, false)}
            />
            <ActionButton
              label="Jump Deep"
              onClick={() => controller.scrollTo(0, 44000, false)}
            />
            <If when={showBackTop()}>
              <ActionButton
                label="Back to Top"
                variant="primary"
                onClick={() => controller.scrollTo(0, 0, true)}
              />
            </If>
          </View>

          <View
            style={{
              height: 300,
              borderRadius: 8,
              borderWidth: 1,
              borderColor: palette().border,
              overflow: "hidden",
            }}
          >
            <List
              testID="main-virtual-list"
              accessibilityLabel="Main Virtualized List"
              items={filtered()}
              key={(item) => item.id}
              columns={columns()}
              gap={columns() === 2 ? 6 : 0}
              stickyIndices={stickyIndices()}
              controller={controller}
              estimatedItemHeight={42}
              style={{ flex: 1, backgroundColor: palette().surfaceAlt }}
              empty={
                <View style={{ padding: 24, alignItems: "center" }}>
                  <Text style={{ fontSize: 13, color: palette().muted }}>
                    No rows match "{query()}".
                  </Text>
                </View>
              }
              renderItem={(row) => (
                <View
                  style={{
                    height: row().kind === "header" ? 32 : 42,
                    paddingHorizontal: 12,
                    flexDirection: "row",
                    alignItems: "center",
                    justifyContent: "space-between",
                    backgroundColor:
                      row().kind === "header" ? palette().accentSoft : palette().surface,
                    borderBottomWidth: 1,
                    borderColor: palette().border,
                  }}
                >
                  <Text
                    style={{
                      fontSize: row().kind === "header" ? 12 : 13,
                      fontWeight: row().kind === "header" ? "700" : "500",
                      color: row().kind === "header" ? palette().accent : palette().text,
                    }}
                  >
                    {row().title}
                  </Text>
                  <Text style={{ fontFamily: "monospace", fontSize: 11, color: palette().muted }}>
                    {row().tag}
                  </Text>
                </View>
              )}
            />
          </View>
        </Card>
      </Section>
    </View>
  );
}
