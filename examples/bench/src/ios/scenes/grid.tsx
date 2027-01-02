import {
  cleanup,
  computed,
  createScrollController,
  effect,
  List,
  Text,
  View,
  type AnimationHandle,
  type Child,
  type MotionValue,
  type Node,
} from "impasto";
import { bindMotion, motionValue, play, spring } from "impasto/motion";
import { registerTarget } from "../gestures";
import type { BenchStore } from "../store";
import { paletteFor, type MediaItem } from "../theme";
import { ActionPill, ArtworkCanvas } from "../widgets";

function PhotoCard(props: {
  item: () => MediaItem;
  index: () => number;
  store: BenchStore;
  cols: () => number;
}): Child {
  const pal = () => paletteFor(props.store.theme());
  let cardNode: Node | null = null;
  let activePop: MotionValue | null = null;
  let unbindPop: (() => void) | null = null;
  let activeAnim: AnimationHandle | null = null;
  let tapGen = 0;

  function releasePop(): void {
    activeAnim?.stop();
    activeAnim = null;
    unbindPop?.();
    unbindPop = null;
    activePop?.dispose();
    activePop = null;
  }

  cleanup(() => {
    tapGen += 1;
    releasePop();
  });

  effect(() => {
    if (props.index() === 0 && cardNode) {
      registerTarget("grid-tile-0", cardNode);
    }
  });

  const isFav = () => props.store.favoriteMediaIds().includes(props.item().id);
  const tileH = () => (props.cols() === 4 ? 86 : props.cols() === 2 ? 148 : 112);

  function onTap(): void {
    props.store.toggleFavoriteMedia(props.item().id);
    if (!cardNode) return;
    const myGen = ++tapGen;
    releasePop();
    const pop = motionValue(0.91);
    activePop = pop;
    unbindPop = bindMotion(cardNode, { scale: pop });
    const anim = play(spring(pop, 1, { stiffness: 460, damping: 18 }));
    activeAnim = anim;
    anim.finished.then(() => {
      if (tapGen === myGen) {
        releasePop();
      }
    });
  }

  return (
    <View
      ref={(node) => {
        cardNode = node;
        if (props.index() === 0) registerTarget("grid-tile-0", node);
      }}
      testID={props.index() === 0 ? "grid-tile-0" : undefined}
      focusable
      role="button"
      accessibilityLabel={props.item().title}
      onClick={onTap}
      style={{
        borderRadius: 14,
        cornerSmoothing: true,
        overflow: "hidden",
        backgroundColor: pal().card,
        borderWidth: isFav() ? 1.5 : 0.5,
        borderColor: isFav() ? pal().pink : pal().border,
      }}
    >
      <View style={{ height: tileH(), overflow: "hidden", position: "relative" }}>
        <ArtworkCanvas
          seed={props.item().id}
          palette={props.item().palette}
          width={220}
          height={150}
        />
        <View
          style={{
            position: "absolute",
            top: 6,
            left: 6,
            paddingHorizontal: 6,
            paddingVertical: 2,
            borderRadius: 6,
            backgroundColor: "rgba(15,23,42,0.56)",
          }}
        >
          <Text style={{ color: "#ffffff", fontSize: 9, fontWeight: "700" }}>
            {props.item().resolution}
          </Text>
        </View>
        <View
          style={{
            position: "absolute",
            top: 6,
            right: 6,
            width: 22,
            height: 22,
            borderRadius: 11,
            backgroundColor: isFav() ? pal().pink : "rgba(15,23,42,0.45)",
            alignItems: "center",
            justifyContent: "center",
          }}
        >
          <Text style={{ color: "#ffffff", fontSize: 11, fontWeight: "700" }}>
            {isFav() ? "★" : "☆"}
          </Text>
        </View>
      </View>
      <View style={{ padding: 7, gap: 2 }}>
        <Text style={{ fontSize: 11, fontWeight: "700", color: pal().ink }}>
          {props.item().title}
        </Text>
        <Text style={{ fontSize: 10, color: pal().inkMuted }}>
          {`${props.item().author} · ${props.item().likes + (isFav() ? 1 : 0)}`}
        </Text>
      </View>
    </View>
  );
}

export function GridScene(props: { store: BenchStore }): Child {
  const pal = () => paletteFor(props.store.theme());
  const controller = createScrollController();
  const filtered = computed(() => {
    const cat = props.store.gridCategory();
    const items = props.store.mediaItems();
    return cat === "All" ? items : items.filter((m) => m.category === cat);
  });

  const unsubPhase = controller.onPhaseChange((phase) => {
    if (phase === "idle") {
      props.store.gridScrollY.set(controller.offset().y);
    }
  });

  cleanup(() => {
    unsubPhase();
  });

  return (
    <View style={{ flex: 1, backgroundColor: pal().bg }}>
      <View
        style={{
          paddingHorizontal: 14,
          paddingVertical: 10,
          gap: 8,
          backgroundColor: pal().surface,
          borderBottomWidth: 0.5,
          borderColor: pal().border,
        }}
      >
        <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between" }}>
          <View>
            <Text style={{ fontSize: 18, fontWeight: "700", color: pal().ink }}>Media Library</Text>
            <Text style={{ fontSize: 11, color: pal().inkMuted }}>
              {`${filtered().length} items · ${props.store.favoriteMediaIds().length} favorites · ${props.store.gridCols()} cols`}
            </Text>
          </View>
          <ActionPill
            testID="grid-back-to-inbox-btn"
            label="← Back to Mail"
            palette={pal()}
            filled
            onPress={() => props.store.navigate("list")}
          />
        </View>

        <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
          <View style={{ flexDirection: "row", gap: 5 }}>
            <Each of={["All", "Design", "Motion", "Shaders"] as const}>
              {(cat) => (
                <ActionPill
                  testID={`grid-cat-${cat().toLowerCase()}`}
                  label={cat()}
                  palette={pal()}
                  filled={props.store.gridCategory() === cat()}
                  onPress={() => props.store.gridCategory.set(cat())}
                />
              )}
            </Each>
          </View>
          <View style={{ flexDirection: "row", gap: 4 }}>
            <Each of={[2, 3, 4] as const}>
              {(col) => (
                <ActionPill
                  testID={`grid-cols-${col()}`}
                  label={`${col()}×`}
                  accent={pal().purple}
                  palette={pal()}
                  filled={props.store.gridCols() === col()}
                  onPress={() => props.store.gridCols.set(col())}
                />
              )}
            </Each>
          </View>
        </View>
      </View>

      <View
        ref={(n) => registerTarget("grid-list", n)}
        testID="grid-list"
        style={{ flex: 1, minHeight: 0, paddingHorizontal: 10, paddingTop: 10 }}
      >
        <List
          items={filtered()}
          key={(m) => m.id}
          columns={props.store.gridCols()}
          gap={10}
          controller={controller}
          estimatedItemHeight={
            props.store.gridCols() === 4 ? 132 : props.store.gridCols() === 2 ? 194 : 158
          }
          overscan={2}
          onRangeChange={() => {
            props.store.gridScrollY.set(controller.offset().y);
          }}
          style={{ flex: 1 }}
          renderItem={(item, idx) => (
            <PhotoCard
              item={item}
              index={idx}
              store={props.store}
              cols={() => props.store.gridCols()}
            />
          )}
        />
      </View>
    </View>
  );
}

export function GridMiniPreview(props: { active: boolean }): Child {
  const sc = motionValue(1);
  let handle: { stop(): void } | null = null;
  effect(() => {
    handle?.stop();
    handle = play(spring(sc, props.active ? 1.07 : 1, { stiffness: 280, damping: 18 }));
  });
  cleanup(() => {
    handle?.stop();
    sc.dispose();
  });

  return (
    <View style={{ flex: 1, padding: 6, flexDirection: "row", flexWrap: "wrap", gap: 4 }}>
      <Each of={[0, 1, 2, 3, 4, 5, 6, 7, 8]}>
        {(i) => (
          <View
            ref={(n) => {
              if (n && i() === 4) bindMotion(n, { scale: sc });
            }}
            style={{
              width: 17,
              height: 17,
              borderRadius: 4,
              backgroundColor: i() === 4 && props.active ? "#0a84ff" : i() % 2 === 0 ? "#bfdbfe" : "#e2e8f0",
            }}
          />
        )}
      </Each>
    </View>
  );
}
