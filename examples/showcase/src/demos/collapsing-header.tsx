import { cleanup, createScrollController, effect, List, signal, Text, View, type Node } from "impasto";
import { bindMotion, bindScroll, motionValue } from "impasto/motion";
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
  const listController = createScrollController();
  const headerNode = signal<Node | null>(null);
  const titleNode = signal<Node | null>(null);
  const subtitleNode = signal<Node | null>(null);

  // Native MotionGraph scroll-linked pipeline: zero JS scroll callbacks & zero layout thrash.
  const scrollY = motionValue(0);
  const headerTranslateY = scrollY.interpolate({
    inputRange: [0, COLLAPSE_RANGE],
    outputRange: [0, -COLLAPSE_RANGE],
    extrapolate: "clamp",
  });
  const titleScale = scrollY.interpolate({
    inputRange: [0, COLLAPSE_RANGE],
    outputRange: [1, 0.78],
    extrapolate: "clamp",
  });
  const subtitleOpacity = scrollY.interpolate({
    inputRange: [0, COLLAPSE_RANGE * 0.65],
    outputRange: [1, 0],
    extrapolate: "clamp",
  });

  cleanup(() => {
    subtitleOpacity.dispose();
    titleScale.dispose();
    headerTranslateY.dispose();
    scrollY.dispose();
  });

  effect(() => {
    const node = listController.node();
    if (!node) return;
    return bindScroll(node, scrollY, { axis: "y" });
  });

  effect(() => {
    const node = headerNode();
    if (!node) return;
    return bindMotion(node, { translateY: headerTranslateY });
  });

  effect(() => {
    const node = titleNode();
    if (!node) return;
    return bindMotion(node, { scale: titleScale });
  });

  effect(() => {
    const node = subtitleNode();
    if (!node) return;
    return bindMotion(node, { opacity: subtitleOpacity });
  });

  return (
    <View style={{ gap: 14 }}>
      <PageHeader
        title="Collapsing Header"
        subtitle="Native bindScroll + MotionGraph collapsing banner transitioning smoothly with zero JS scroll listeners or relayout."
        badge="Motion"
      />

      <View
        style={{
          position: "relative",
          height: 460,
          borderRadius: 12,
          borderWidth: 1,
          borderColor: palette().border,
          overflow: "hidden",
          backgroundColor: palette().surface,
        }}
      >
        <List
          controller={listController}
          testID="collapsing-list"
          accessibilityLabel="Journal List"
          items={ROWS}
          key={(item) => item.id}
          stickyIndices={STICKY}
          estimatedItemHeight={40}
          header={<View style={{ height: HEADER_OPEN }} />}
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

        <View
          ref={headerNode}
          pointerEvents="none"
          style={{
            position: "absolute",
            top: 0,
            left: 0,
            right: 0,
            height: HEADER_OPEN,
            overflow: "hidden",
            justifyContent: "flex-end",
            paddingHorizontal: 16,
            paddingBottom: 12,
            borderBottomWidth: 1,
            borderColor: palette().border,
            backgroundImage: "linear-gradient(135deg, #0969da 0%, #1d4ed8 100%)",
          }}
        >
          <View
            ref={subtitleNode}
            style={{ position: "absolute", left: 16, right: 16, top: 28 }}
          >
            <Text style={{ fontSize: 12, color: "rgba(255, 255, 255, 0.85)" }}>
              Scroll the journal list below to collapse this banner into a compact bar.
            </Text>
          </View>
          <View
            ref={titleNode}
            style={{ transformOrigin: "0% 50%", height: HEADER_COLLAPSED - 20, justifyContent: "center" }}
          >
            <Text style={{ fontSize: 22, fontWeight: "700", color: "#ffffff" }}>
              Activity Journal
            </Text>
          </View>
        </View>
      </View>
    </View>
  );
}
