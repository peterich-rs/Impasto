import {
  Canvas,
  cleanup,
  createScrollController,
  effect,
  Scroll,
  Text,
  View,
  type Child,
} from "impasto";
import { bindMotion, interpolate, motionValue, play, spring } from "impasto/motion";
import { Glass, InsetCard } from "@impasto/glisse";
import { dragVelocityToNormalizedPerSec, registerTarget } from "../gestures";
import type { BenchStore } from "../store";
import { paletteFor } from "../theme";
import { ActionPill, StatusTag } from "../widgets";

const TRAVEL_PT = 440;

export function SheetScene(props: { store: BenchStore }): Child {
  const pal = () => paletteFor(props.store.theme());
  const commentsController = createScrollController();

  // Normalized sheet presentation progress: 0 = closed, 0.5 = medium, 1.0 = large.
  const progress = motionValue(0);
  const bgScale = interpolate(progress, { inputRange: [0, 1], outputRange: [1, 0.92], extrapolate: "clamp" });
  const bgTranslateY = interpolate(progress, { inputRange: [0, 1], outputRange: [0, 14], extrapolate: "clamp" });
  const bgRadius = interpolate(progress, { inputRange: [0, 1], outputRange: [0, 18], extrapolate: "clamp" });
  const scrimOpacity = interpolate(progress, { inputRange: [0, 1], outputRange: [0, 0.42], extrapolate: "clamp" });
  const sheetY = interpolate(progress, { inputRange: [0, 0.5, 1], outputRange: [520, 230, 32], extrapolate: "clamp" });

  let dragStartProgress = 0;
  let dragAccumY = 0;
  let disposed = false;
  let unsubCommentsThreshold: (() => void) | null = null;

  const unsubCommentsPhase = commentsController.onPhaseChange((phase) => {
    if (phase === "idle") {
      props.store.sheetCommentsScrollY.set(commentsController.offset().y);
    }
  });

  cleanup(() => {
    disposed = true;
    unsubCommentsPhase();
    unsubCommentsThreshold?.();
    unsubCommentsThreshold = null;
    sheetY.dispose();
    scrimOpacity.dispose();
    bgRadius.dispose();
    bgTranslateY.dispose();
    bgScale.dispose();
    progress.dispose();
  });

  function animateToDetent(target: "closed" | "medium" | "large", velocityNorm = 0): void {
    const wasOpen = props.store.sheetDetent() !== "closed";
    props.store.sheetDetent.set(target);
    if (target === "closed" && wasOpen) {
      props.store.sheetDismissCount.update((c) => c + 1);
    }
    const goal = target === "large" ? 1 : target === "medium" ? 0.5 : 0;
    play(spring(progress, goal, { stiffness: 360, damping: 32, velocity: velocityNorm }));
  }

  const activePlace = () =>
    props.store.places().find((p) => p.id === props.store.sheetPlaceId()) ?? props.store.places()[0]!;

  return (
    <View style={{ flex: 1, backgroundColor: "#0b0f17", overflow: "hidden", position: "relative" }}>
      {/* Background Map & Workspace View that scales down & rounds corners as sheet rises */}
      <View
        ref={(node) => {
          if (node) {
            bindMotion(node, {
              scale: bgScale,
              translateY: bgTranslateY,
              borderRadius: bgRadius,
            });
          }
        }}
        style={{ flex: 1, backgroundColor: pal().bg, overflow: "hidden", position: "relative" }}
      >
        <View
          style={{
            paddingHorizontal: 14,
            paddingVertical: 10,
            flexDirection: "row",
            alignItems: "center",
            justifyContent: "space-between",
            backgroundColor: pal().surface,
            borderBottomWidth: 0.5,
            borderColor: pal().border,
          }}
        >
          <View>
            <Text style={{ fontSize: 18, fontWeight: "700", color: pal().ink }}>Interactive Map Sheet</Text>
            <Text style={{ fontSize: 11, color: pal().inkMuted }}>
              {`Detent: ${props.store.sheetDetent()} · Dismissed: ${props.store.sheetDismissCount()}`}
            </Text>
          </View>
          <ActionPill
            testID="sheet-open-push-btn"
            label="Place Project →"
            accent={pal().purple}
            palette={pal()}
            filled
            onPress={() => props.store.navigate("push")}
          />
        </View>

        {/* Vector Map Canvas + Interactive Pins */}
        <View style={{ flex: 1, position: "relative" }}>
          <Canvas
            deferWhenOffscreen={false}
            style={{ width: 920, height: 640 }}
            draw={(ctx, s) => {
              ctx.fillStyle = props.store.theme() === "dark" ? "#131c2b" : "#e6eef8";
              ctx.fillRect(0, 0, s.width, s.height);
              ctx.strokeStyle = props.store.theme() === "dark" ? "#243248" : "#cbd5e1";
              ctx.lineWidth = 1.5;
              for (let x = 0; x < s.width; x += 48) {
                ctx.beginPath();
                ctx.moveTo(x, 0);
                ctx.lineTo(x, s.height);
                ctx.stroke();
              }
              for (let y = 0; y < s.height; y += 48) {
                ctx.beginPath();
                ctx.moveTo(0, y);
                ctx.lineTo(s.width, y);
                ctx.stroke();
              }
              // Stylized river curve
              ctx.strokeStyle = "#38bdf8";
              ctx.lineWidth = 18;
              ctx.beginPath();
              ctx.moveTo(0, s.height * 0.28);
              ctx.bezierCurveTo(s.width * 0.35, s.height * 0.45, s.width * 0.65, s.height * 0.15, s.width, s.height * 0.5);
              ctx.stroke();
            }}
          />

          <Each of={props.store.places()}>
            {(place, idx) => (
              <View
                ref={(n) => {
                  if (idx() === 0) registerTarget("sheet-map-pin-0", n);
                }}
                testID={idx() === 0 ? "sheet-map-pin-0" : `sheet-map-pin-${idx()}`}
                focusable
                role="button"
                accessibilityLabel={place().name}
                onClick={() => {
                  props.store.sheetPlaceId.set(place().id);
                  animateToDetent("medium");
                }}
                style={{
                  position: "absolute",
                  left: Math.round(place().rx * 360),
                  top: Math.round(place().ry * 360),
                  paddingHorizontal: 11,
                  paddingVertical: 7,
                  borderRadius: 999,
                  backgroundColor: place().accent,
                  borderWidth: 2,
                  borderColor: "#ffffff",
                }}
              >
                <Text style={{ color: "#ffffff", fontSize: 12, fontWeight: "700" }}>
                  {`● ${place().name}`}
                </Text>
              </View>
            )}
          </Each>
        </View>
      </View>

      {/* Dim Scrim */}
      <View
        ref={(n) => {
          if (n) bindMotion(n, { opacity: scrimOpacity });
        }}
        pointerEvents={props.store.sheetDetent() === "closed" ? "none" : "auto"}
        onClick={() => animateToDetent("closed")}
        style={{
          position: "absolute",
          top: 0,
          bottom: 0,
          left: 0,
          right: 0,
          backgroundColor: "#000000",
        }}
      />

      {/* Multi-Detent Draggable Sheet */}
      <View
        ref={(n) => {
          if (n) bindMotion(n, { translateY: sheetY });
        }}
        pointerEvents={props.store.sheetDetent() === "closed" ? "none" : "auto"}
        style={{
          position: "absolute",
          left: 10,
          right: 10,
          top: 0,
          bottom: 0,
        }}
      >
        <Glass
          variant="regular"
          style={{
            flex: 1,
            borderRadius: 24,
            overflow: "hidden",
            backgroundColor: pal().surface,
          }}
        >
          {/* Draggable Grabber Handle */}
          <View
            ref={(n) => registerTarget("sheet-handle", n)}
            testID="sheet-handle"
            dragClaim="free"
            onDragBegin={() => {
              dragStartProgress = progress.get();
              dragAccumY = 0;
            }}
            onDragBy={(_, dy) => {
              dragAccumY += dy;
              const next = Math.max(0, Math.min(1, dragStartProgress - dragAccumY / TRAVEL_PT));
              progress.set(next);
            }}
            onDragEnd={(_, vy) => {
              const cur = progress.get();
              // Dragging downward gives positive vy (pt/ms), which reduces normalized progress.
              const normVel = dragVelocityToNormalizedPerSec(vy, TRAVEL_PT, -1);
              if (cur < 0.24 || vy > 0.45) {
                animateToDetent("closed", normVel);
              } else if (cur > 0.72 || vy < -0.45) {
                animateToDetent("large", normVel);
              } else {
                animateToDetent("medium", normVel);
              }
            }}
            style={{
              alignItems: "center",
              paddingTop: 10,
              paddingBottom: 12,
              paddingHorizontal: 16,
              gap: 8,
            }}
          >
            <View
              style={{
                width: 40,
                height: 5,
                borderRadius: 3,
                backgroundColor: pal().inkMuted,
                opacity: 0.45,
              }}
            />
            <View style={{ width: "100%", flexDirection: "row", alignItems: "center", justifyContent: "space-between" }}>
              <View>
                <Text style={{ fontSize: 16, fontWeight: "700", color: pal().ink }}>
                  {activePlace().name}
                </Text>
                <Text style={{ fontSize: 11, color: pal().inkMuted }}>
                  {`${activePlace().category} · ★ ${activePlace().rating} · ${activePlace().distance}`}
                </Text>
              </View>
              <View style={{ flexDirection: "row", gap: 6 }}>
                <ActionPill testID="sheet-detent-med" label="Med" palette={pal()} onPress={() => animateToDetent("medium")} />
                <ActionPill testID="sheet-detent-lrg" label="Large" palette={pal()} onPress={() => animateToDetent("large")} />
                <ActionPill testID="sheet-detent-close" label="Close" accent={pal().red} palette={pal()} onPress={() => animateToDetent("closed")} />
              </View>
            </View>
          </View>

          {/* Independent Inner Scroll Area (zero-blocking phase + threshold tracking) */}
          <Scroll
            ref={(n) => {
              registerTarget("sheet-comments-scroll", n);
              if (n) {
                queueMicrotask(() => {
                  if (disposed || !commentsController.node()) return;
                  unsubCommentsThreshold?.();
                  unsubCommentsThreshold = commentsController.onThreshold(
                    { axis: "y", value: 40 },
                    (passed) => {
                      if (passed) {
                        props.store.sheetCommentsScrollY.update((cur) =>
                          Math.max(cur, commentsController.offset().y),
                        );
                      }
                    },
                  );
                });
              }
            }}
            testID="sheet-comments-scroll"
            controller={commentsController}
            style={{ flex: 1, paddingHorizontal: 14 }}
          >
            <View style={{ gap: 8, paddingBottom: 32 }}>
              <Each of={activePlace().reviews}>
                {(rev) => (
                  <InsetCard style={{ padding: 12, gap: 4 }}>
                    <View style={{ flexDirection: "row", justifyContent: "space-between" }}>
                      <Text style={{ fontSize: 13, fontWeight: "700", color: pal().ink }}>{rev().author}</Text>
                      <StatusTag label={`★ ${rev().score}`} color={pal().orange} />
                    </View>
                    <Text style={{ fontSize: 12, color: pal().inkSecondary }}>{rev().body}</Text>
                  </InsetCard>
                )}
              </Each>
            </View>
          </Scroll>
        </Glass>
      </View>
    </View>
  );
}

export function SheetMiniPreview(props: { active: boolean }): Child {
  const sy = motionValue(36);
  const bgScale = motionValue(1);
  let h1: { stop(): void } | null = null;
  let h2: { stop(): void } | null = null;
  effect(() => {
    h1?.stop();
    h2?.stop();
    h1 = play(spring(sy, props.active ? 0 : 40, { stiffness: 300, damping: 24 }));
    h2 = play(spring(bgScale, props.active ? 0.9 : 1, { stiffness: 300, damping: 24 }));
  });
  cleanup(() => {
    h1?.stop();
    h2?.stop();
    sy.dispose();
    bgScale.dispose();
  });

  return (
    <View style={{ flex: 1, overflow: "hidden", backgroundColor: "#1e293b", padding: 5 }}>
      <View
        ref={(n) => {
          if (n) bindMotion(n, { scale: bgScale });
        }}
        style={{ flex: 1, borderRadius: 6, backgroundColor: "#e2e8f0" }}
      />
      <View
        ref={(n) => {
          if (n) bindMotion(n, { translateY: sy });
        }}
        style={{
          position: "absolute",
          left: 4,
          right: 4,
          bottom: 2,
          height: 56,
          borderRadius: 8,
          backgroundColor: "#ffffff",
          borderWidth: 1,
          borderColor: "#f59e0b",
          alignItems: "center",
          paddingTop: 5,
        }}
      >
        <View style={{ width: 16, height: 3, borderRadius: 2, backgroundColor: "#94a3b8" }} />
      </View>
    </View>
  );
}
