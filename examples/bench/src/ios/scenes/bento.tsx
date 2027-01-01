import {
  Canvas,
  cleanup,
  createAnimationLoop,
  effect,
  Scroll,
  Text,
  untracked,
  View,
  type Child,
  type FrameRatePolicy,
  type Node,
} from "impasto";
import { bindMotion, motionValue, play, spring } from "impasto/motion";
import { invalidateCanvas } from "impasto/canvas";
import { InsetCard } from "@impasto/glisse";
import { registerTarget } from "../gestures";
import type { BenchStore } from "../store";
import { paletteFor } from "../theme";
import { datasetCountsFor } from "../types";
import { ActionPill, MetricRingCanvas, StatusTag } from "../widgets";

const RANGES = ["Live", "1H", "24H", "7D"] as const;

export function BentoScene(props: { store: BenchStore }): Child {
  const pal = () => paletteFor(props.store.theme());
  const focusPop = motionValue(1);
  let waveCanvas: Node | null = null;
  let wavePhase = 0;

  // Partial-redraw benchmark: ONLY invalidates the single hero waveform Canvas while static Bento cards stay cached!
  const canvasHz = untracked(() => datasetCountsFor(props.store.stress()).canvasHz);
  const frameRate: FrameRatePolicy = canvasHz <= 30 ? "30" : "high";
  let loopCounted = false;

  const waveLoop = createAnimationLoop(
    (dtMs) => {
      wavePhase += dtMs * 0.004;
      if (waveCanvas) invalidateCanvas(waveCanvas);
      return true;
    },
    { frameRate },
  );
  waveLoop.start();
  if (waveLoop.running) {
    loopCounted = true;
    untracked(() => props.store.activeLoopCount.update((c) => c + 1));
  }

  cleanup(() => {
    waveLoop.stop();
    if (loopCounted) {
      loopCounted = false;
      props.store.activeLoopCount.update((c) => Math.max(0, c - 1));
    }
    focusPop.dispose();
  });

  const extraCards = () => {
    const count = Math.max(0, datasetCountsFor(props.store.stress()).bentoCards - 5);
    return Array.from({ length: count }, (_, i) => ({
      id: `bento-extra-${i}`,
      title: `Telemetry Tile #${i + 6}`,
      metric: `${(1.8 + (i % 5) * 0.4).toFixed(1)} ms`,
      sub: i % 2 === 0 ? "Partial redraw active" : "Atlas hit rate 98.4%",
      progress: 0.45 + (i % 5) * 0.11,
      color: i % 3 === 0 ? pal().accent : i % 3 === 1 ? pal().green : pal().purple,
    }));
  };

  function toggleFocus(id: string): void {
    props.store.bentoFocusedId.update((cur) => (cur === id ? null : id));
    focusPop.set(0.96);
    play(spring(focusPop, 1, { stiffness: 420, damping: 20 }));
  }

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
            <Text style={{ fontSize: 18, fontWeight: "700", color: pal().ink }}>
              Bento Activity Dashboard
            </Text>
            <Text style={{ fontSize: 11, color: pal().inkMuted }}>
              {`Range: ${props.store.bentoRange()} · Theme: ${props.store.theme()} · Target: ${props.store.formRefreshHz()}Hz`}
            </Text>
          </View>
          <View style={{ flexDirection: "row", gap: 6 }}>
            <ActionPill
              testID="bento-open-form-btn"
              label="Settings →"
              accent={pal().green}
              palette={pal()}
              onPress={() => props.store.navigate("form")}
            />
            <ActionPill
              testID="bento-open-card-stack-btn"
              label="Card Stack →"
              accent={pal().red}
              palette={pal()}
              filled
              onPress={() => props.store.navigate("card-stack")}
            />
          </View>
        </View>

        <View style={{ flexDirection: "row", gap: 6 }}>
          <Each of={RANGES}>
            {(range) => (
              <ActionPill
                testID={`bento-range-${range().toLowerCase()}`}
                label={range()}
                accent={pal().purple}
                palette={pal()}
                filled={props.store.bentoRange() === range()}
                onPress={() => props.store.bentoRange.set(range())}
              />
            )}
          </Each>
        </View>
      </View>

      <Scroll style={{ flex: 1, padding: 14 }}>
        <View style={{ gap: 12, paddingBottom: 32 }}>
          {/* Top Asymmetric Bento Row: 2x2 Hero Waveform + Stacked Side Metric Cards */}
          <View style={{ flexDirection: "row", gap: 10 }}>
            <View
              ref={(n) => {
                if (n) bindMotion(n, { scale: focusPop });
                registerTarget("bento-card-hero", n);
              }}
              testID="bento-card-hero"
              focusable
              role="button"
              accessibilityLabel="Frame pacing waveform card"
              onClick={() => toggleFocus("hero")}
              style={{ flex: 2 }}
            >
              <InsetCard
                style={{
                  padding: 12,
                  gap: 8,
                  borderWidth: props.store.bentoFocusedId() === "hero" ? 1.5 : 0.5,
                  borderColor:
                    props.store.bentoFocusedId() === "hero" ? pal().purple : pal().border,
                }}
              >
                <View style={{ flexDirection: "row", justifyContent: "space-between", alignItems: "center" }}>
                  <Text style={{ fontSize: 14, fontWeight: "700", color: pal().ink }}>
                    Frame Pacing Waveform
                  </Text>
                  <StatusTag label={props.store.bentoRange()} color={pal().purple} />
                </View>
                <Canvas
                  ref={(n) => {
                    waveCanvas = n;
                  }}
                  deferWhenOffscreen={false}
                  style={{ width: 320, height: 112 }}
                  draw={(ctx, s) => {
                    ctx.clearRect(0, 0, s.width, s.height);
                    const mult = props.store.bentoRange() === "24H" ? 1.6 : props.store.bentoRange() === "7D" ? 2.1 : 1.0;
                    ctx.strokeStyle = pal().purple;
                    ctx.lineWidth = 2.2;
                    ctx.beginPath();
                    for (let x = 0; x <= s.width; x += 6) {
                      const y =
                        s.height * 0.52 +
                        Math.sin(x * 0.035 * mult + wavePhase) * 26 +
                        Math.cos(x * 0.018 - wavePhase * 0.7) * 14;
                      if (x === 0) ctx.moveTo(x, y);
                      else ctx.lineTo(x, y);
                    }
                    ctx.stroke();
                  }}
                />
                <Text style={{ fontSize: 11, color: pal().inkMuted }}>
                  Only this Canvas invalidates per tick; neighboring Bento tiles stay cached.
                </Text>
              </InsetCard>
            </View>

            {/* Right column: 1x1 Ring + 1x1 Status */}
            <View style={{ flex: 1, gap: 10 }}>
              <InsetCard style={{ padding: 12, alignItems: "center", gap: 6 }}>
                <MetricRingCanvas
                  progress={0.84}
                  color={pal().green}
                  trackColor={pal().cardMuted}
                  size={68}
                  strokeWidth={7}
                />
                <Text style={{ fontSize: 13, fontWeight: "700", color: pal().ink }}>84% Goal</Text>
                <Text style={{ fontSize: 10, color: pal().inkMuted }}>Off-thread ratio</Text>
              </InsetCard>
              <InsetCard style={{ padding: 12, gap: 4 }}>
                <Text style={{ fontSize: 11, fontWeight: "700", color: pal().inkMuted }}>BRIGHTNESS</Text>
                <Text style={{ fontSize: 18, fontWeight: "800", color: pal().ink }}>
                  {`${Math.round(props.store.formBrightness() * 100)}%`}
                </Text>
                <Text style={{ fontSize: 10, color: pal().inkMuted }}>
                  {props.store.formAirplane() ? "Airplane Mode On" : "Synced with Form"}
                </Text>
              </InsetCard>
            </View>
          </View>

          {/* Second Row: Wide 2x1 Card + Compact 1x1 Card */}
          <View style={{ flexDirection: "row", gap: 10 }}>
            <InsetCard style={{ flex: 1.4, padding: 12, gap: 6 }}>
              <Text style={{ fontSize: 13, fontWeight: "700", color: pal().ink }}>
                Shared Cross-Page State Summary
              </Text>
              <Text style={{ fontSize: 12, color: pal().inkSecondary }}>
                {`Favorites: ${props.store.favoriteMediaIds().length} · Followed: ${props.store.followedIds().length} · Subtasks: ${props.store.pushCompletedSubtasks().length}/3`}
              </Text>
            </InsetCard>
            <InsetCard style={{ flex: 1, padding: 12, gap: 4 }}>
              <Text style={{ fontSize: 13, fontWeight: "700", color: pal().ink }}>GPU Budget</Text>
              <Text style={{ fontSize: 18, fontWeight: "800", color: pal().accent }}>
                {`${(1000 / Math.max(60, props.store.formRefreshHz())).toFixed(2)} ms`}
              </Text>
            </InsetCard>
          </View>

          {/* Extra Bento Cards (scaled in Heavy mode) */}
          <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 10 }}>
            <Each of={extraCards()}>
              {(card) => (
                <InsetCard style={{ width: 176, padding: 12, gap: 5 }}>
                  <Text style={{ fontSize: 12, fontWeight: "700", color: pal().ink }}>{card().title}</Text>
                  <Text style={{ fontSize: 16, fontWeight: "800", color: card().color }}>{card().metric}</Text>
                  <Text style={{ fontSize: 10, color: pal().inkMuted }}>{card().sub}</Text>
                </InsetCard>
              )}
            </Each>
          </View>
        </View>
      </Scroll>
    </View>
  );
}

export function BentoMiniPreview(props: { active: boolean }): Child {
  const sc = motionValue(1);
  let handle: { stop(): void } | null = null;
  effect(() => {
    handle?.stop();
    handle = play(spring(sc, props.active ? 1.06 : 1, { stiffness: 300, damping: 20 }));
  });
  cleanup(() => {
    handle?.stop();
    sc.dispose();
  });

  return (
    <View style={{ flex: 1, padding: 5, gap: 4 }}>
      <View style={{ flexDirection: "row", gap: 4, flex: 1 }}>
        <View
          ref={(n) => {
            if (n) bindMotion(n, { scale: sc });
          }}
          style={{ flex: 1.4, borderRadius: 6, backgroundColor: "#a855f7" }}
        />
        <View style={{ flex: 1, gap: 4 }}>
          <View style={{ flex: 1, borderRadius: 5, backgroundColor: "#e9d5ff" }} />
          <View style={{ flex: 1, borderRadius: 5, backgroundColor: "#cbd5e1" }} />
        </View>
      </View>
      <View style={{ height: 22, borderRadius: 5, backgroundColor: "#ddd6fe" }} />
    </View>
  );
}
