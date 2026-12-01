import { For, Show, createTrackedEffect } from "solid-js";
import { Image, Text, type TextRun } from "@impasto/solid-renderer";
import {
  Canvas,
  ColorFilter,
  Icon,
  RepaintBoundary,
  View,
  type CanvasController,
  type CanvasRenderingContext2D,
} from "@impasto/solid-ui";
import type { StudioNode } from "./model.ts";
import {
  CARD_SHADOW,
  CARD_SHADOW_ELEVATED,
  RADII,
  STUDIO,
  iconCurve,
  iconImage,
  iconLayers,
  iconType,
} from "./theme.ts";

const WARM_GRADE_MATRIX = [
  [1.12, 0.04, 0.0, 0.0, 0.02],
  [0.0, 0.98, 0.04, 0.0, 0.0],
  [0.0, 0.04, 0.9, 0.0, 0.03],
  [0.0, 0.0, 0.0, 1.0, 0.0],
] as const;

function iconFor(kind: StudioNode["kind"]) {
  switch (kind) {
    case "media":
      return iconImage;
    case "spline":
      return iconCurve;
    case "typography":
      return iconType;
    case "composite":
      return iconLayers;
  }
}

function paintSplinePreview(
  ctx: CanvasRenderingContext2D,
  width: number,
  height: number,
  seed: number,
  phase: number,
  accent: string,
) {
  ctx.fillStyle = STUDIO.bgInput;
  ctx.beginPath();
  ctx.roundRect(0, 0, width, height, RADII.control);
  ctx.fill();

  // Subtle horizontal + vertical calibration ticks
  const grid = new Float64Array([
    8, height * 0.25, width - 8, height * 0.25,
    8, height * 0.5, width - 8, height * 0.5,
    8, height * 0.75, width - 8, height * 0.75,
    width * 0.25, 6, width * 0.25, height - 6,
    width * 0.5, 6, width * 0.5, height - 6,
    width * 0.75, 6, width * 0.75, height - 6,
  ]);
  ctx.lineWidth = 1;
  ctx.strokeStyle = "rgba(255,255,255,0.06)";
  ctx.beginPath();
  ctx.lineSegments(grid);
  ctx.stroke();

  // Reference diagonal dash
  ctx.setLineDash([4, 4]);
  ctx.strokeStyle = "rgba(155, 163, 178, 0.35)";
  ctx.beginPath();
  ctx.moveTo(10, height - 10);
  ctx.lineTo(width - 10, 10);
  ctx.stroke();
  ctx.setLineDash([]);

  const wobble = Math.sin(phase * 0.08 + seed) * 10;
  const p0x = 10;
  const p0y = height - 12;
  const p1x = width * 0.5;
  const p1y = height * 0.45 + wobble * 0.5;
  const p2x = width - 10;
  const p2y = 12;

  const c1x = width * 0.24;
  const c1y = height - 14 - wobble;
  const c2x = width * 0.36;
  const c2y = 18 + wobble * 0.6;
  const c3x = width * 0.66;
  const c3y = height - 20 - wobble * 0.4;
  const c4x = width * 0.82;
  const c4y = 14 + wobble * 0.25;

  // Gradient filled area beneath the Bezier response curve
  const area = ctx.createLinearGradient(0, 10, 0, height - 10);
  area.addColorStop(0, "rgba(45, 212, 191, 0.34)");
  area.addColorStop(1, "rgba(45, 212, 191, 0.02)");
  ctx.fillStyle = area;
  ctx.beginPath();
  ctx.moveTo(p0x, height - 8);
  ctx.lineTo(p0x, p0y);
  ctx.bezierCurveTo(c1x, c1y, c2x, c2y, p1x, p1y);
  ctx.bezierCurveTo(c3x, c3y, c4x, c4y, p2x, p2y);
  ctx.lineTo(p2x, height - 8);
  ctx.closePath();
  ctx.fill();

  // Cubic Bezier stroke
  ctx.lineWidth = 2;
  ctx.lineCap = "round";
  ctx.strokeStyle = accent;
  ctx.beginPath();
  ctx.moveTo(p0x, p0y);
  ctx.bezierCurveTo(c1x, c1y, c2x, c2y, p1x, p1y);
  ctx.bezierCurveTo(c3x, c3y, c4x, c4y, p2x, p2y);
  ctx.stroke();

  // Tangent handle lines + anchor dots
  ctx.lineWidth = 1;
  ctx.strokeStyle = "rgba(245, 158, 11, 0.55)";
  ctx.beginPath();
  ctx.lineSegments(new Float64Array([p0x, p0y, c1x, c1y, p1x, p1y, c2x, c2y, p1x, p1y, c3x, c3y, p2x, p2y, c4x, c4y]));
  ctx.stroke();

  for (const [hx, hy] of [[c1x, c1y], [c2x, c2y], [c3x, c3y], [c4x, c4y]] as const) {
    ctx.fillStyle = STUDIO.wireAmber;
    ctx.beginPath();
    ctx.arc(hx, hy, 2.5, 0, Math.PI * 2);
    ctx.fill();
  }

  ctx.fillStyle = STUDIO.textSecondary;
  ctx.font = "9px Monospace";
  ctx.textAlign = "left";
  ctx.textBaseline = "top";
  ctx.fillText(`γ ${(1.8 + seed * 0.07).toFixed(2)}`, 10, 6, 60);
}

function SplineBody(props: { seed: number; accent: string; phase: () => number }) {
  let controller: CanvasController | null = null;
  let currentPhase = 0;

  createTrackedEffect(() => {
    currentPhase = props.phase();
    controller?.invalidate();
  });

  return (
    <Canvas
      deferWhenOffscreen={false}
      style={{ width: "100%", height: 84, borderRadius: RADII.control }}
      controller={(ctrl) => {
        controller = ctrl;
      }}
      draw={(ctx, size) => {
        paintSplinePreview(ctx, size.width, size.height, props.seed, currentPhase, props.accent);
      }}
    />
  );
}

export function StudioNodeCard(props: {
  node: StudioNode;
  position: () => { x: number; y: number };
  selected: () => boolean;
  compactText: () => boolean;
  textTick: () => number;
  splinePhase: () => number;
  customTitle: () => string | undefined;
  onSelect: () => void;
  onDragBy: (dx: number, dy: number) => void;
}) {
  const titleText = () => props.customTitle() ?? props.node.title;

  const richRuns = (): TextRun[] => {
    const tick = props.textTick();
    const token = tick > 0 ? ` · Δ${tick % 100}` : "";
    return [
      { text: "Shaper ", color: STUDIO.textSecondary, weight: 400, family: "Sans" },
      {
        text: "Parley+CJK",
        weight: 600,
        family: "Sans",
        gradient: {
          kind: "linear",
          from: [0, 0],
          to: [88, 0],
          stops: [
            { offset: 0, color: STUDIO.accent },
            { offset: 1, color: STUDIO.wireCyan },
          ],
        },
      },
      { text: " · ", color: STUDIO.textMuted },
      { text: "legacy", color: STUDIO.textMuted, lineThrough: true, family: "Monospace" },
      { text: ` v2${token}`, color: STUDIO.wireAmber, underline: true, weight: 500, family: "Monospace" },
    ];
  };

  const multilingualBody = () => {
    const tick = props.textTick();
    const frameTag = tick > 0 ? ` [#${tick}]` : "";
    return `多语言混排${frameTag}：亚像素字形定位与省略截断 · معالجة النصوص · 120Hz`;
  };

  return (
    <RepaintBoundary
      accessibilityLabel={`Node card ${props.node.id + 1}`}
      onPress={props.onSelect}
      onDragBy={props.onDragBy}
      style={{
        position: "absolute",
        left: 0,
        top: 0,
        width: props.node.width,
        minHeight: props.node.height,
        translateX: props.position().x,
        translateY: props.position().y,
        backgroundColor: props.selected() ? STUDIO.bgCardHover : STUDIO.bgCard,
        borderRadius: RADII.card,
        borderCurve: 4,
        borderWidth: props.selected() ? 1.5 : 1,
        borderColor: props.selected() ? props.node.accent : STUDIO.hairline,
        boxShadow: props.selected() ? CARD_SHADOW_ELEVATED : CARD_SHADOW,
        padding: 12,
        gap: 8,
        cursor: "grab",
      }}
    >
      {/* Card header */}
      <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
        <View style={{ flexDirection: "row", alignItems: "center", gap: 8, flex: 1, minWidth: 0 }}>
          <View
            style={{
              width: 24,
              height: 24,
              borderRadius: RADII.control,
              backgroundColor: STUDIO.bgWell,
              alignItems: "center",
              justifyContent: "center",
            }}
          >
            <Icon asset={iconFor(props.node.kind)} size={14} color={props.node.accent} />
          </View>
          <View style={{ flex: 1, minWidth: 0, gap: 2 }}>
            <Text
              style={{
                fontSize: 12,
                fontWeight: 600,
                color: STUDIO.textPrimary,
                maxLines: 1,
                textOverflow: "ellipsis",
              }}
            >
              {titleText()}
            </Text>
            <Text
              style={{
                fontSize: 10,
                fontFamily: "Monospace",
                color: STUDIO.textMuted,
                maxLines: 1,
                textOverflow: "ellipsis",
              }}
            >
              {props.node.subtitle}
            </Text>
          </View>
        </View>
        <View
          style={{
            paddingLeft: 6,
            paddingRight: 6,
            paddingTop: 2,
            paddingBottom: 2,
            borderRadius: 4,
            backgroundColor: STUDIO.bgWell,
          }}
        >
          <Text style={{ fontSize: 10, fontFamily: "Monospace", color: props.node.accent }}>
            {`S${props.node.stage + 1}`}
          </Text>
        </View>
      </View>

      {/* Node body by archetype */}
      <Show when={props.node.kind === "media"}>
        <View style={{ gap: 8 }}>
          <View
            style={{
              width: "100%",
              height: 80,
              borderRadius: RADII.well,
              overflow: "hidden",
              backgroundColor: STUDIO.bgInput,
              borderWidth: 1,
              borderColor: STUDIO.hairline,
            }}
          >
            <Image
              source={props.node.imageSource}
              style={{ width: "100%", height: "100%", objectFit: "cover" }}
            />
          </View>
          <View style={{ flexDirection: "row", alignItems: "center", gap: 8 }}>
            <View
              style={{
                width: 44,
                height: 28,
                borderRadius: RADII.control,
                overflow: "hidden",
                backgroundColor: STUDIO.bgInput,
              }}
            >
              <Image
                source={props.node.secondaryHash}
                style={{ width: "100%", height: "100%", objectFit: "cover" }}
              />
            </View>
            <View style={{ flex: 1, minWidth: 0, gap: 2 }}>
              <Text style={{ fontSize: 10, fontFamily: "Monospace", color: STUDIO.textSecondary, maxLines: 1 }}>
                {props.node.imageSource.replace(/^asset:/, "")}
              </Text>
              <Text style={{ fontSize: 10, fontFamily: "Monospace", color: STUDIO.textMuted, maxLines: 1 }}>
                {props.node.metricValue}
              </Text>
            </View>
          </View>
        </View>
      </Show>

      <Show when={props.node.kind === "spline"}>
        <View style={{ gap: 8 }}>
          <SplineBody
            seed={props.node.curveSeed}
            accent={props.node.accent}
            phase={props.splinePhase}
          />
          <View style={{ flexDirection: "row", justifyContent: "space-between", alignItems: "center" }}>
            <Text style={{ fontSize: 10, fontFamily: "Monospace", color: STUDIO.textMuted }}>
              Bezier C2 · 60pt
            </Text>
            <Text style={{ fontSize: 10, fontFamily: "Monospace", color: STUDIO.wireAmber }}>
              {props.node.metricDelta}
            </Text>
          </View>
        </View>
      </Show>

      <Show when={props.node.kind === "typography"}>
        <View
          style={{
            backgroundColor: STUDIO.bgWell,
            borderRadius: RADII.well,
            padding: 10,
            gap: 6,
          }}
        >
          <Text
            runs={richRuns()}
            style={{ fontSize: 11, lineHeight: 1.35, color: STUDIO.textPrimary }}
          />
          <Text
            style={{
              fontSize: props.compactText() ? 10 : 11,
              lineHeight: props.compactText() ? 1.25 : 1.45,
              color: STUDIO.textSecondary,
              maxLines: props.compactText() ? 2 : 3,
              textOverflow: "ellipsis",
            }}
          >
            {multilingualBody()}
          </Text>
        </View>
      </Show>

      <Show when={props.node.kind === "composite"}>
        <View style={{ gap: 8 }}>
          <View style={{ flexDirection: "row", alignItems: "center", gap: 8 }}>
            <View
              style={{
                width: 48,
                height: 48,
                borderRadius: 24,
                overflow: "hidden",
                borderWidth: 1,
                borderColor: STUDIO.hairlineStrong,
              }}
            >
              <ColorFilter matrix={WARM_GRADE_MATRIX} style={{ width: "100%", height: "100%" }}>
                <Image
                  source="asset:portrait-card.png"
                  style={{ width: "100%", height: "100%", objectFit: "cover" }}
                />
              </ColorFilter>
            </View>
            <View style={{ flex: 1, minWidth: 0, gap: 4 }}>
              <Text style={{ fontSize: 15, fontWeight: 600, fontFamily: "Monospace", color: STUDIO.textPrimary }}>
                {props.node.metricValue}
              </Text>
              <Text style={{ fontSize: 10, fontFamily: "Monospace", color: STUDIO.accent }}>
                {`${props.node.metricDelta} vs baseline`}
              </Text>
            </View>
          </View>
          <View
            style={{
              height: 24,
              borderRadius: RADII.control,
              backgroundColor: STUDIO.bgInput,
              paddingLeft: 8,
              paddingRight: 8,
              flexDirection: "row",
              alignItems: "center",
              justifyContent: "space-between",
            }}
          >
            <Text style={{ fontSize: 10, fontFamily: "Monospace", color: STUDIO.textMuted }}>
              RGBA16 · Premult
            </Text>
            <Text style={{ fontSize: 10, fontFamily: "Monospace", color: STUDIO.wireRose }}>
              Locked
            </Text>
          </View>
        </View>
      </Show>

      {/* Footer ports summary */}
      <View
        style={{
          flexDirection: "row",
          justifyContent: "space-between",
          alignItems: "center",
          paddingTop: 4,
          borderWidth: 0,
        }}
      >
        <View style={{ flexDirection: "row", gap: 6 }}>
          <For each={props.node.inputs}>
            {(port) => (
              <View style={{ flexDirection: "row", alignItems: "center", gap: 4 }}>
                <View style={{ width: 6, height: 6, borderRadius: 3, backgroundColor: port.color }} />
                <Text style={{ fontSize: 9, fontFamily: "Monospace", color: STUDIO.textMuted }}>
                  {port.label}
                </Text>
              </View>
            )}
          </For>
        </View>
        <View style={{ flexDirection: "row", gap: 6 }}>
          <For each={props.node.outputs}>
            {(port) => (
              <View style={{ flexDirection: "row", alignItems: "center", gap: 4 }}>
                <Text style={{ fontSize: 9, fontFamily: "Monospace", color: STUDIO.textMuted }}>
                  {port.label}
                </Text>
                <View style={{ width: 6, height: 6, borderRadius: 3, backgroundColor: port.color }} />
              </View>
            )}
          </For>
        </View>
      </View>
    </RepaintBoundary>
  );
}
