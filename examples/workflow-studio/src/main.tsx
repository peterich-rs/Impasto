import { For, createMemo, createSignal, createTrackedEffect, onCleanup } from "solid-js";
import { Text, boot, onFrame, scene, useNodeRect, type NodeHandle } from "@impasto/solid-renderer";
import {
  Button,
  Icon,
  OverlayRoot,
  View,
  installThemePort,
  type PlatformSnapshot,
} from "@impasto/solid-ui";
import { createStudioGraph, type StudioMode, type StudioTier } from "./model.ts";
import { WiresCanvas, type StageCamera } from "./wires-canvas.tsx";
import { StudioNodeCard } from "./node-card.tsx";
import { InspectorPanel, StageHudOverlay, StageMinimap } from "./inspector.tsx";
import { RADII, STUDIO, iconGraph, iconPause, iconPlay } from "./theme.ts";

declare const __STUDIO_INITIAL_TIER__: string | undefined;
declare const __STUDIO_INITIAL_MODE__: string | undefined;

function initialTier(): StudioTier {
  if (typeof __STUDIO_INITIAL_TIER__ !== "undefined") {
    if (__STUDIO_INITIAL_TIER__ === "2x" || __STUDIO_INITIAL_TIER__ === "4x") {
      return __STUDIO_INITIAL_TIER__;
    }
  }
  return "1x";
}

function initialMode(): StudioMode {
  if (typeof __STUDIO_INITIAL_MODE__ !== "undefined") {
    const candidate = __STUDIO_INITIAL_MODE__;
    if (
      candidate === "bezier" ||
      candidate === "camera" ||
      candidate === "typography" ||
      candidate === "tour"
    ) {
      return candidate;
    }
  }
  return "interactive";
}

const settingsHost = scene as unknown as {
  settings(): PlatformSnapshot;
  onSettings(fn: (snap: PlatformSnapshot) => void): number;
  offSettings(id: number): void;
};

const darkSnapshot = (snap: PlatformSnapshot): PlatformSnapshot => ({
  ...snap,
  brightness: "dark",
});

installThemePort({
  settings: () => darkSnapshot(settingsHost.settings()),
  onSettings: (fn) => settingsHost.onSettings((snap) => fn(darkSnapshot(snap))),
  offSettings: (id) => settingsHost.offSettings(id),
});

function clampZoom(value: number): number {
  return Math.max(0.5, Math.min(1.85, value));
}

function WorkflowStudioApp() {
  const [tier, setTier] = createSignal<StudioTier>(initialTier());
  const [mode, setMode] = createSignal<StudioMode>(initialMode());
  const [selectedId, setSelectedId] = createSignal(1);
  const [compactText, setCompactText] = createSignal(false);
  const [camera, setCamera] = createSignal<StageCamera>({ panX: 20, panY: 20, zoom: 0.92 });
  const [dashPhase, setDashPhase] = createSignal(0);
  const [splinePhase, setSplinePhase] = createSignal(0);
  const [textTick, setTextTick] = createSignal(0);
  const [stageNode, setStageNode] = createSignal<NodeHandle | null>(null);
  const stageRect = useNodeRect(stageNode);
  const stageSize = createMemo(() => {
    const { w, h } = stageRect();
    return w > 0 && h > 0 ? { width: w, height: h } : { width: 1120, height: 840 };
  });
  const [titles, setTitles] = createSignal<Record<number, string>>({});

  const graph = createMemo(() => createStudioGraph(tier()));
  const [positions, setPositions] = createSignal<{ x: number; y: number }[]>([]);

  createTrackedEffect(() => {
    const next = graph();
    setPositions(next.nodes.map((n) => ({ x: n.x, y: n.y })));
    setSelectedId(Math.min(1, Math.max(0, next.nodes.length - 1)));
  });

  // Register onFrame only while an automated choreography is active so interactive idle stays at 0 wakeups.
  createTrackedEffect(() => {
    const activeMode = mode();
    if (activeMode === "interactive") return;

    let frame = 0;
    const stop = onFrame(() => {
      frame += 1;
      const t = frame * 0.055;
      setDashPhase((frame * 2.2) % 280);
      setSplinePhase(frame);

      if (activeMode === "bezier" || activeMode === "tour") {
        const baseNodes = graph().nodes;
        setPositions(
          baseNodes.map((node, index) => {
            if (!node.hubAnimated) return { x: node.x, y: node.y };
            const phase = t + index * 0.7;
            return {
              x: node.x + Math.sin(phase) * 38,
              y: node.y + Math.cos(phase * 1.3) * 28,
            };
          }),
        );
      }

      if (activeMode === "camera" || activeMode === "tour") {
        setCamera({
          panX: -40 + Math.sin(t * 0.55) * 90,
          panY: -12 + Math.cos(t * 0.45) * 65,
          zoom: clampZoom(0.92 + Math.sin(t * 0.7) * 0.24),
        });
      }

      if (activeMode === "typography" || activeMode === "tour") {
        setTextTick(frame);
        if (activeMode === "typography" && frame % 12 === 0) {
          setCompactText((prev) => !prev);
        }
      }
      scene.requestFrame();
    });
    scene.requestFrame();
    onCleanup(stop);
  });

  const selectedNode = createMemo(() => {
    const list = graph().nodes;
    return list[selectedId()] ?? list[0]!;
  });

  const dragNode = (id: number, dx: number, dy: number) => {
    const zoom = camera().zoom;
    setPositions((prev) =>
      prev.map((pos, idx) => (idx === id ? { x: pos.x + dx / zoom, y: pos.y + dy / zoom } : pos)),
    );
  };

  return (
    <View
      style={{
        width: "100%",
        height: "100%",
        flexDirection: "column",
        backgroundColor: STUDIO.bgStage,
      }}
    >
      {/* Top Studio Bar */}
      <View
        style={{
          height: 52,
          paddingLeft: 16,
          paddingRight: 16,
          flexDirection: "row",
          alignItems: "center",
          justifyContent: "space-between",
          backgroundColor: STUDIO.bgChrome,
          borderWidth: 1,
          borderColor: STUDIO.hairline,
        }}
      >
        <View style={{ flexDirection: "row", alignItems: "center", gap: 10 }}>
          <View
            style={{
              width: 28,
              height: 28,
              borderRadius: RADII.control,
              backgroundColor: STUDIO.bgWell,
              alignItems: "center",
              justifyContent: "center",
            }}
          >
            <Icon asset={iconGraph} size={16} color={STUDIO.accent} />
          </View>
          <Text style={{ fontSize: 14, fontWeight: 600, color: STUDIO.textPrimary }}>
            Kinetix Studio
          </Text>
          <Text style={{ fontSize: 11, fontFamily: "Monospace", color: STUDIO.textMuted }}>
            2D Node Compositor
          </Text>
        </View>

        {/* Tier & Mode Controls */}
        <View style={{ flexDirection: "row", alignItems: "center", gap: 6 }}>
          <For each={["1x", "2x", "4x"] as const}>
            {(item) => (
              <Button
                size="compact"
                variant="secondary" active={tier() === item}
                label={item}
                accessibilityLabel={`Tier ${item}`}
                style={{
                  borderRadius: 8,
                  minHeight: 30,
                  paddingLeft: 10,
                  paddingRight: 10,
                  backgroundColor: STUDIO.bgWell,
                  _selected: { backgroundColor: STUDIO.accent },
                }}
                labelProps={{
                  style: {
                    fontSize: 12,
                    fontWeight: 500,
                    color: tier() === item ? STUDIO.bgStage : STUDIO.textSecondary,
                  },
                }}
                onClick={() => setTier(item)}
              />
            )}
          </For>
          <View style={{ width: 1, height: 18, backgroundColor: STUDIO.hairlineStrong, marginLeft: 4, marginRight: 4 }} />
          <For
            each={[
              ["interactive", "Interactive"],
              ["bezier", "Bezier"],
              ["camera", "Camera"],
              ["typography", "Typography"],
              ["tour", "Tour"],
            ] as const}
          >
            {([id, label]) => (
              <Button
                size="compact"
                variant="secondary" active={mode() === id}
                label={label}
                accessibilityLabel={`Mode ${label}`}
                style={{
                  borderRadius: 8,
                  minHeight: 30,
                  paddingLeft: 10,
                  paddingRight: 10,
                  backgroundColor: STUDIO.bgWell,
                  _selected: { backgroundColor: STUDIO.accent },
                }}
                labelProps={{
                  style: {
                    fontSize: 12,
                    fontWeight: 500,
                    color: mode() === id ? STUDIO.bgStage : STUDIO.textSecondary,
                  },
                }}
                icon={
                  id === "tour" ? (
                    <Icon
                      asset={mode() === "tour" ? iconPause : iconPlay}
                      size={12}
                      color={mode() === "tour" ? STUDIO.bgStage : STUDIO.textSecondary}
                    />
                  ) : undefined
                }
                onClick={() => setMode(id)}
              />
            )}
          </For>
        </View>
      </View>

      {/* Workspace Split: Interactive Stage + Right Inspector */}
      <View style={{ flex: 1, flexDirection: "row", minHeight: 0 }}>
        <View
          ref={setStageNode}
          accessibilityLabel="Workflow stage"
          onDragBy={(dx, dy) => {
            setCamera((prev) => ({ ...prev, panX: prev.panX + dx, panY: prev.panY + dy }));
          }}
          onWheel={(dx, dy) => {
            setCamera((prev) => {
              if (Math.abs(dy) > Math.abs(dx) * 1.5 && Math.abs(dy) > 2) {
                return { ...prev, zoom: clampZoom(prev.zoom * (1 - dy * 0.0018)) };
              }
              return { ...prev, panX: prev.panX - dx, panY: prev.panY - dy };
            });
          }}
          onZoom={(scale) => {
            setCamera((prev) => ({ ...prev, zoom: clampZoom(prev.zoom * scale) }));
          }}
          style={{
            flex: 1,
            height: "100%",
            position: "relative",
            overflow: "hidden",
            backgroundColor: STUDIO.bgStage,
          }}
        >
          {/* Background Grid + Cubic Bezier Wires Canvas */}
          <WiresCanvas
            nodes={() => graph().nodes}
            wires={() => graph().wires}
            positions={positions}
            camera={camera}
            selectedId={selectedId}
            dashPhase={dashPhase}
          />

          {/* Camera-transformed Node Cards Layer */}
          <View
            style={{
              position: "absolute",
              left: 0,
              top: 0,
              width: "100%",
              height: "100%",
              transformOriginX: 0,
              transformOriginY: 0,
              translateX: camera().panX,
              translateY: camera().panY,
              scaleX: camera().zoom,
              scaleY: camera().zoom,
            }}
          >
            <For each={graph().nodes}>
              {(node, index) => (
                <StudioNodeCard
                  node={node}
                  position={() => positions()[index()] ?? { x: node.x, y: node.y }}
                  selected={() => selectedId() === node.id}
                  compactText={compactText}
                  textTick={textTick}
                  splinePhase={splinePhase}
                  customTitle={() => titles()[node.id]}
                  onSelect={() => setSelectedId(node.id)}
                  onDragBy={(dx, dy) => dragNode(node.id, dx, dy)}
                />
              )}
            </For>
          </View>

          <StageHudOverlay
            nodeCount={() => graph().nodes.length}
            wireCount={() => graph().wires.length}
            zoom={() => camera().zoom}
            modeLabel={() => `${mode()[0]!.toUpperCase()}${mode().slice(1)} · ${tier()}`}
          />
          <StageMinimap
            nodes={() => graph().nodes}
            wires={() => graph().wires}
            positions={positions}
            camera={camera}
            stageSize={stageSize}
            selectedId={selectedId}
          />
        </View>

        <InspectorPanel
          selectedNode={selectedNode}
          titleValue={() => titles()[selectedNode().id] ?? selectedNode().title}
          onTitleChange={(next) => {
            const id = selectedNode().id;
            setTitles((prev) => ({ ...prev, [id]: next }));
          }}
          compactText={compactText}
          onToggleCompact={() => setCompactText((prev) => !prev)}
          textTick={textTick}
        />
      </View>
    </View>
  );
}

boot(() => (
  <OverlayRoot>
    <WorkflowStudioApp />
  </OverlayRoot>
));
