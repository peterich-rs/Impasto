import {
  cleanup,
  createAnimationLoop,
  createScrollController,
  effect,
  List,
  Scroll,
  signal,
  Text,
  untracked,
  View,
  type Child,
  type FrameRatePolicy,
  type Node,
} from "impasto";
import { bindMotion, motionValue, play, spring } from "impasto/motion";
import { invalidateCanvas } from "impasto/canvas";
import { Glass, InsetCard } from "@impasto/glisse";
import { registerTarget } from "../gestures";
import type { BenchStore } from "../store";
import { paletteFor, type FeedSlide } from "../theme";
import { datasetCountsFor } from "../types";
import { ActionPill, ArtworkCanvas, StatusTag } from "../widgets";

const PAGE_H = 520;

function FeedPageCard(props: {
  slide: () => FeedSlide;
  index: () => number;
  feedIdle: () => boolean;
  store: BenchStore;
  onDoubleTapLike: () => void;
}): Child {
  let canvasNode: Node | null = null;
  let phase = untracked(() => props.slide().phase);
  let loopCounted = false;

  const canvasHz = untracked(() => datasetCountsFor(props.store.stress()).canvasHz);
  const frameRate: FrameRatePolicy = canvasHz <= 30 ? "30" : "high";

  function stopWave(): void {
    if (waveLoop.running) {
      waveLoop.stop();
    }
    if (loopCounted) {
      loopCounted = false;
      props.store.activeLoopCount.update((c) => Math.max(0, c - 1));
    }
  }

  function startWave(): void {
    if (!waveLoop.running) {
      waveLoop.start();
    }
    if (waveLoop.running && !loopCounted) {
      loopCounted = true;
      props.store.activeLoopCount.update((c) => c + 1);
    }
  }

  // Only animate the active visible slide's wave Canvas while the paging list is idle.
  const waveLoop = createAnimationLoop(
    (dtMs) => {
      if (
        !props.feedIdle() ||
        props.store.pagingIndex() !== props.index() ||
        props.store.pagingCommentsOpen()
      ) {
        stopWave();
        return false;
      }
      phase += dtMs * 0.0025;
      if (canvasNode) invalidateCanvas(canvasNode);
      return true;
    },
    { frameRate },
  );

  effect(() => {
    if (
      props.feedIdle() &&
      props.store.pagingIndex() === props.index() &&
      !props.store.pagingCommentsOpen()
    ) {
      startWave();
    } else {
      stopWave();
    }
  });

  cleanup(() => {
    stopWave();
  });

  return (
    <View
      onDoubleTap={props.onDoubleTapLike}
      style={{
        height: PAGE_H,
        borderRadius: 20,
        overflow: "hidden",
        position: "relative",
        marginBottom: 12,
        backgroundColor: "#0f172a",
      }}
    >
      <ArtworkCanvas
        canvasRef={(n) => {
          canvasNode = n;
        }}
        seed={props.slide().id * 7}
        palette={props.slide().palette}
        width={900}
        height={PAGE_H}
        phase={phase}
      />

      {/* Bottom caption overlay */}
      <View style={{ position: "absolute", left: 16, right: 88, bottom: 18, gap: 6 }}>
        <View style={{ flexDirection: "row", alignItems: "center", gap: 8 }}>
          <StatusTag label={`Slide ${props.index() + 1}`} color="#ffffff" />
          <Text style={{ fontSize: 13, fontWeight: "700", color: "#ffffff" }}>
            {props.slide().handle}
          </Text>
        </View>
        <Text style={{ fontSize: 17, fontWeight: "800", color: "#ffffff" }}>
          {props.slide().title}
        </Text>
        <Text style={{ fontSize: 12, color: "rgba(255,255,255,0.88)" }}>
          {props.slide().caption}
        </Text>
        <Glass
          variant="clear"
          style={{
            alignSelf: "flex-start",
            paddingHorizontal: 10,
            paddingVertical: 4,
            borderRadius: 999,
          }}
        >
          <Text style={{ fontSize: 11, fontWeight: "600", color: "#ffffff" }}>
            {`♪ ${props.slide().trackTitle}`}
          </Text>
        </Glass>
      </View>
    </View>
  );
}

export function PagingFeedScene(props: { store: BenchStore }): Child {
  const pal = () => paletteFor(props.store.theme());
  const controller = createScrollController();
  const heartPop = motionValue(1);
  const feedIdle = signal(true);

  const unsubPhase = controller.onPhaseChange((p) => {
    feedIdle.set(p === "idle");
  });

  cleanup(() => {
    unsubPhase();
    heartPop.dispose();
  });

  const activeSlide = () => {
    const list = props.store.feedSlides();
    return list[Math.min(list.length - 1, Math.max(0, props.store.pagingIndex()))] ?? list[0]!;
  };
  const isLiked = () => props.store.likedSlideIds().includes(activeSlide().id);

  function triggerLike(): void {
    props.store.toggleLikeSlide(activeSlide().id);
    heartPop.set(1.38);
    play(spring(heartPop, 1, { stiffness: 420, damping: 16 }));
  }

  return (
    <View style={{ flex: 1, backgroundColor: pal().bg, position: "relative" }}>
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
          <Text style={{ fontSize: 18, fontWeight: "700", color: pal().ink }}>Paging Feed</Text>
          <Text style={{ fontSize: 11, color: pal().inkMuted }}>
            {`Slide ${props.store.pagingIndex() + 1}/${props.store.feedSlides().length} · max seen #${props.store.pagingMaxIndexSeen() + 1} · likes=${props.store.likedSlideIds().length}`}
          </Text>
        </View>
        <ActionPill
          testID="paging-open-bento-btn"
          label="Activity Bento →"
          accent={pal().purple}
          palette={pal()}
          filled
          onPress={() => props.store.navigate("bento")}
        />
      </View>

      <View style={{ flex: 1, minHeight: 0, position: "relative" }}>
        <View
          ref={(n) => registerTarget("paging-list", n)}
          testID="paging-list"
          style={{ flex: 1, minHeight: 0, paddingHorizontal: 12, paddingTop: 10 }}
        >
          <List
            items={props.store.feedSlides()}
            key={(s) => s.id}
            controller={controller}
            estimatedItemHeight={PAGE_H + 12}
            snapToItem={{ align: "start" }}
            physics={{
              overscroll: "rubber",
              snap: { stiffness: 280, damping: 32 },
              decay: { rate: 0.992 },
            }}
            onRangeChange={({ visible }) => {
              const est = Math.max(visible.start, Math.round(controller.offset().y / (PAGE_H + 12)));
              const clamped = Math.min(props.store.feedSlides().length - 1, Math.max(0, est));
              props.store.pagingIndex.set(clamped);
              props.store.pagingMaxIndexSeen.update((m) => Math.max(m, clamped));
            }}
            style={{ flex: 1 }}
            renderItem={(slide, idx) => (
              <FeedPageCard
                slide={slide}
                index={idx}
                feedIdle={feedIdle}
                store={props.store}
                onDoubleTapLike={triggerLike}
              />
            )}
          />
        </View>

        {/* Pinned Viewport Floating Liquid Glass Interaction Rail */}
        <View
          style={{
            position: "absolute",
            right: 26,
            bottom: 92,
            gap: 10,
            alignItems: "center",
          }}
        >
          <View
            ref={(n) => {
              if (n) bindMotion(n, { scale: heartPop });
              registerTarget("paging-like-btn", n);
            }}
            testID="paging-like-btn"
            focusable
            role="button"
            accessibilityLabel="Like slide"
            onClick={triggerLike}
          >
            <Glass
              variant="regular"
              style={{
                width: 48,
                height: 48,
                borderRadius: 24,
                alignItems: "center",
                justifyContent: "center",
              }}
            >
              <Text style={{ fontSize: 18, color: isLiked() ? "#ff375f" : "#ffffff" }}>
                {isLiked() ? "♥" : "♡"}
              </Text>
            </Glass>
          </View>
          <Text style={{ fontSize: 11, fontWeight: "700", color: "#ffffff" }}>
            {`${activeSlide().likes + (isLiked() ? 1 : 0)}`}
          </Text>

          <View
            ref={(n) => registerTarget("paging-comments-btn", n)}
            testID="paging-comments-btn"
            focusable
            role="button"
            accessibilityLabel="Open comments"
            onClick={() => {
              props.store.pagingCommentsOpen.set(true);
              props.store.pagingCommentsToggleCount.update((c) => c + 1);
            }}
          >
            <Glass
              variant="regular"
              style={{
                width: 48,
                height: 48,
                borderRadius: 24,
                alignItems: "center",
                justifyContent: "center",
              }}
            >
              <Text style={{ fontSize: 16, color: "#ffffff" }}>💬</Text>
            </Glass>
          </View>
        </View>

        {/* Floating Comment Sheet Overlay */}
        <If when={props.store.pagingCommentsOpen()}>
          <View
            style={{
              position: "absolute",
              left: 16,
              right: 16,
              bottom: 14,
              height: 250,
              borderRadius: 18,
              backgroundColor: pal().surface,
              borderWidth: 0.5,
              borderColor: pal().border,
              padding: 12,
              gap: 8,
            }}
          >
            <View style={{ flexDirection: "row", justifyContent: "space-between", alignItems: "center" }}>
              <Text style={{ fontSize: 14, fontWeight: "700", color: pal().ink }}>
                {`Comments (${activeSlide().comments.length})`}
              </Text>
              <ActionPill
                testID="paging-comments-close-btn"
                label="Done"
                palette={pal()}
                filled
                onPress={() => {
                  props.store.pagingCommentsOpen.set(false);
                  props.store.pagingCommentsToggleCount.update((c) => c + 1);
                }}
              />
            </View>
            <Scroll style={{ flex: 1 }}>
              <View style={{ gap: 6 }}>
                <Each of={activeSlide().comments}>
                  {(c) => (
                    <InsetCard style={{ padding: 8, gap: 2 }}>
                      <Text style={{ fontSize: 11, fontWeight: "700", color: pal().ink }}>{c().user}</Text>
                      <Text style={{ fontSize: 11, color: pal().inkSecondary }}>{c().text}</Text>
                    </InsetCard>
                  )}
                </Each>
              </View>
            </Scroll>
          </View>
        </If>
      </View>
    </View>
  );
}

export function PagingFeedMiniPreview(props: { active: boolean }): Child {
  const py = motionValue(0);
  let handle: { stop(): void } | null = null;
  effect(() => {
    handle?.stop();
    handle = play(spring(py, props.active ? -42 : 0, { stiffness: 260, damping: 24 }));
  });
  cleanup(() => {
    handle?.stop();
    py.dispose();
  });

  return (
    <View style={{ flex: 1, overflow: "hidden", padding: 5 }}>
      <View
        ref={(n) => {
          if (n) bindMotion(n, { translateY: py });
        }}
        style={{ gap: 6 }}
      >
        <View style={{ height: 82, borderRadius: 8, backgroundColor: "#14b8a6" }} />
        <View style={{ height: 82, borderRadius: 8, backgroundColor: "#6366f1" }} />
      </View>
    </View>
  );
}
