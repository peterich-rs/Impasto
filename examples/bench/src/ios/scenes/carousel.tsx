import {
  cleanup,
  createScrollController,
  effect,
  List,
  signal,
  Text,
  untracked,
  View,
  type Child,
} from "impasto";
import { bindMotion, bindScroll, interpolate, motionValue, play, spring, sub } from "impasto/motion";
import { Glass, InsetCard } from "@impasto/glisse";
import { registerTarget } from "../gestures";
import type { BenchStore } from "../store";
import { paletteFor, type CarouselStory } from "../theme";
import { ActionPill, ArtworkCanvas, StatusTag } from "../widgets";

const CARD_W = 286;
const CARD_GAP = 14;
const STRIDE = CARD_W + CARD_GAP;

function CarouselCardView(props: {
  item: () => CarouselStory;
  index: () => number;
  scrollX: ReturnType<typeof motionValue>;
  centerPad: () => number;
  store: BenchStore;
}): Child {
  const pal = () => paletteFor(props.store.theme());
  const center = motionValue(0);
  effect(() => {
    center.set(Math.max(0, props.index() * STRIDE - props.centerPad()));
  });
  const relativeX = sub(untracked(() => props.scrollX), center);
  const scale = interpolate(relativeX, {
    inputRange: [-STRIDE, 0, STRIDE],
    outputRange: [0.91, 1.0, 0.91],
    extrapolate: "clamp",
  });
  const dimScrimOpacity = interpolate(relativeX, {
    inputRange: [-STRIDE, 0, STRIDE],
    outputRange: [0.28, 0.0, 0.28],
    extrapolate: "clamp",
  });
  const artParallax = interpolate(relativeX, {
    inputRange: [-STRIDE, 0, STRIDE],
    outputRange: [-18, 0, 18],
    extrapolate: "clamp",
  });

  cleanup(() => {
    artParallax.dispose();
    dimScrimOpacity.dispose();
    scale.dispose();
    relativeX.dispose();
    center.dispose();
  });

  const installed = () => props.store.installedStoryIds().includes(props.item().id);
  const isActive = () => props.index() === props.store.carouselActiveIdx();
  let getBtnWrap: import("impasto").Node | null = null;

  effect(() => {
    if (isActive() && getBtnWrap) {
      registerTarget("carousel-get-btn", getBtnWrap);
    }
  });

  return (
    <View
      ref={(node) => {
        if (node) bindMotion(node, { scale });
      }}
      style={{
        width: CARD_W,
        height: 296,
        borderRadius: 22,
        cornerSmoothing: true,
        overflow: "hidden",
        backgroundColor: pal().card,
        borderWidth: 0.75,
        borderColor: pal().border,
      }}
    >
      <View style={{ flex: 1, overflow: "hidden", position: "relative" }}>
        <View
          ref={(node) => {
            if (node) bindMotion(node, { translateX: artParallax });
          }}
          style={{ position: "absolute", top: 0, bottom: 0, left: -24, right: -24 }}
        >
          <ArtworkCanvas
            seed={props.item().id * 3}
            palette={props.item().palette}
            width={CARD_W + 48}
            height={230}
          />
        </View>
        {/* Lightweight dim scrim over artwork behind Glass so Glass stays at layer_depth == 0 */}
        <View
          pointerEvents="none"
          ref={(n) => {
            if (n) bindMotion(n, { opacity: dimScrimOpacity });
          }}
          style={{
            position: "absolute",
            top: 0,
            right: 0,
            bottom: 0,
            left: 0,
            backgroundColor: "#000000",
          }}
        />
        <View
          style={{
            position: "absolute",
            top: 12,
            left: 12,
            right: 12,
            flexDirection: "row",
            justifyContent: "space-between",
            alignItems: "center",
          }}
        >
          <Glass variant="clear" style={{ paddingHorizontal: 9, paddingVertical: 4, borderRadius: 999 }}>
            <Text style={{ fontSize: 10, fontWeight: "700", color: "#ffffff" }}>
              {props.item().eyebrow}
            </Text>
          </Glass>
          <StatusTag label={`★ ${props.item().rating}`} color="#ffffff" />
        </View>
        <View style={{ position: "absolute", bottom: 12, left: 14, right: 14, gap: 3 }}>
          <Text style={{ fontSize: 18, fontWeight: "800", color: "#ffffff" }}>
            {props.item().title}
          </Text>
          <Text style={{ fontSize: 12, color: "rgba(255,255,255,0.88)" }}>
            {props.item().subtitle}
          </Text>
        </View>
      </View>

      <View
        style={{
          paddingHorizontal: 14,
          paddingVertical: 11,
          flexDirection: "row",
          alignItems: "center",
          justifyContent: "space-between",
          backgroundColor: pal().card,
        }}
      >
        <View style={{ flex: 1, gap: 1 }}>
          <Text style={{ fontSize: 13, fontWeight: "700", color: pal().ink }}>
            {props.item().appName}
          </Text>
          <Text style={{ fontSize: 11, color: pal().inkMuted }}>ProMotion · Liquid Glass</Text>
        </View>
        <View
          ref={(n) => {
            getBtnWrap = n;
            if (isActive()) registerTarget("carousel-get-btn", n);
          }}
        >
          <ActionPill
            testID={`carousel-get-${props.item().id}`}
            label={installed() ? "OPEN" : "GET"}
            accent={installed() ? pal().green : pal().accent}
            palette={pal()}
            filled
            onPress={() => props.store.toggleInstallStory(props.item().id)}
          />
        </View>
      </View>
    </View>
  );
}

export function CarouselScene(props: { store: BenchStore }): Child {
  const pal = () => paletteFor(props.store.theme());
  const controller = createScrollController();
  const viewportW = signal(CARD_W + 36);
  const centerPad = () => Math.max(0, (viewportW() - CARD_W) * 0.5 - 18);
  const scrollX = motionValue(0);
  const pillX = interpolate(scrollX, {
    inputRange: [0, STRIDE * 5],
    outputRange: [0, 70],
    extrapolate: "clamp",
  });

  const unsubPhase = controller.onPhaseChange((phase) => {
    if (phase === "idle") {
      const x = controller.offset().x;
      props.store.carouselScrollX.set(x);
      props.store.carouselActiveIdx.set(Math.max(0, Math.round(x / STRIDE)));
    }
  });

  cleanup(() => {
    unsubPhase();
    pillX.dispose();
    scrollX.dispose();
  });

  const activeStory = () => {
    const list = props.store.stories();
    return list[props.store.carouselActiveIdx() % Math.max(1, list.length)] ?? list[0]!;
  };

  return (
    <View style={{ flex: 1, backgroundColor: pal().bg, gap: 12 }}>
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
          <Text style={{ fontSize: 18, fontWeight: "700", color: pal().ink }}>Today Carousel</Text>
          <Text style={{ fontSize: 11, color: pal().inkMuted }}>
            {`Card #${props.store.carouselActiveIdx() + 1} · ${props.store.installedStoryIds().length} installed · PaintX off-thread`}
          </Text>
        </View>
        <ActionPill
          testID="carousel-open-tabbar-btn"
          label="Open Today Tab →"
          accent={pal().teal}
          palette={pal()}
          filled
          onPress={() => props.store.navigate("tab-bar")}
        />
      </View>

      <View
        ref={(n) => registerTarget("carousel-list", n)}
        testID="carousel-list"
        onSizeChange={({ width }) => viewportW.set(width)}
        style={{ height: 312 }}
      >
        <List
          axis="horizontal"
          items={props.store.stories()}
          key={(s) => s.id}
          controller={controller}
          estimatedItemHeight={CARD_W}
          gap={CARD_GAP}
          snapToItem={{ align: "center" }}
          onRangeChange={() => {
            const x = controller.offset().x;
            props.store.carouselScrollX.set(x);
            props.store.carouselActiveIdx.set(Math.max(0, Math.round(x / STRIDE)));
          }}
          ref={(scrollNode) => {
            if (scrollNode) {
              bindScroll(scrollNode, scrollX, { axis: "x", includeOverscroll: true });
            }
          }}
          style={{ flex: 1, paddingHorizontal: 18 }}
          renderItem={(item, idx) => (
            <CarouselCardView
              item={item}
              index={idx}
              scrollX={scrollX}
              centerPad={centerPad}
              store={props.store}
            />
          )}
        />
      </View>

      {/* Continuous scroll-linked pagination track */}
      <View style={{ alignItems: "center" }}>
        <View
          style={{
            width: 96,
            height: 6,
            borderRadius: 3,
            backgroundColor: pal().cardMuted,
            overflow: "hidden",
          }}
        >
          <View
            ref={(n) => {
              if (n) bindMotion(n, { translateX: pillX });
            }}
            style={{
              width: 26,
              height: 6,
              borderRadius: 3,
              backgroundColor: pal().pink,
            }}
          />
        </View>
      </View>

      {/* Linked editorial card beneath carousel */}
      <View style={{ paddingHorizontal: 14, flex: 1 }}>
        <InsetCard style={{ padding: 14, gap: 8 }}>
          <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between" }}>
            <Text style={{ fontSize: 15, fontWeight: "700", color: pal().ink }}>
              {activeStory().title}
            </Text>
            <StatusTag label={`Saved media: ${props.store.favoriteMediaIds().length}`} color={pal().purple} />
          </View>
          <Each of={activeStory().detailBullets}>
            {(bullet) => (
              <Text style={{ fontSize: 12, color: pal().inkSecondary }}>{`• ${bullet()}`}</Text>
            )}
          </Each>
        </InsetCard>
      </View>
    </View>
  );
}

export function CarouselMiniPreview(props: { active: boolean }): Child {
  const tx = motionValue(0);
  let handle: { stop(): void } | null = null;
  effect(() => {
    handle?.stop();
    handle = play(spring(tx, props.active ? -24 : 0, { stiffness: 240, damping: 22 }));
  });
  cleanup(() => {
    handle?.stop();
    tx.dispose();
  });

  return (
    <View style={{ flex: 1, overflow: "hidden", justifyContent: "center", paddingLeft: 8 }}>
      <View
        ref={(n) => {
          if (n) bindMotion(n, { translateX: tx });
        }}
        style={{ flexDirection: "row", gap: 6 }}
      >
        <View style={{ width: 48, height: 66, borderRadius: 10, backgroundColor: "#ff2d55" }} />
        <View style={{ width: 48, height: 66, borderRadius: 10, backgroundColor: "#ff9500" }} />
      </View>
    </View>
  );
}
