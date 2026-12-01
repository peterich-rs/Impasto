import { createTrackedEffect } from "solid-js";
import { Canvas, type CanvasController, type CanvasRenderingContext2D } from "@impasto/solid-ui";
import { cubicPoint, type StudioNode, type StudioWire } from "./model.ts";
import { STUDIO } from "./theme.ts";

export interface StageCamera {
  panX: number;
  panY: number;
  zoom: number;
}

interface WireDrawSnapshot {
  camera: StageCamera;
  selectedId: number;
  dashPhase: number;
  positions: readonly { x: number; y: number }[];
  nodes: readonly StudioNode[];
  wires: readonly StudioWire[];
}

function buildGridSegments(width: number, height: number, camera: StageCamera): {
  minor: Float64Array;
  major: Float64Array;
} {
  const step = 32;
  const invZoom = 1 / Math.max(0.25, camera.zoom);
  const left = Math.floor((-camera.panX * invZoom) / step) * step - step;
  const top = Math.floor((-camera.panY * invZoom) / step) * step - step;
  const right = left + width * invZoom + step * 3;
  const bottom = top + height * invZoom + step * 3;

  const minorList: number[] = [];
  const majorList: number[] = [];
  for (let x = left; x <= right; x += step) {
    const target = Math.round(x / step) % 4 === 0 ? majorList : minorList;
    target.push(x, top, x, bottom);
  }
  for (let y = top; y <= bottom; y += step) {
    const target = Math.round(y / step) % 4 === 0 ? majorList : minorList;
    target.push(left, y, right, y);
  }
  return {
    minor: new Float64Array(minorList),
    major: new Float64Array(majorList),
  };
}

function paintWires(ctx: CanvasRenderingContext2D, snap: WireDrawSnapshot, width: number, height: number) {
  ctx.save();
  ctx.translate(snap.camera.panX, snap.camera.panY);
  ctx.scale(snap.camera.zoom, snap.camera.zoom);

  const { minor, major } = buildGridSegments(width, height, snap.camera);
  if (minor.length > 0) {
    ctx.lineWidth = 1 / snap.camera.zoom;
    ctx.strokeStyle = STUDIO.gridMinor;
    ctx.beginPath();
    ctx.lineSegments(minor);
    ctx.stroke();
  }
  if (major.length > 0) {
    ctx.lineWidth = 1 / snap.camera.zoom;
    ctx.strokeStyle = STUDIO.gridMajor;
    ctx.beginPath();
    ctx.lineSegments(major);
    ctx.stroke();
  }

  // Calibration reticle & LUT watermark anchored in world space near origin
  ctx.globalAlpha = 0.22;
  ctx.drawImage("asset:lut-wheel.png", 18, 18, 36, 36);
  ctx.globalAlpha = 1;

  for (const wire of snap.wires) {
    const fromNode = snap.nodes[wire.fromNode];
    const toNode = snap.nodes[wire.toNode];
    if (!fromNode || !toNode) continue;
    const fromPos = snap.positions[wire.fromNode] ?? fromNode;
    const toPos = snap.positions[wire.toNode] ?? toNode;

    const outPort = fromNode.outputs[wire.fromPort] ?? fromNode.outputs[0];
    const inPort = toNode.inputs[wire.toPort] ?? toNode.inputs[0];
    const x0 = fromPos.x + fromNode.width;
    const y0 = fromPos.y + (outPort?.offsetY ?? 56);
    const x3 = toPos.x;
    const y3 = toPos.y + (inPort?.offsetY ?? 56);

    const dx = Math.abs(x3 - x0);
    const handle = Math.max(54, Math.min(180, dx * 0.48));
    const c1x = x0 + handle;
    const c1y = y0;
    const c2x = x3 - handle;
    const c2y = y3;

    const highlighted =
      wire.active || wire.fromNode === snap.selectedId || wire.toNode === snap.selectedId;

    if (highlighted) {
      ctx.save();
      ctx.globalAlpha = 0.18;
      ctx.lineWidth = 7;
      ctx.lineCap = "round";
      ctx.strokeStyle = wire.colorA;
      ctx.beginPath();
      ctx.moveTo(x0, y0);
      ctx.bezierCurveTo(c1x, c1y, c2x, c2y, x3, y3);
      ctx.stroke();
      ctx.restore();
    }

    const gradient = ctx.createLinearGradient(x0, y0, x3, y3);
    gradient.addColorStop(0, wire.colorA);
    gradient.addColorStop(0.55, STUDIO.accent);
    gradient.addColorStop(1, wire.colorB);

    ctx.lineCap = "round";
    ctx.lineWidth = highlighted ? 2.4 : 1.5;
    ctx.globalAlpha = highlighted ? 0.92 : 0.45;
    ctx.strokeStyle = gradient;
    ctx.setLineDash([]);
    ctx.beginPath();
    ctx.moveTo(x0, y0);
    ctx.bezierCurveTo(c1x, c1y, c2x, c2y, x3, y3);
    ctx.stroke();

    if (highlighted) {
      ctx.globalAlpha = 0.88;
      ctx.lineWidth = 1.6;
      ctx.strokeStyle = "#F8FAFC";
      ctx.setLineDash([8, 6]);
      ctx.lineDashOffset = -snap.dashPhase;
      ctx.beginPath();
      ctx.moveTo(x0, y0);
      ctx.bezierCurveTo(c1x, c1y, c2x, c2y, x3, y3);
      ctx.stroke();
      ctx.setLineDash([]);
    }

    // Port endpoint dots
    ctx.globalAlpha = 0.95;
    ctx.fillStyle = wire.colorA;
    ctx.beginPath();
    ctx.arc(x0, y0, 3.2, 0, Math.PI * 2);
    ctx.fill();
    ctx.fillStyle = wire.colorB;
    ctx.beginPath();
    ctx.arc(x3, y3, 3.2, 0, Math.PI * 2);
    ctx.fill();

    // Tangent-aligned throughput label on active/selected wires
    if (highlighted && (wire.id % 2 === 0 || wire.toNode === snap.selectedId)) {
      const mid = cubicPoint(x0, y0, c1x, c1y, c2x, c2y, x3, y3, 0.5);
      let angle = mid.angle;
      if (angle > Math.PI / 2) angle -= Math.PI;
      if (angle < -Math.PI / 2) angle += Math.PI;
      ctx.save();
      ctx.translate(mid.x, mid.y);
      ctx.rotate(angle);
      ctx.fillStyle = "rgba(15, 17, 21, 0.86)";
      ctx.beginPath();
      ctx.roundRect(-28, -9, 56, 18, 5);
      ctx.fill();
      ctx.lineWidth = 1;
      ctx.strokeStyle = "rgba(255, 255, 255, 0.14)";
      ctx.stroke();
      ctx.fillStyle = STUDIO.textPrimary;
      ctx.font = "10px Monospace";
      ctx.textAlign = "center";
      ctx.textBaseline = "middle";
      ctx.fillText(wire.bandwidth, 0, 0.5, 50);
      ctx.restore();
    }
  }

  ctx.globalAlpha = 1;
  ctx.restore();
}

export function WiresCanvas(props: {
  nodes: () => readonly StudioNode[];
  wires: () => readonly StudioWire[];
  positions: () => readonly { x: number; y: number }[];
  camera: () => StageCamera;
  selectedId: () => number;
  dashPhase: () => number;
}) {
  let controller: CanvasController | null = null;
  let snapshot: WireDrawSnapshot | undefined;

  createTrackedEffect(() => {
    snapshot = {
      nodes: props.nodes(),
      wires: props.wires(),
      positions: props.positions(),
      camera: props.camera(),
      selectedId: props.selectedId(),
      dashPhase: props.dashPhase(),
    };
    controller?.invalidate();
  });

  return (
    <Canvas
      deferWhenOffscreen={false}
      style={{
        position: "absolute",
        left: 0,
        top: 0,
        width: "100%",
        height: "100%",
      }}
      controller={(ctrl) => {
        controller = ctrl;
      }}
      draw={(ctx, size) => {
        if (snapshot) paintWires(ctx, snapshot, size.width, size.height);
      }}
    />
  );
}
