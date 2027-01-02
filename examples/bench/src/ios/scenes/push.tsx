import { cleanup, effect, Scroll, Text, View, type Child } from "impasto";
import { bindMotion, interpolate, motionValue, play, spring } from "impasto/motion";
import { InsetCard } from "@impasto/glisse";
import { dragVelocityToNormalizedPerSec, registerTarget } from "../gestures";
import type { BenchStore } from "../store";
import { paletteFor } from "../theme";
import { ActionPill, StatusTag } from "../widgets";

const PAGE_W = 420;
const LEVELS = [
  { depth: 1, title: "Workspace", subtitle: "Impasto Core Architecture", accent: "#007aff" },
  { depth: 2, title: "Project: Aurora", subtitle: "120Hz Compositor & Liquid Glass", accent: "#5856d6" },
  { depth: 3, title: "Task #402", subtitle: "Interactive Edge Swipe + Subtasks", accent: "#af52de" },
  { depth: 4, title: "Member: Maya Lin", subtitle: "Staff Graphics & Motion Engineer", accent: "#ff2d55" },
] as const;

const SUBTASKS = [
  { id: 1, title: "Normalize DragEnd velocity from pt/ms to pt/s" },
  { id: 2, title: "Verify 30% background parallax on interactive edge pop" },
  { id: 3, title: "Preserve DiffClamp state across compatible window swaps" },
];

export function PushScene(props: { store: BenchStore }): Child {
  const pal = () => paletteFor(props.store.theme());
  // `popProgress`: 0 = top page fully presented, 1 = popped off to the right.
  const popProgress = motionValue(0);
  const topX = interpolate(popProgress, { inputRange: [0, 1], outputRange: [0, PAGE_W], extrapolate: "clamp" });
  const backX = interpolate(popProgress, { inputRange: [0, 1], outputRange: [-PAGE_W * 0.3, 0], extrapolate: "clamp" });
  const backDim = interpolate(popProgress, { inputRange: [0, 1], outputRange: [0.22, 0], extrapolate: "clamp" });

  let dragStart = 0;
  let dragAccumX = 0;

  cleanup(() => {
    backDim.dispose();
    backX.dispose();
    topX.dispose();
    popProgress.dispose();
  });

  function pushNext(): void {
    const cur = props.store.pushDepth();
    if (cur >= 4) return;
    props.store.pushAnimating.set(true);
    props.store.pushDepth.set(cur + 1);
    popProgress.set(1);
    const anim = play(
      spring(popProgress, 0, {
        stiffness: 420,
        damping: 38,
        restDisplacement: 0.01,
        restVelocity: 0.05,
      }),
    );
    anim.finished.then(() => {
      props.store.pushAnimating.set(false);
    });
  }

  function popOne(velocityNorm = 0): void {
    const cur = props.store.pushDepth();
    if (cur <= 1) return;
    const anim = play(
      spring(popProgress, 1, {
        stiffness: 420,
        damping: 38,
        velocity: velocityNorm,
        restDisplacement: 0.01,
        restVelocity: 0.05,
      }),
    );
    anim.finished.then(({ finished }) => {
      if (finished) {
        props.store.pushDepth.update((d) => Math.max(1, d - 1));
        props.store.pushCommitCount.update((c) => c + 1);
        popProgress.set(0);
      }
    });
  }

  const currentLevel = () => LEVELS[Math.min(3, Math.max(0, props.store.pushDepth() - 1))]!;
  const prevLevel = () => LEVELS[Math.max(0, props.store.pushDepth() - 2)]!;

  return (
    <View style={{ flex: 1, backgroundColor: pal().bg, overflow: "hidden", position: "relative" }}>
      {/* Previous page layer with 30% parallax */}
      <If when={props.store.pushDepth() > 1}>
        <View
          ref={(n) => {
            if (n) bindMotion(n, { translateX: backX });
          }}
          style={{
            position: "absolute",
            top: 0,
            bottom: 0,
            left: 0,
            right: 0,
            backgroundColor: pal().surface,
            padding: 16,
            gap: 10,
          }}
        >
          <Text style={{ fontSize: 18, fontWeight: "700", color: pal().ink }}>
            {prevLevel().title}
          </Text>
          <Text style={{ fontSize: 12, color: pal().inkMuted }}>{prevLevel().subtitle}</Text>
          <View
            ref={(n) => {
              if (n) bindMotion(n, { opacity: backDim });
            }}
            pointerEvents="none"
            style={{
              position: "absolute",
              top: 0,
              bottom: 0,
              left: 0,
              right: 0,
              backgroundColor: "#000000",
            }}
          />
        </View>
      </If>

      {/* Active top page */}
      <View
        ref={(node) => {
          if (node) bindMotion(node, { translateX: topX });
        }}
        style={{
          flex: 1,
          backgroundColor: pal().bg,
          borderLeftWidth: props.store.pushDepth() > 1 ? 1 : 0,
          borderColor: pal().border,
          position: "relative",
        }}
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
          <View style={{ flexDirection: "row", alignItems: "center", gap: 8 }}>
            <If when={props.store.pushDepth() > 1}>
              <ActionPill
                testID="push-back-btn"
                label={`‹ ${prevLevel().title}`}
                palette={pal()}
                onPress={() => popOne(0)}
              />
            </If>
            <View>
              <Text style={{ fontSize: 16, fontWeight: "700", color: pal().ink }}>
                {currentLevel().title}
              </Text>
              <Text style={{ fontSize: 11, color: pal().inkMuted }}>
                {`Depth ${props.store.pushDepth()}/4 · cancels=${props.store.pushCancelCount()} · pops=${props.store.pushCommitCount()}`}
              </Text>
            </View>
          </View>
          <ActionPill
            testID="push-open-sticky-btn"
            label="Directory →"
            accent={pal().orange}
            palette={pal()}
            filled
            onPress={() => props.store.navigate("sticky-header")}
          />
        </View>

        <Scroll style={{ flex: 1, padding: 14 }}>
          <View style={{ gap: 12 }}>
            <InsetCard style={{ padding: 14, gap: 6 }}>
              <StatusTag label={`Level ${props.store.pushDepth()} / 4`} color={currentLevel().accent} />
              <Text style={{ fontSize: 16, fontWeight: "700", color: pal().ink }}>
                {currentLevel().subtitle}
              </Text>
              <Text style={{ fontSize: 12, color: pal().inkSecondary }}>
                Drag rightward across the surface: releasing at 25% slowly cancels and preserves stack depth; dragging past 35% or flicking &gt;350 pt/s commits Pop with inherited velocity.
              </Text>
              <If when={props.store.pushDepth() < 4}>
                <View style={{ marginTop: 6, alignSelf: "flex-start" }}>
                  <ActionPill
                    testID="push-next-btn"
                    label={`Push Level ${props.store.pushDepth() + 1} →`}
                    accent={currentLevel().accent}
                    palette={pal()}
                    filled
                    onPress={pushNext}
                  />
                </View>
              </If>
            </InsetCard>

            {/* Subtasks persisted across Push/Pop navigation */}
            <InsetCard style={{ padding: 14, gap: 8 }}>
              <Text style={{ fontSize: 14, fontWeight: "700", color: pal().ink }}>
                {`Subtasks (${props.store.pushCompletedSubtasks().length}/${SUBTASKS.length} done)`}
              </Text>
              <Each of={SUBTASKS}>
                {(task, idx) => {
                  const done = () => props.store.pushCompletedSubtasks().includes(task().id);
                  return (
                    <View
                      ref={(n) => {
                        if (idx() === 0) registerTarget("push-subtask-0", n);
                      }}
                      testID={idx() === 0 ? "push-subtask-0" : undefined}
                      focusable
                      role="button"
                      accessibilityLabel={task().title}
                      onClick={() => props.store.toggleSubtask(task().id)}
                      style={{
                        flexDirection: "row",
                        alignItems: "center",
                        gap: 10,
                        paddingVertical: 8,
                        borderBottomWidth: 0.5,
                        borderColor: pal().border,
                      }}
                    >
                      <View
                        style={{
                          width: 20,
                          height: 20,
                          borderRadius: 10,
                          backgroundColor: done() ? pal().green : pal().cardMuted,
                          alignItems: "center",
                          justifyContent: "center",
                        }}
                      >
                        <Text style={{ color: done() ? "#ffffff" : pal().inkMuted, fontSize: 11, fontWeight: "700" }}>
                          {done() ? "✓" : ""}
                        </Text>
                      </View>
                      <Text style={{ flex: 1, fontSize: 12, color: pal().ink }}>{task().title}</Text>
                    </View>
                  );
                }}
              </Each>
            </InsetCard>
          </View>
        </Scroll>

        {/* Dedicated UIScreenEdgePanGesture-style left-edge swipe strip above Scroll */}
        <If when={props.store.pushDepth() > 1}>
          <View
            ref={(node) => registerTarget("push-edge-surface", node)}
            testID="push-edge-surface"
            dragClaim="horizontal"
            onDragBegin={() => {
              dragStart = popProgress.get();
              dragAccumX = 0;
            }}
            onDragBy={(dx) => {
              dragAccumX += dx;
              const next = Math.max(0, Math.min(1, dragStart + dragAccumX / PAGE_W));
              popProgress.set(next);
            }}
            onDragEnd={(vx) => {
              const cur = popProgress.get();
              const normVel = dragVelocityToNormalizedPerSec(vx, PAGE_W, 1);
              if (cur > 0.35 || vx > 0.35) {
                popOne(normVel);
              } else {
                props.store.pushCancelCount.update((c) => c + 1);
                play(spring(popProgress, 0, { stiffness: 360, damping: 32, velocity: normVel }));
              }
            }}
            style={{
              position: "absolute",
              top: 64,
              bottom: 0,
              left: 0,
              width: 24,
            }}
          />
        </If>
      </View>
    </View>
  );
}

export function PushMiniPreview(props: { active: boolean }): Child {
  const px = motionValue(58);
  let handle: { stop(): void } | null = null;
  effect(() => {
    handle?.stop();
    handle = play(spring(px, props.active ? 10 : 58, { stiffness: 300, damping: 28 }));
  });
  cleanup(() => {
    handle?.stop();
    px.dispose();
  });

  return (
    <View style={{ flex: 1, overflow: "hidden", position: "relative", padding: 5 }}>
      <View style={{ flex: 1, borderRadius: 6, backgroundColor: "#e2e8f0" }} />
      <View
        ref={(n) => {
          if (n) bindMotion(n, { translateX: px });
        }}
        style={{
          position: "absolute",
          top: 5,
          bottom: 5,
          left: 5,
          right: 5,
          borderRadius: 6,
          backgroundColor: "#6366f1",
        }}
      />
    </View>
  );
}
