import {
  bindMotion,
  cleanup,
  createAnimationLoop,
  createScrollController,
  interpolate,
  keyframes,
  List,
  loop,
  motionValue,
  parallel,
  play,
  signal,
  Text,
  timing,
  untracked,
  View,
  type DerivedMotionValue,
  type MotionValue,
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
  angle: MotionValue;
  pulseOpacity: DerivedMotionValue;
  pulseScale: DerivedMotionValue;
}) {
  return (
    <View style={{ flexDirection: "row", alignItems: "center", gap: 16, padding: 16 }}>
      <View
        ref={(node) => {
          bindMotion(node, { rotate: props.angle });
        }}
        style={{
          width: 32,
          height: 32,
          borderRadius: 16,
          borderWidth: 3,
          borderColor: "#3b82f6",
          borderTopColor: "transparent",
        }}
      />
      <View
        ref={(node) => {
          bindMotion(node, { opacity: props.pulseOpacity, scale: props.pulseScale });
        }}
        style={{
          width: 120,
          height: 12,
          borderRadius: 6,
          backgroundColor: "#22c55e",
        }}
      />
      <Text>Jank bench</Text>
    </View>
  );
}

export function JankBench(props: { autoDrive?: boolean; seconds?: number }) {
  const autoDrive = untracked(() => Boolean(props.autoDrive));
  const durationMs = untracked(() => (props.seconds ?? 3) * 1000);
  const angle = motionValue(0);
  const pulse = motionValue(0);
  const pulseOpacity = interpolate(pulse, { inputRange: [0, 1], outputRange: [0.3, 1] });
  const pulseScale = interpolate(pulse, { inputRange: [0, 1], outputRange: [0.8, 1] });
  const controller = createScrollController();
  const phase = signal<"idle" | "animation" | "scroll" | "done">(
    autoDrive ? "animation" : "idle",
  );

  let scrollOffset = 0;
  let scrollDir = 1;
  let stopped = false;

  let stageTimer: ReturnType<typeof setTimeout> | undefined;
  let doneTimer: ReturnType<typeof setTimeout> | undefined;

  // Off-thread Raster CompositorProgram loops for the continuous spinner & pulse bar.
  const animHandle = play(
    parallel(
      loop(timing(angle, [0, Math.PI * 2], { duration: 1200, easing: "linear" })),
      loop(
        keyframes(
          pulse,
          [
            { offset: 0, value: 0 },
            { offset: 0.5, value: 1, easing: "easeInOut" },
            { offset: 1, value: 0, easing: "easeInOut" },
          ],
          { duration: 1200 },
        ),
      ),
    ),
  );

  const scrollLoop = createAnimationLoop(
    () => {
      if (stopped || phase() !== "scroll") return false;
      scrollOffset += scrollDir * 48;
      if (scrollOffset >= MAX_SCROLL) {
        scrollOffset = MAX_SCROLL;
        scrollDir = -1;
      } else if (scrollOffset <= 0) {
        scrollOffset = 0;
        scrollDir = 1;
      }
      controller.scrollTo(0, scrollOffset, false);
      return true;
    },
    { frameRate: "high", respectReduceMotion: false },
  );

  if (autoDrive) {
    console.log("@@jank animation");
    stageTimer = setTimeout(() => {
      if (stopped) return;
      phase.set("scroll");
      scrollLoop.start();
      console.log("@@jank scroll");
      doneTimer = setTimeout(() => {
        if (stopped) return;
        phase.set("done");
        scrollLoop.stop();
        animHandle.stop();
        console.log("@@jank done");
      }, durationMs);
    }, durationMs);
  }

  cleanup(() => {
    stopped = true;
    scrollLoop.stop();
    animHandle.stop();
    pulseScale.dispose();
    pulseOpacity.dispose();
    pulse.dispose();
    angle.dispose();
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
