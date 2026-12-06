import { computed, List, signal, Text, View } from "impasto";
import { PageHeader, usePalette } from "../components/chrome";

interface JournalRow {
  id: number;
  kind: "week" | "entry";
  title: string;
  detail: string;
}

const ROWS: readonly JournalRow[] = (() => {
  const out: JournalRow[] = [];
  let id = 0;
  for (let week = 1; week <= 20; week++) {
    out.push({ id: id++, kind: "week", title: `Week ${week}`, detail: "8 entries" });
    for (let item = 1; item <= 8; item++) {
      out.push({
        id: id++,
        kind: "entry",
        title: `Session ${week}.${item}`,
        detail: `${(week * 7 + item * 5) % 55 + 10} min`,
      });
    }
  }
  return out;
})();

const STICKY = ROWS.flatMap((row, idx) => (row.kind === "week" ? [idx] : []));
const HEADER_OPEN = 152;
const HEADER_COLLAPSED = 48;
const COLLAPSE_RANGE = HEADER_OPEN - HEADER_COLLAPSED;

export function CollapsingHeaderDemo() {
  const palette = usePalette();
  const scrollY = signal(0);

  const progress = computed(() => Math.max(0, Math.min(1, scrollY() / COLLAPSE_RANGE)));
  const headerHeight = computed(() => HEADER_OPEN - progress() * COLLAPSE_RANGE);

  return (
    <View style={{ gap: 14 }}>
      <PageHeader
        title="Collapsing Header"
        subtitle="Scroll-driven collapsing header transitioning into a compact top bar above a sticky-week virtualized journal list."
        badge="Layout"
      />

      <View
        style={{
          height: 460,
          borderRadius: 12,
          borderWidth: 1,
          borderColor: palette().border,
          overflow: "hidden",
          backgroundColor: palette().surface,
        }}
      >
        <View
          style={{
            height: headerHeight(),
            overflow: "hidden",
            justifyContent: "flex-end",
            paddingHorizontal: 16,
            paddingBottom: 12,
            borderBottomWidth: 1,
            borderColor: palette().border,
            backgroundImage: "linear-gradient(135deg, #0969da 0%, #1d4ed8 100%)",
          }}
        >
          <Text
            style={{
              fontSize: Math.round(22 - progress() * 6),
              fontWeight: "700",
              color: "#ffffff",
            }}
          >
            Activity Journal ({Math.round(progress() * 100)}% collapsed)
          </Text>
          <If when={progress() < 0.75}>
            <Text style={{ fontSize: 12, color: "rgba(255, 255, 255, 0.85)", marginTop: 4 }}>
              Scroll the journal list below to collapse this banner into a compact bar.
            </Text>
          </If>
        </View>

        <List
          testID="collapsing-list"
          accessibilityLabel="Journal List"
          items={ROWS}
          key={(item) => item.id}
          stickyIndices={STICKY}
          estimatedItemHeight={40}
          observeScrollOffset={(_x, y) => scrollY.set(y)}
          style={{ flex: 1 }}
          renderItem={(row) => (
            <View
              style={{
                height: row().kind === "week" ? 30 : 42,
                paddingHorizontal: 16,
                flexDirection: "row",
                alignItems: "center",
                justifyContent: "space-between",
                backgroundColor:
                  row().kind === "week" ? palette().surfaceAlt : palette().surface,
                borderBottomWidth: 1,
                borderColor: palette().border,
              }}
            >
              <Text
                style={{
                  fontSize: row().kind === "week" ? 12 : 14,
                  fontWeight: row().kind === "week" ? "700" : "500",
                  color: row().kind === "week" ? palette().accent : palette().text,
                }}
              >
                {row().title}
              </Text>
              <Text style={{ fontSize: 12, color: palette().muted }}>{row().detail}</Text>
            </View>
          )}
        />
      </View>
    </View>
  );
}
