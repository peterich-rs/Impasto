import { cleanup, effect, Text, View, type Child } from "impasto";
import { bindMotion, interpolate, motionValue, play, spring } from "impasto/motion";
import { Glass } from "@impasto/glisse";
import { dragVelocityToPerSec, registerTarget } from "../gestures";
import type { BenchStore } from "../store";
import { paletteFor } from "../theme";
import { ActionPill, ArtworkCanvas, StatusTag } from "../widgets";

export function CardStackScene(props: { store: BenchStore }): Child {
  const pal = () => paletteFor(props.store.theme());

  const dragX = motionValue(0);
  const dragY = motionValue(0);
  const absProgress = interpolate(dragX, {
    inputRange: [-220, 0, 220],
    outputRange: [1, 0, 1],
    extrapolate: "clamp",
  });
  const topRotate = interpolate(dragX, {
    inputRange: [-260, 0, 260],
    outputRange: [-0.24, 0, 0.24],
    extrapolate: "clamp",
  });
  const likeOpacity = interpolate(dragX, {
    inputRange: [28, 120],
    outputRange: [0, 1],
    extrapolate: "clamp",
  });
  const nopeOpacity = interpolate(dragX, {
    inputRange: [-120, -28],
    outputRange: [1, 0],
    extrapolate: "clamp",
  });
  const secondScale = interpolate(absProgress, {
    inputRange: [0, 1],
    outputRange: [0.94, 1.0],
    extrapolate: "clamp",
  });
  const secondY = interpolate(absProgress, {
    inputRange: [0, 1],
    outputRange: [16, 0],
    extrapolate: "clamp",
  });
  const thirdScale = interpolate(absProgress, {
    inputRange: [0, 1],
    outputRange: [0.88, 0.94],
    extrapolate: "clamp",
  });
  const thirdY = interpolate(absProgress, {
    inputRange: [0, 1],
    outputRange: [30, 16],
    extrapolate: "clamp",
  });

  // Generation counter + pendingSwipe keep cardAt(0) visually consistent while flying out,
  // and immediately settle if the user grabs the next card or taps Undo mid-flight.
  let gestureGen = 0;
  let pendingSwipe: "left" | "right" | "super" | null = null;
  let dragAccumX = 0;
  let dragAccumY = 0;

  function settlePendingSwipe(): void {
    if (pendingSwipe !== null) {
      const dir = pendingSwipe;
      pendingSwipe = null;
      props.store.recordDeckSwipe(dir);
    }
  }

  cleanup(() => {
    gestureGen += 1;
    pendingSwipe = null;
    thirdY.dispose();
    thirdScale.dispose();
    secondY.dispose();
    secondScale.dispose();
    nopeOpacity.dispose();
    likeOpacity.dispose();
    topRotate.dispose();
    absProgress.dispose();
    dragY.dispose();
    dragX.dispose();
  });

  function commitSwipe(dir: "left" | "right" | "super", velocityXPtPerSec = 0): void {
    if (pendingSwipe !== null) {
      settlePendingSwipe();
      dragX.set(0);
      dragY.set(0);
    }
    const myGen = ++gestureGen;
    pendingSwipe = dir;
    const targetX = dir === "left" ? -460 : dir === "right" ? 460 : 0;
    const targetY = dir === "super" ? -420 : 24;
    const anim = play(
      spring(dragX, targetX, {
        stiffness: 320,
        damping: 30,
        velocity: velocityXPtPerSec,
        restDisplacement: 6,
        restVelocity: 60,
      }),
    );
    play(
      spring(dragY, targetY, {
        stiffness: 320,
        damping: 30,
        restDisplacement: 6,
        restVelocity: 60,
      }),
    );
    anim.finished.then(() => {
      if (gestureGen === myGen && pendingSwipe !== null) {
        settlePendingSwipe();
        dragX.set(0);
        dragY.set(0);
      }
    });
  }

  const cardAt = (offset: number) => {
    const cards = props.store.deckCards();
    return cards[(props.store.deckIndex() + offset) % cards.length]!;
  };

  return (
    <View style={{ flex: 1, backgroundColor: pal().bg }}>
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
          <Text style={{ fontSize: 18, fontWeight: "700", color: pal().ink }}>Card Stack Deck</Text>
          <Text style={{ fontSize: 11, color: pal().inkMuted }}>
            {`Top #${cardAt(0).id} · Swiped ${props.store.deckHistory().length} · Cancels ${props.store.deckCancelCount()} · Undos ${props.store.deckUndoCount()}`}
          </Text>
        </View>
        <ActionPill
          testID="card-stack-open-album-btn"
          label="Open Album →"
          accent={pal().accent}
          palette={pal()}
          filled
          onPress={() => props.store.navigate("stretchy-header")}
        />
      </View>

      {/* 3-Layer Peeking Card Stack */}
      <View style={{ flex: 1, alignItems: "center", justifyContent: "center", padding: 16 }}>
        <View style={{ width: 310, height: 390, position: "relative" }}>
          {/* 3rd card */}
          <View
            ref={(n) => {
              if (n) bindMotion(n, { scale: thirdScale, translateY: thirdY });
            }}
            pointerEvents="none"
            style={{
              position: "absolute",
              top: 0,
              left: 0,
              right: 0,
              bottom: 0,
              borderRadius: 24,
              overflow: "hidden",
              backgroundColor: pal().cardMuted,
              borderWidth: 0.5,
              borderColor: pal().border,
            }}
          />

          {/* 2nd card (peeks & scales up continuously as top card drags) */}
          <View
            ref={(n) => {
              if (n) bindMotion(n, { scale: secondScale, translateY: secondY });
            }}
            pointerEvents="none"
            style={{
              position: "absolute",
              top: 0,
              left: 0,
              right: 0,
              bottom: 0,
              borderRadius: 24,
              overflow: "hidden",
              backgroundColor: pal().card,
              borderWidth: 0.5,
              borderColor: pal().border,
            }}
          >
            <ArtworkCanvas seed={cardAt(1).id * 11} palette={cardAt(1).palette} width={310} height={240} />
            <View style={{ padding: 14, gap: 4 }}>
              <Text style={{ fontSize: 16, fontWeight: "700", color: pal().ink }}>{cardAt(1).title}</Text>
              <Text style={{ fontSize: 12, color: pal().inkMuted }}>{cardAt(1).region}</Text>
            </View>
          </View>

          {/* Interactive Top Card */}
          <View
            ref={(node) => {
              if (node) {
                bindMotion(node, {
                  translateX: dragX,
                  translateY: dragY,
                  rotate: topRotate,
                });
              }
              registerTarget("card-stack-top", node);
            }}
            testID="card-stack-top"
            dragClaim="free"
            onDragBegin={() => {
              gestureGen += 1;
              settlePendingSwipe();
              dragX.set(0);
              dragY.set(0);
              dragAccumX = 0;
              dragAccumY = 0;
            }}
            onDragBy={(dx, dy) => {
              dragAccumX += dx;
              dragAccumY += dy;
              dragX.set(dragAccumX);
              dragY.set(dragAccumY * 0.45);
            }}
            onDragEnd={(vx, vy) => {
              const x = dragX.get();
              const velX = dragVelocityToPerSec(vx);
              const velY = dragVelocityToPerSec(vy);
              if (x > 95 || velX > 480) {
                commitSwipe("right", velX);
              } else if (x < -95 || velX < -480) {
                commitSwipe("left", velX);
              } else {
                props.store.deckCancelCount.update((c) => c + 1);
                play(spring(dragX, 0, { stiffness: 380, damping: 24, velocity: velX }));
                play(spring(dragY, 0, { stiffness: 380, damping: 24, velocity: velY }));
              }
            }}
            style={{
              position: "absolute",
              top: 0,
              left: 0,
              right: 0,
              bottom: 0,
              borderRadius: 24,
              cornerSmoothing: true,
              overflow: "hidden",
              backgroundColor: pal().card,
              borderWidth: 1,
              borderColor: pal().border,
            }}
          >
            <View style={{ height: 240, position: "relative" }}>
              <ArtworkCanvas seed={cardAt(0).id * 11} palette={cardAt(0).palette} width={310} height={240} />
              {/* LIKE / NOPE stamps */}
              <View
                ref={(n) => {
                  if (n) bindMotion(n, { opacity: likeOpacity });
                }}
                style={{
                  position: "absolute",
                  top: 16,
                  left: 16,
                  paddingHorizontal: 10,
                  paddingVertical: 5,
                  borderRadius: 8,
                  borderWidth: 2,
                  borderColor: "#34c759",
                  backgroundColor: "rgba(52,199,89,0.22)",
                }}
              >
                <Text style={{ color: "#ffffff", fontSize: 13, fontWeight: "800" }}>LIKE</Text>
              </View>
              <View
                ref={(n) => {
                  if (n) bindMotion(n, { opacity: nopeOpacity });
                }}
                style={{
                  position: "absolute",
                  top: 16,
                  right: 16,
                  paddingHorizontal: 10,
                  paddingVertical: 5,
                  borderRadius: 8,
                  borderWidth: 2,
                  borderColor: "#ff3b30",
                  backgroundColor: "rgba(255,59,48,0.22)",
                }}
              >
                <Text style={{ color: "#ffffff", fontSize: 13, fontWeight: "800" }}>NOPE</Text>
              </View>
            </View>
            <View style={{ padding: 14, gap: 6 }}>
              <View style={{ flexDirection: "row", justifyContent: "space-between", alignItems: "center" }}>
                <Text style={{ fontSize: 17, fontWeight: "800", color: pal().ink }}>
                  {cardAt(0).title}
                </Text>
                <StatusTag label={`${cardAt(0).matchPct}% Match`} color={pal().green} />
              </View>
              <Text style={{ fontSize: 12, color: pal().inkSecondary }}>{cardAt(0).subtitle}</Text>
              <View style={{ flexDirection: "row", gap: 6, marginTop: 2 }}>
                <Each of={cardAt(0).tags}>
                  {(tag) => <StatusTag label={tag()} color={pal().accent} />}
                </Each>
              </View>
            </View>
          </View>
        </View>
      </View>

      {/* Bottom Floating Liquid Glass Action Dock */}
      <View style={{ alignItems: "center", paddingBottom: 16 }}>
        <Glass
          variant="regular"
          style={{
            flexDirection: "row",
            gap: 10,
            paddingHorizontal: 14,
            paddingVertical: 8,
            borderRadius: 999,
          }}
        >
          <ActionPill
            testID="card-stack-undo-btn"
            label="↺ Undo"
            accent={pal().orange}
            palette={pal()}
            onPress={() => {
              gestureGen += 1;
              settlePendingSwipe();
              props.store.undoDeckSwipe();
              dragX.set(-140);
              play(spring(dragX, 0, { stiffness: 340, damping: 24 }));
            }}
          />
          <ActionPill
            testID="card-stack-nope-btn"
            label="✕ Nope"
            accent={pal().red}
            palette={pal()}
            onPress={() => commitSwipe("left", -500)}
          />
          <ActionPill
            testID="card-stack-like-btn"
            label="♥ Like"
            accent={pal().green}
            palette={pal()}
            filled
            onPress={() => commitSwipe("right", 500)}
          />
        </Glass>
      </View>
    </View>
  );
}

export function CardStackMiniPreview(props: { active: boolean }): Child {
  const tx = motionValue(0);
  const rot = motionValue(0);
  let h1: { stop(): void } | null = null;
  let h2: { stop(): void } | null = null;
  effect(() => {
    h1?.stop();
    h2?.stop();
    h1 = play(spring(tx, props.active ? 14 : 0, { stiffness: 280, damping: 20 }));
    h2 = play(spring(rot, props.active ? 0.18 : 0, { stiffness: 280, damping: 20 }));
  });
  cleanup(() => {
    h1?.stop();
    h2?.stop();
    tx.dispose();
    rot.dispose();
  });

  return (
    <View style={{ flex: 1, alignItems: "center", justifyContent: "center", padding: 8 }}>
      <View
        style={{
          position: "absolute",
          width: 44,
          height: 62,
          borderRadius: 8,
          backgroundColor: "#fecaca",
          transform: "translateY(5px) scale(0.92)",
        }}
      />
      <View
        ref={(n) => {
          if (n) bindMotion(n, { translateX: tx, rotate: rot });
        }}
        style={{
          width: 44,
          height: 62,
          borderRadius: 8,
          backgroundColor: "#ef4444",
        }}
      />
    </View>
  );
}
