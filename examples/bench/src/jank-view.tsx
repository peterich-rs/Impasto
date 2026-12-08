import {
  cleanup,
  createScrollController,
  List,
  onFrame,
  requestFrame,
  signal,
  Text,
  untracked,
  View,
} from "impasto";
import { STALL_MS } from "./jank-stall";

if (STALL_MS > 0) {
  const end = Date.now() + STALL_MS;
  while (Date.now() < end) {}
}

const rows = Array.from({ length: 10_000 }, (_, i) => i);
const ROW_HEIGHT = 44;
const MAX_SCROLL = (rows.length - 20) * ROW_HEIGHT;

function Spinner(props: {
  angle: () => number;
  pulseOpacity: () => number;
  pulseScale: () => number;
}) {
  return (
    <View style={{ flexDirection: "row", alignItems: "center", gap: 16, padding: 16 }}>
      <View
        style={{
          width: 32,
          height: 32,
          borderRadius: 16,
          borderWidth: 3,
          borderColor: "#3b82f6",
          borderTopColor: "transparent",
          rotate: props.angle(),
        }}
      />
      <View
        style={{
          width: 120,
          height: 12,
          borderRadius: 6,
          backgroundColor: "#22c55e",
          opacity: props.pulseOpacity(),
          scale: props.pulseScale(),
        }}
      />
      <Text>Jank bench</Text>
    </View>
  );
}

export function JankBench(props: { autoDrive?: boolean; seconds?: number }) {
  const autoDrive = untracked(() => Boolean(props.autoDrive));
  const durationMs = untracked(() => (props.seconds ?? 3) * 1000);
  const angle = signal(0);
  const pulseOpacity = signal(0.3);
  const pulseScale = signal(0.8);
  const controller = createScrollController();
  const phase = signal<"idle" | "animation" | "scroll" | "done">(
    autoDrive ? "animation" : "idle",
  );

  let elapsedMs = 0;
  let scrollOffset = 0;
  let scrollDir = 1;
  let stopped = false;

  let stageTimer: ReturnType<typeof setTimeout> | undefined;
  let doneTimer: ReturnType<typeof setTimeout> | undefined;

  if (autoDrive) {
    console.log("@@jank animation");
    stageTimer = setTimeout(() => {
      if (stopped) return;
      phase.set("scroll");
      console.log("@@jank scroll");
      doneTimer = setTimeout(() => {
        if (stopped) return;
        phase.set("done");
        console.log("@@jank done");
      }, durationMs);
    }, durationMs);
  }

  const stopFrame = onFrame((dtMs) => {
    if (stopped) return;
    const step = dtMs > 0 ? dtMs : 16.67;
    elapsedMs += step;
    angle.set((elapsedMs / 1200) * 360 % 360);
    const wave = 0.5 - 0.5 * Math.cos((elapsedMs / 600) * Math.PI);
    pulseOpacity.set(0.3 + wave * 0.7);
    pulseScale.set(0.8 + wave * 0.2);

    if (phase() === "scroll") {
      scrollOffset += scrollDir * 48;
      if (scrollOffset >= MAX_SCROLL) {
        scrollOffset = MAX_SCROLL;
        scrollDir = -1;
      } else if (scrollOffset <= 0) {
        scrollOffset = 0;
        scrollDir = 1;
      }
      controller.scrollTo(0, scrollOffset, false);
    }

    if (!autoDrive || phase() !== "done") {
      requestFrame();
    }
  });
  requestFrame();

  cleanup(() => {
    stopped = true;
    stopFrame();
    if (stageTimer !== undefined) clearTimeout(stageTimer);
    if (doneTimer !== undefined) clearTimeout(doneTimer);
  });

  return (
    <View style={{ flex: 1, backgroundColor: "#ffffff" }}>
      <Spinner angle={angle} pulseOpacity={pulseOpacity} pulseScale={pulseScale} />
      <List
        testID="list"
        items={rows}
        key={(item) => item}
        controller={controller}
        estimatedItemHeight={ROW_HEIGHT}
        style={{ flex: 1 }}
        renderItem={(i) => (
          <View
            style={{
              flexDirection: "row",
              alignItems: "center",
              gap: 12,
              paddingHorizontal: 16,
              height: ROW_HEIGHT,
            }}
          >
            <View
              style={{
                width: 24,
                height: 24,
                borderRadius: 12,
                backgroundColor: i() % 2 ? "#e5e7eb" : "#bfdbfe",
              }}
            />
            <Text style={{ flex: 1 }}>{`Row ${i()}`}</Text>
            <Text style={{ color: "#6b7280" }}>{`${(i() * 37) % 1000} items`}</Text>
          </View>
        )}
      />
    </View>
  );
}
