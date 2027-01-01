import {
  cleanup,
  createScrollController,
  effect,
  List,
  Text,
  View,
  type Child,
  type Node,
} from "impasto";
import { bindMotion, bindScroll, interpolate, motionValue, play, spring } from "impasto/motion";
import { Glass, InsetCard } from "@impasto/glisse";
import { registerTarget } from "../gestures";
import type { BenchStore } from "../store";
import { paletteFor, type AlbumTrack } from "../theme";
import { ActionPill, ArtworkCanvas, StatusTag } from "../widgets";

const HERO_H = 260;

function AlbumTrackRow(props: {
  track: () => AlbumTrack;
  index: () => number;
  total: () => number;
  store: BenchStore;
}): Child {
  const pal = () => paletteFor(props.store.theme());
  const active = () => props.store.albumPlayingTrackId() === props.track().id;
  const isFirst = () => props.index() === 0;
  const isLast = () => props.index() === props.total() - 1;
  let rowNode: Node | null = null;

  effect(() => {
    if (props.track().id === 2 && rowNode) {
      registerTarget("stretchy-track-2", rowNode);
    }
  });

  return (
    <View style={{ paddingHorizontal: 14 }}>
      <View
        ref={(n) => {
          rowNode = n;
          if (props.track().id === 2) registerTarget("stretchy-track-2", n);
        }}
        testID={props.track().id === 2 ? "stretchy-track-2" : undefined}
        focusable
        role="button"
        accessibilityLabel={props.track().title}
        onClick={() => props.store.albumPlayingTrackId.set(props.track().id)}
        style={{
          flexDirection: "row",
          alignItems: "center",
          justifyContent: "space-between",
          paddingHorizontal: 14,
          paddingVertical: 11,
          borderTopLeftRadius: isFirst() ? 14 : 0,
          borderTopRightRadius: isFirst() ? 14 : 0,
          borderBottomLeftRadius: isLast() ? 14 : 0,
          borderBottomRightRadius: isLast() ? 14 : 0,
          borderTopWidth: isFirst() ? 0.5 : 0,
          borderLeftWidth: 0.5,
          borderRightWidth: 0.5,
          borderBottomWidth: 0.5,
          borderColor: pal().border,
          backgroundColor: active() ? `${pal().accent}18` : pal().card,
        }}
      >
        <View style={{ flexDirection: "row", alignItems: "center", gap: 10, flex: 1 }}>
          <Text
            style={{
              width: 22,
              fontSize: 12,
              fontWeight: "700",
              color: active() ? pal().accent : pal().inkMuted,
            }}
          >
            {active() ? "▶" : `${props.track().number}`}
          </Text>
          <View style={{ flex: 1, gap: 1 }}>
            <Text
              style={{
                fontSize: 13,
                fontWeight: active() ? "700" : "600",
                color: active() ? pal().accent : pal().ink,
              }}
            >
              {props.track().title}
            </Text>
            <Text style={{ fontSize: 11, color: pal().inkMuted }}>
              {`${props.track().artist}${props.track().lossless ? " · Lossless" : ""}`}
            </Text>
          </View>
        </View>
        <Text style={{ fontSize: 11, color: pal().inkMuted }}>{props.track().duration}</Text>
      </View>
    </View>
  );
}

export function StretchyHeaderScene(props: { store: BenchStore }): Child {
  const pal = () => paletteFor(props.store.theme());
  const controller = createScrollController();
  const paintY = motionValue(0);

  // Six continuous off-thread MotionGraph channels driven by a single PaintY (offset + overscroll):
  const heroScale = interpolate(paintY, {
    inputRange: [-220, 0],
    outputRange: [1.78, 1.0],
    extrapolateLeft: "extend",
    extrapolateRight: "clamp",
  });
  const heroTranslateY = interpolate(paintY, {
    inputRange: [-220, 0, 240],
    outputRange: [-110, 0, -96],
    extrapolate: "clamp",
  });
  const heroOpacity = interpolate(paintY, {
    inputRange: [50, 210],
    outputRange: [1.0, 0.1],
    extrapolate: "clamp",
  });
  const navBarOpacity = interpolate(paintY, {
    inputRange: [110, 185],
    outputRange: [0.0, 1.0],
    extrapolate: "clamp",
  });
  const navTitleY = interpolate(paintY, {
    inputRange: [110, 185],
    outputRange: [12, 0],
    extrapolate: "clamp",
  });
  const badgeScale = interpolate(paintY, {
    inputRange: [-140, 0, 140],
    outputRange: [1.08, 1.0, 0.88],
    extrapolate: "clamp",
  });

  let disposed = false;
  let unsubPull: (() => void) | null = null;
  let unsubCollapse: (() => void) | null = null;
  const unsubPhase = controller.onPhaseChange((phase) => {
    if (phase === "settling") {
      const ov = controller.overscroll().y;
      if (ov < -1) {
        props.store.albumMinPaintY.update((prev) => Math.min(prev, ov));
      }
    } else if (phase === "idle") {
      if (props.store.albumMinPaintY() <= -40 && Math.abs(controller.overscroll().y) < 1) {
        props.store.albumSawRebound.set(true);
      }
      const curY = controller.offset().y;
      if (curY > 0) {
        props.store.albumMaxPaintY.update((prev) => Math.max(prev, curY));
      }
    }
  });

  cleanup(() => {
    disposed = true;
    props.store.registerProbeScrollController("stretchy-scroll", null);
    unsubPhase();
    unsubPull?.();
    unsubCollapse?.();
    badgeScale.dispose();
    navTitleY.dispose();
    navBarOpacity.dispose();
    heroOpacity.dispose();
    heroTranslateY.dispose();
    heroScale.dispose();
    paintY.dispose();
  });

  const playingTrack = () =>
    props.store.albumTracks().find((t) => t.id === props.store.albumPlayingTrackId()) ??
    props.store.albumTracks()[0]!;

  return (
    <View style={{ flex: 1, backgroundColor: pal().bg, position: "relative" }}>
      {/* Stretchy Hero Layer anchored at top, driven off-thread by PaintY */}
      <View
        ref={(node) => {
          if (node) {
            bindMotion(node, {
              scale: heroScale,
              translateY: heroTranslateY,
              opacity: heroOpacity,
            });
          }
        }}
        pointerEvents="none"
        style={{
          position: "absolute",
          top: 0,
          left: 0,
          right: 0,
          height: HERO_H,
          overflow: "hidden",
        }}
      >
        <ArtworkCanvas
          seed={12}
          palette={["#0a84ff", "#5e5ce6", "#0f172a"]}
          width={900}
          height={HERO_H}
        />
        <View
          style={{
            position: "absolute",
            bottom: 18,
            left: 18,
            right: 18,
            gap: 4,
          }}
        >
          <View
            ref={(node) => {
              if (node) bindMotion(node, { scale: badgeScale });
            }}
            style={{ flexDirection: "row", alignItems: "center", gap: 6 }}
          >
            <StatusTag label="SPATIAL AUDIO · LOSSLESS" color="#ffffff" />
            <StatusTag label="PaintY Off-Thread" color="#64d2ff" />
          </View>
          <Text style={{ fontSize: 24, fontWeight: "800", color: "#ffffff" }}>
            Glass Horizon Sessions
          </Text>
          <Text style={{ fontSize: 13, color: "rgba(255,255,255,0.84)" }}>
            {`Now Playing: ${playingTrack().title} · Impasto Soundworks`}
          </Text>
        </View>
      </View>

      {/* Virtualized Track List with rubber-band overscroll & 6-channel PaintY header */}
      <List
        ref={(scrollNode) => {
          registerTarget("stretchy-scroll", scrollNode);
          props.store.registerProbeScrollController(
            "stretchy-scroll",
            scrollNode ? controller : null,
          );
          if (scrollNode) {
            bindScroll(scrollNode, paintY, { axis: "y", includeOverscroll: true });
            queueMicrotask(() => {
              if (disposed || !controller.node()) return;
              unsubPull?.();
              unsubCollapse?.();
              unsubPull = controller.onThreshold(
                { axis: "overscrollY", value: -8, hysteresis: 2 },
                (passed) => {
                  const ov = controller.overscroll().y;
                  if (passed) {
                    props.store.albumMinPaintY.update((prev) => Math.min(prev, ov < -1 ? ov : -12));
                  } else if (props.store.albumMinPaintY() < -1) {
                    props.store.albumSawRebound.set(true);
                  }
                },
              );
              unsubCollapse = controller.onThreshold(
                { axis: "y", value: 120, hysteresis: 4 },
                (passed) => {
                  if (passed) {
                    const cur = controller.offset().y;
                    props.store.albumMaxPaintY.update((prev) => Math.max(prev, Math.max(cur, 120)));
                  }
                },
              );
            });
          }
        }}
        testID="stretchy-scroll"
        items={props.store.albumTracks()}
        key={(t) => t.id}
        estimatedItemHeight={46}
        controller={controller}
        physics={{ overscroll: "rubber", accept: "always" }}
        style={{ flex: 1 }}
        header={
          <View style={{ paddingTop: HERO_H + 12, paddingHorizontal: 14, paddingBottom: 12 }}>
            <InsetCard style={{ padding: 14, gap: 8 }}>
              <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between" }}>
                <View style={{ gap: 2 }}>
                  <Text style={{ fontSize: 15, fontWeight: "700", color: pal().ink }}>
                    Album Notes & Controls
                  </Text>
                  <Text style={{ fontSize: 11, color: pal().inkMuted }}>
                    {`minPaintY=${Math.round(props.store.albumMinPaintY())} · maxPaintY=${Math.round(props.store.albumMaxPaintY())} · rebound=${props.store.albumSawRebound() ? "yes" : "no"}`}
                  </Text>
                </View>
                <ActionPill
                  testID="stretchy-open-library-btn"
                  label="Verify in Library →"
                  accent={pal().accent}
                  palette={pal()}
                  filled
                  onPress={() => {
                    props.store.tabActive.set("library");
                    props.store.navigate("tab-bar");
                  }}
                />
              </View>
              <Text style={{ fontSize: 12, color: pal().inkSecondary }}>
                Pull down past y=0 to stretch the hero banner via native PaintY overscroll, then flick upward to collapse into the floating Liquid Glass navigation bar.
              </Text>
            </InsetCard>
          </View>
        }
        footer={<View style={{ height: 42 }} />}
        renderItem={(track, idx) => (
          <AlbumTrackRow
            track={track}
            index={idx}
            total={() => props.store.albumTracks().length}
            store={props.store}
          />
        )}
      />

      {/* Compact Liquid Glass Navigation Bar fading in smoothly on collapse */}
      <View
        ref={(node) => {
          if (node) bindMotion(node, { opacity: navBarOpacity });
        }}
        pointerEvents="box-none"
        style={{
          position: "absolute",
          top: 8,
          left: 12,
          right: 12,
        }}
      >
        <Glass
          variant="regular"
          style={{
            borderRadius: 16,
            paddingHorizontal: 14,
            paddingVertical: 10,
            flexDirection: "row",
            alignItems: "center",
            justifyContent: "space-between",
          }}
        >
          <View
            ref={(node) => {
              if (node) bindMotion(node, { translateY: navTitleY });
            }}
          >
            <Text style={{ fontSize: 14, fontWeight: "700", color: pal().ink }}>
              Glass Horizon Sessions
            </Text>
            <Text style={{ fontSize: 10, color: pal().inkMuted }}>{playingTrack().title}</Text>
          </View>
          <StatusTag label="Playing" color={pal().accent} />
        </Glass>
      </View>
    </View>
  );
}

export function StretchyHeaderMiniPreview(props: { active: boolean }): Child {
  const sc = motionValue(1);
  let handle: { stop(): void } | null = null;
  effect(() => {
    handle?.stop();
    handle = play(spring(sc, props.active ? 1.32 : 1.0, { stiffness: 220, damping: 16 }));
  });
  cleanup(() => {
    handle?.stop();
    sc.dispose();
  });

  return (
    <View style={{ flex: 1, overflow: "hidden", gap: 5 }}>
      <View
        ref={(n) => {
          if (n) bindMotion(n, { scale: sc });
        }}
        style={{ height: 42, backgroundColor: "#0a84ff" }}
      />
      <View style={{ paddingHorizontal: 6, gap: 4 }}>
        <View style={{ height: 8, borderRadius: 4, backgroundColor: "#cbd5e1" }} />
        <View style={{ height: 8, borderRadius: 4, backgroundColor: "#e2e8f0" }} />
        <View style={{ height: 8, borderRadius: 4, backgroundColor: "#e2e8f0" }} />
      </View>
    </View>
  );
}
