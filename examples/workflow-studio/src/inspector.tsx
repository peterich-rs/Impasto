import { createSignal, createTrackedEffect } from "solid-js";
import { Image, Text, type TextRun } from "@impasto/solid-renderer";
import {
  Button,
  Canvas,
  Field,
  Icon,
  ScrollArea,
  SelectableText,
  View,
  type CanvasController,
  type CanvasRenderingContext2D,
} from "@impasto/solid-ui";
import type { StudioNode, StudioWire } from "./model.ts";
import type { StageCamera } from "./wires-canvas.tsx";
import { HUD_SHADOW, RADII, STUDIO, iconCurve, iconSliders, iconType } from "./theme.ts";

interface MinimapSnapshot {
  nodes: readonly StudioNode[];
  wires: readonly StudioWire[];
  positions: readonly { x: number; y: number }[];
  camera: StageCamera;
  stageSize: { width: number; height: number };
  selectedId: number;
}

function paintMinimap(ctx: CanvasRenderingContext2D, snap: MinimapSnapshot, width: number, height: number) {
  let minX = 0;
  let minY = 0;
  let maxX = 1500;
  let maxY = 900;
  for (let i = 0; i < snap.nodes.length; i++) {
    const node = snap.nodes[i]!;
    const pos = snap.positions[i] ?? node;
    if (pos.x < minX) minX = pos.x;
    if (pos.y < minY) minY = pos.y;
    if (pos.x + node.width > maxX) maxX = pos.x + node.width;
    if (pos.y + node.height > maxY) maxY = pos.y + node.height;
  }
  const pad = 40;
  minX -= pad;
  minY -= pad;
  maxX += pad;
  maxY += pad;
  const spanX = Math.max(1, maxX - minX);
  const spanY = Math.max(1, maxY - minY);
  const scale = Math.min(width / spanX, height / spanY);
  const ox = (width - spanX * scale) * 0.5 - minX * scale;
  const oy = (height - spanY * scale) * 0.5 - minY * scale;

  ctx.save();
  ctx.translate(ox, oy);
  ctx.scale(scale, scale);

  for (const wire of snap.wires) {
    const a = snap.nodes[wire.fromNode];
    const b = snap.nodes[wire.toNode];
    const pa = snap.positions[wire.fromNode];
    const pb = snap.positions[wire.toNode];
    if (!a || !b || !pa || !pb) continue;
    const x0 = pa.x + a.width;
    const y0 = pa.y + 52;
    const x3 = pb.x;
    const y3 = pb.y + 52;
    const handle = Math.max(40, Math.abs(x3 - x0) * 0.45);
    ctx.lineWidth = 1.2 / scale;
    ctx.strokeStyle = wire.active ? "rgba(45, 212, 191, 0.55)" : "rgba(255, 255, 255, 0.16)";
    ctx.beginPath();
    ctx.moveTo(x0, y0);
    ctx.bezierCurveTo(x0 + handle, y0, x3 - handle, y3, x3, y3);
    ctx.stroke();
  }

  for (let i = 0; i < snap.nodes.length; i++) {
    const node = snap.nodes[i]!;
    const pos = snap.positions[i] ?? node;
    const isSelected = node.id === snap.selectedId;
    ctx.fillStyle = isSelected ? "rgba(45, 212, 191, 0.35)" : "rgba(255, 255, 255, 0.12)";
    ctx.strokeStyle = isSelected ? STUDIO.accent : "rgba(255, 255, 255, 0.25)";
    ctx.lineWidth = (isSelected ? 1.5 : 0.75) / scale;
    ctx.beginPath();
    ctx.roundRect(pos.x, pos.y, node.width, node.height, 14);
    ctx.fill();
    ctx.stroke();
  }

  // Camera frustum box
  const invZ = 1 / Math.max(0.25, snap.camera.zoom);
  const vx = -snap.camera.panX * invZ;
  const vy = -snap.camera.panY * invZ;
  const vw = snap.stageSize.width * invZ;
  const vh = snap.stageSize.height * invZ;
  ctx.lineWidth = 1.5 / scale;
  ctx.strokeStyle = STUDIO.wireAmber;
  ctx.beginPath();
  ctx.roundRect(vx, vy, vw, vh, 12);
  ctx.stroke();

  ctx.restore();
}

export function StageMinimap(props: {
  nodes: () => readonly StudioNode[];
  wires: () => readonly StudioWire[];
  positions: () => readonly { x: number; y: number }[];
  camera: () => StageCamera;
  stageSize: () => { width: number; height: number };
  selectedId: () => number;
}) {
  let controller: CanvasController | null = null;
  let snapshot: MinimapSnapshot | undefined;

  createTrackedEffect(() => {
    snapshot = {
      nodes: props.nodes(),
      wires: props.wires(),
      positions: props.positions(),
      camera: props.camera(),
      stageSize: props.stageSize(),
      selectedId: props.selectedId(),
    };
    controller?.invalidate();
  });

  return (
    <View
      style={{
        position: "absolute",
        left: 16,
        bottom: 16,
        width: 204,
        height: 128,
        padding: 10,
        gap: 6,
        borderRadius: RADII.well + 2,
        backdrop: 12,
        backgroundColor: "#16191FB8",
        borderWidth: 1,
        borderColor: STUDIO.hairlineStrong,
        boxShadow: HUD_SHADOW,
      }}
    >
      <View style={{ width: "100%", flexDirection: "row", justifyContent: "space-between", alignItems: "center" }}>
        <Text style={{ fontSize: 10, fontFamily: "Monospace", color: STUDIO.textSecondary }}>
          Stage map
        </Text>
        <Text style={{ fontSize: 10, fontFamily: "Monospace", color: STUDIO.accent }}>
          {`${Math.round(props.camera().zoom * 100)}%`}
        </Text>
      </View>
      <Canvas
        deferWhenOffscreen={false}
        style={{ width: "100%", flex: 1 }}
        controller={(ctrl) => {
          controller = ctrl;
        }}
        draw={(ctx, size) => {
          if (snapshot) paintMinimap(ctx, snapshot, size.width, size.height);
        }}
      />
    </View>
  );
}

export function StageHudOverlay(props: {
  nodeCount: () => number;
  wireCount: () => number;
  zoom: () => number;
  modeLabel: () => string;
}) {
  return (
    <View
      style={{
        position: "absolute",
        left: 16,
        top: 16,
        flexDirection: "row",
        alignItems: "center",
        gap: 14,
        paddingLeft: 14,
        paddingRight: 14,
        paddingTop: 8,
        paddingBottom: 8,
        borderRadius: RADII.well,
        backdrop: 14,
        backgroundColor: "#16191FB8",
        borderWidth: 1,
        borderColor: STUDIO.hairlineStrong,
        boxShadow: HUD_SHADOW,
      }}
    >
      <Text style={{ fontSize: 11, fontFamily: "Monospace", color: STUDIO.accent }}>
        {props.modeLabel()}
      </Text>
      <Text style={{ fontSize: 11, fontFamily: "Monospace", color: STUDIO.textSecondary }}>
        {`${props.nodeCount()} nodes`}
      </Text>
      <Text style={{ fontSize: 11, fontFamily: "Monospace", color: STUDIO.textSecondary }}>
        {`${props.wireCount()} cubic wires`}
      </Text>
      <Text style={{ fontSize: 11, fontFamily: "Monospace", color: STUDIO.textPrimary }}>
        {`${props.zoom().toFixed(2)}x`}
      </Text>
    </View>
  );
}

export function InspectorPanel(props: {
  selectedNode: () => StudioNode;
  titleValue: () => string;
  onTitleChange: (next: string) => void;
  compactText: () => boolean;
  onToggleCompact: () => void;
  textTick: () => number;
}) {
  const [cp1, setCp1] = createSignal({ x: 0.25, y: 0.1 });
  const [cp2, setCp2] = createSignal({ x: 0.72, y: 0.92 });
  let bezierCtrl: CanvasController | null = null;
  let bezierSnap: { p1: { x: number; y: number }; p2: { x: number; y: number } } = {
    p1: { x: 0.25, y: 0.1 },
    p2: { x: 0.72, y: 0.92 },
  };

  createTrackedEffect(() => {
    bezierSnap = { p1: cp1(), p2: cp2() };
    bezierCtrl?.invalidate();
  });

  const specimenRuns = (): TextRun[] => [
    { text: "Parley ", weight: 600, color: STUDIO.textPrimary },
    { text: "子像素排版", weight: 500, color: STUDIO.accent },
    { text: " + ", color: STUDIO.textMuted },
    {
      text: "GradientRun",
      weight: 600,
      gradient: {
        kind: "linear",
        from: [0, 0],
        to: [92, 0],
        stops: [
          { offset: 0, color: STUDIO.wireCyan },
          { offset: 1, color: STUDIO.wireAmber },
        ],
      },
    },
    { text: ` · العربية · rev.${props.textTick()}`, color: STUDIO.textSecondary, family: "Monospace" },
  ];

  const selectableSample = () =>
    `Node #${props.selectedNode().id + 1} (${props.selectedNode().kind}) — 亚像素字形缓存与双向文本排版测试 · tick ${props.textTick()}`;

  return (
    <View
      style={{
        width: 296,
        height: "100%",
        backgroundColor: STUDIO.bgChrome,
        borderWidth: 1,
        borderColor: STUDIO.hairline,
      }}
    >
      <ScrollArea style={{ flex: 1, width: "100%" }} contentProps={{ style: { padding: 16, gap: 16 } }}>
        {/* Section 1: Node Properties */}
        <View style={{ gap: 10 }}>
          <View style={{ flexDirection: "row", alignItems: "center", gap: 8 }}>
            <Icon asset={iconSliders} size={15} color={STUDIO.accent} />
            <Text style={{ fontSize: 13, fontWeight: 600, color: STUDIO.textPrimary }}>
              Node Inspector
            </Text>
          </View>
          <View
            style={{
              backgroundColor: STUDIO.bgCard,
              borderRadius: RADII.well,
              borderWidth: 1,
              borderColor: STUDIO.hairline,
              padding: 12,
              gap: 8,
            }}
          >
            <View style={{ flexDirection: "row", justifyContent: "space-between", alignItems: "center" }}>
              <Text style={{ fontSize: 11, fontFamily: "Monospace", color: STUDIO.textSecondary }}>
                {`#${props.selectedNode().id + 1} · ${props.selectedNode().kind}`}
              </Text>
              <Text style={{ fontSize: 11, fontFamily: "Monospace", color: props.selectedNode().accent }}>
                {props.selectedNode().metricValue}
              </Text>
            </View>
            <Field
              label="Node title field"
              value={props.titleValue()}
              placeholder="Node label"
              onChange={props.onTitleChange}
              labelProps={{ style: { color: STUDIO.textSecondary, fontSize: 11 } }}
              textProps={{ style: { color: STUDIO.textPrimary, fontSize: 12 } }}
              controlProps={{
                style: {
                  backgroundColor: STUDIO.bgInput,
                  borderColor: STUDIO.hairlineStrong,
                  borderRadius: RADII.control,
                },
              }}
            />
          </View>
        </View>

        {/* Section 2: Typography & Text Selection */}
        <View style={{ gap: 10 }}>
          <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between" }}>
            <View style={{ flexDirection: "row", alignItems: "center", gap: 8 }}>
              <Icon asset={iconType} size={15} color={STUDIO.wireCyan} />
              <Text style={{ fontSize: 13, fontWeight: 600, color: STUDIO.textPrimary }}>
                Typography
              </Text>
            </View>
            <Button
              size="compact"
              label={props.compactText() ? "Dense" : "Relaxed"}
              accessibilityLabel="Toggle compact text"
              style={{
                borderRadius: RADII.control,
                minHeight: 28,
                paddingLeft: 10,
                paddingRight: 10,
                backgroundColor: STUDIO.bgWell,
              }}
              labelProps={{ style: { fontSize: 11, color: STUDIO.textPrimary } }}
              onClick={props.onToggleCompact}
            />
          </View>
          <View
            style={{
              backgroundColor: STUDIO.bgCard,
              borderRadius: RADII.well,
              borderWidth: 1,
              borderColor: STUDIO.hairline,
              padding: 12,
              gap: 8,
            }}
          >
            <Text runs={specimenRuns()} style={{ fontSize: 12, lineHeight: 1.4 }} />
            <SelectableText
              style={{
                fontSize: props.compactText() ? 11 : 12,
                lineHeight: props.compactText() ? 1.3 : 1.5,
                color: STUDIO.textSecondary,
              }}
            >
              {selectableSample()}
            </SelectableText>
          </View>
        </View>

        {/* Section 3: Interactive Cubic Bezier Easing */}
        <View style={{ gap: 10 }}>
          <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between" }}>
            <View style={{ flexDirection: "row", alignItems: "center", gap: 8 }}>
              <Icon asset={iconCurve} size={15} color={STUDIO.wireAmber} />
              <Text style={{ fontSize: 13, fontWeight: 600, color: STUDIO.textPrimary }}>
                Cubic Easing
              </Text>
            </View>
            <Text style={{ fontSize: 10, fontFamily: "Monospace", color: STUDIO.textMuted }}>
              {`(${cp1().x.toFixed(2)}, ${cp1().y.toFixed(2)})`}
            </Text>
          </View>
          <View
            style={{
              backgroundColor: STUDIO.bgCard,
              borderRadius: RADII.well,
              borderWidth: 1,
              borderColor: STUDIO.hairline,
              padding: 10,
              gap: 8,
            }}
            onDragBy={(dx, dy) => {
              const clamp = (v: number) => Math.max(0.05, Math.min(0.95, v));
              setCp1((prev) => ({ x: clamp(prev.x + dx / 240), y: clamp(prev.y + dy / 110) }));
              setCp2((prev) => ({ x: clamp(prev.x - dx / 360), y: clamp(prev.y - dy / 220) }));
            }}
          >
            <Canvas
              deferWhenOffscreen={false}
              style={{ width: "100%", height: 112, borderRadius: RADII.control }}
              controller={(ctrl) => {
                bezierCtrl = ctrl;
              }}
              draw={(ctx, size) => {
                const { width: w, height: h } = size;
                ctx.fillStyle = STUDIO.bgInput;
                ctx.beginPath();
                ctx.roundRect(0, 0, w, h, RADII.control);
                ctx.fill();

                const pad = 12;
                const x0 = pad;
                const y0 = h - pad;
                const x3 = w - pad;
                const y3 = pad;
                const c1x = pad + bezierSnap.p1.x * (w - pad * 2);
                const c1y = pad + (1 - bezierSnap.p1.y) * (h - pad * 2);
                const c2x = pad + bezierSnap.p2.x * (w - pad * 2);
                const c2y = pad + (1 - bezierSnap.p2.y) * (h - pad * 2);

                ctx.lineWidth = 1;
                ctx.strokeStyle = "rgba(255,255,255,0.12)";
                ctx.beginPath();
                ctx.lineSegments(new Float64Array([x0, y0, c1x, c1y, x3, y3, c2x, c2y]));
                ctx.stroke();

                ctx.lineWidth = 2.4;
                ctx.lineCap = "round";
                ctx.strokeStyle = STUDIO.accent;
                ctx.beginPath();
                ctx.moveTo(x0, y0);
                ctx.bezierCurveTo(c1x, c1y, c2x, c2y, x3, y3);
                ctx.stroke();

                for (const [hx, hy, color] of [
                  [c1x, c1y, STUDIO.wireCyan],
                  [c2x, c2y, STUDIO.wireAmber],
                ] as const) {
                  ctx.fillStyle = color;
                  ctx.beginPath();
                  ctx.arc(hx, hy, 4, 0, Math.PI * 2);
                  ctx.fill();
                }
              }}
            />
          </View>
        </View>

        {/* Section 4: Texture & Scope Reference */}
        <View style={{ gap: 8 }}>
          <Text style={{ fontSize: 12, fontWeight: 600, color: STUDIO.textPrimary }}>
            Calibration Reference
          </Text>
          <View style={{ flexDirection: "row", gap: 8 }}>
            <View
              style={{
                flex: 1,
                height: 68,
                borderRadius: RADII.control,
                overflow: "hidden",
                backgroundColor: STUDIO.bgInput,
              }}
            >
              <Image source="asset:uv-grid.png" style={{ width: "100%", height: "100%", objectFit: "cover" }} />
            </View>
            <View
              style={{
                width: 68,
                height: 68,
                borderRadius: RADII.control,
                overflow: "hidden",
                backgroundColor: STUDIO.bgInput,
              }}
            >
              <Image source="asset:lut-wheel.png" style={{ width: "100%", height: "100%", objectFit: "contain" }} />
            </View>
          </View>
        </View>
      </ScrollArea>
    </View>
  );
}
