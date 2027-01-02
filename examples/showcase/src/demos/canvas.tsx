import {
  Canvas,
  createAnimationLoop,
  signal,
  Text,
  View,
  type CanvasRenderingContext2D,
  type Node,
  type Point,
} from "impasto";
import { invalidateCanvas, Path2D } from "impasto/canvas";
import markVector from "../../assets/mark.svg";
import { ActionButton, Card, Chip, PageHeader, Section, usePalette } from "../components/chrome";

const SERIES = [18, 26, 22, 34, 41, 37, 48, 52, 44, 61, 58, 66];

export function CanvasDemo() {
  const palette = usePalette();
  const playing = signal(false);
  const presetPhase = signal(0.35);
  const composite = signal<"source-over" | "multiply" | "screen" | "destination-out">("multiply");
  const strokes = signal<readonly (readonly Point[])[]>([]);
  let gaugeNode: Node | null = null;
  let starNode: Node | null = null;
  let drawing: Point[] | null = null;
  let elapsed = 0;
  let livePhase = 0.35;

  const redrawAnimatedCanvases = () => {
    if (gaugeNode) invalidateCanvas(gaugeNode);
    if (starNode) invalidateCanvas(starNode);
  };

  // Shared FrameClock loop + targeted invalidateCanvas (zero signal churn, no GlobalFrameHook).
  const sweepLoop = createAnimationLoop(
    (dtMs) => {
      elapsed += dtMs > 0 ? dtMs : 16.67;
      livePhase = 0.5 + 0.45 * Math.sin(elapsed / 550);
      redrawAnimatedCanvases();
      return true;
    },
    { maxDtMs: 50, frameRate: "high", respectReduceMotion: true },
  );

  const togglePlay = () => {
    const next = !playing();
    playing.set(next);
    if (next) sweepLoop.start();
    else sweepLoop.stop();
  };

  const setPreset = (value: number) => {
    livePhase = value;
    presetPhase.set(value);
    redrawAnimatedCanvases();
  };

  const starPath = new Path2D("M 30 4 L 37 20 L 54 22 L 41 34 L 44 51 L 30 43 L 16 51 L 19 34 L 6 22 L 23 20 Z");

  const drawGauge = (ctx: CanvasRenderingContext2D, width: number, height: number) => {
    const p = palette();
    const cx = width / 2;
    const cy = height - 18;
    const r = Math.min(width * 0.36, height * 0.72);
    const val = livePhase;

    ctx.lineWidth = 10;
    ctx.lineCap = "round";
    ctx.strokeStyle = p.surfaceAlt;
    ctx.beginPath();
    ctx.arc(cx, cy, r, Math.PI, 2 * Math.PI);
    ctx.stroke();

    const grad = ctx.createLinearGradient(cx - r, cy, cx + r, cy);
    grad.addColorStop(0, "#0969da");
    grad.addColorStop(0.5, "#1a7f37");
    grad.addColorStop(1, "#f59e0b");
    ctx.strokeStyle = grad;
    ctx.beginPath();
    ctx.arc(cx, cy, r, Math.PI, Math.PI + val * Math.PI);
    ctx.stroke();

    const angle = Math.PI + val * Math.PI;
    ctx.strokeStyle = p.text;
    ctx.lineWidth = 3;
    ctx.beginPath();
    ctx.moveTo(cx, cy);
    ctx.lineTo(cx + Math.cos(angle) * (r - 12), cy + Math.sin(angle) * (r - 12));
    ctx.stroke();

    ctx.fillStyle = p.accent;
    ctx.beginPath();
    ctx.arc(cx, cy, 5, 0, Math.PI * 2);
    ctx.fill();
  };

  const drawChart = (ctx: CanvasRenderingContext2D, width: number, height: number) => {
    const p = palette();
    const padX = 16;
    const padY = 16;
    const w = width - padX * 2;
    const h = height - padY * 2;
    const maxVal = 70;

    ctx.strokeStyle = p.border;
    ctx.lineWidth = 1;
    ctx.setLineDash([4, 4]);
    const avgY = padY + h * (1 - 43 / maxVal);
    ctx.beginPath();
    ctx.moveTo(padX, avgY);
    ctx.lineTo(padX + w, avgY);
    ctx.stroke();
    ctx.setLineDash([]);

    const fill = ctx.createLinearGradient(0, padY, 0, padY + h);
    fill.addColorStop(0, "rgba(9, 105, 218, 0.32)");
    fill.addColorStop(1, "rgba(9, 105, 218, 0.02)");

    ctx.beginPath();
    SERIES.forEach((v, idx) => {
      const x = padX + (idx / (SERIES.length - 1)) * w;
      const y = padY + h * (1 - v / maxVal);
      if (idx === 0) ctx.moveTo(x, y);
      else ctx.lineTo(x, y);
    });
    ctx.lineTo(padX + w, padY + h);
    ctx.lineTo(padX, padY + h);
    ctx.closePath();
    ctx.fillStyle = fill;
    ctx.fill();

    ctx.beginPath();
    SERIES.forEach((v, idx) => {
      const x = padX + (idx / (SERIES.length - 1)) * w;
      const y = padY + h * (1 - v / maxVal);
      if (idx === 0) ctx.moveTo(x, y);
      else ctx.lineTo(x, y);
    });
    ctx.strokeStyle = p.accent;
    ctx.lineWidth = 2.5;
    ctx.stroke();

    ctx.fillStyle = p.text;
    ctx.font = "11px sans-serif";
    ctx.fillText("Avg 43", padX + 4, avgY - 6);
  };

  return (
    <View style={{ gap: 18 }}>
      <PageHeader
        title="Canvas & Path2D"
        subtitle="2D canvas primitives, gradients, dashes, save/restore transforms, composite modes, Path2D, and imported SVG VectorAsset drawing."
        badge="Graphics"
      />

      <Section title="Animated Gauge & Chart">
        <Card>
          <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 8, alignItems: "center" }}>
            <ActionButton
              label={playing() ? "Pause Sweep" : "Animate Sweep"}
              variant="primary"
              onClick={togglePlay}
            />
            <Chip label="25%" selected={!playing() && Math.abs(presetPhase() - 0.25) < 0.05} onClick={() => setPreset(0.25)} />
            <Chip label="65%" selected={!playing() && Math.abs(presetPhase() - 0.65) < 0.05} onClick={() => setPreset(0.65)} />
            <Chip label="92%" selected={!playing() && Math.abs(presetPhase() - 0.92) < 0.05} onClick={() => setPreset(0.92)} />
          </View>
          <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 12 }}>
            <Canvas
              ref={(n) => {
                gaugeNode = n;
              }}
              style={{ flex: 1, minWidth: 220, height: 150 }}
              draw={(ctx, size) => drawGauge(ctx, size.width, size.height)}
            />
            <Canvas
              style={{ flex: 1, minWidth: 260, height: 150 }}
              draw={(ctx, size) => drawChart(ctx, size.width, size.height)}
            />
          </View>
        </Card>
      </Section>

      <Section title="Path2D, VectorAsset (mark.svg) & Composite Operations">
        <Card>
          <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 8 }}>
            <Each of={["source-over", "multiply", "screen", "destination-out"] as const}>
              {(mode) => (
                <Chip
                  label={mode()}
                  selected={composite() === mode()}
                  onClick={() => composite.set(mode())}
                />
              )}
            </Each>
          </View>
          <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 12 }}>
            <Canvas
              ref={(n) => {
                starNode = n;
              }}
              style={{ flex: 1, minWidth: 240, height: 130 }}
              draw={(ctx) => {
                const p = palette();
                ctx.save();
                ctx.translate(16, 18);
                ctx.fillStyle = p.accent;
                ctx.fill(starPath);
                ctx.translate(78, 48);
                ctx.rotate((livePhase - 0.5) * 1.2);
                ctx.translate(-30, -30);
                ctx.strokeStyle = p.warning;
                ctx.lineWidth = 2.5;
                ctx.stroke(starPath);
                ctx.restore();

                ctx.save();
                ctx.translate(180, 32);
                ctx.scale(2.4, 2.4);
                markVector.draw(ctx, { color: p.success, opacity: 0.9 });
                ctx.restore();
              }}
            />
            <Canvas
              style={{ flex: 1, minWidth: 220, height: 130 }}
              draw={(ctx) => {
                ctx.fillStyle = "#3b82f6";
                ctx.beginPath();
                ctx.arc(72, 65, 42, 0, Math.PI * 2);
                ctx.fill();
                ctx.save();
                ctx.globalCompositeOperation = composite();
                ctx.fillStyle = "#f59e0b";
                ctx.beginPath();
                ctx.arc(118, 65, 42, 0, Math.PI * 2);
                ctx.fill();
                ctx.restore();
              }}
            />
          </View>
        </Card>
      </Section>

      <Section title="Interactive Sketch Pad" description="Drag across the canvas surface to draw freehand paths.">
        <Card>
          <View style={{ flexDirection: "row", justifyContent: "space-between", alignItems: "center" }}>
            <Text style={{ fontSize: 12, color: palette().muted }}>
              Strokes recorded: {strokes().length}
            </Text>
            <ActionButton label="Clear Sketch" onClick={() => strokes.set([])} />
          </View>
          <Canvas
            accessibilityLabel="Sketch Canvas"
            dragClaim="free"
            onPointerDown={(e) => {
              drawing = [{ x: e.localX, y: e.localY }];
              strokes.update((prev) => [...prev, drawing!]);
            }}
            onPointerMove={(e) => {
              if (!drawing) return;
              drawing.push({ x: e.localX, y: e.localY });
              strokes.update((prev) => [...prev.slice(0, -1), [...drawing!]]);
            }}
            onPointerUp={() => {
              drawing = null;
            }}
            onPointerCancel={() => {
              drawing = null;
            }}
            style={{
              height: 150,
              borderRadius: 10,
              borderWidth: 1,
              borderColor: palette().border,
              backgroundColor: palette().surfaceAlt,
            }}
            draw={(ctx) => {
              const p = palette();
              ctx.strokeStyle = p.accent;
              ctx.lineWidth = 3;
              ctx.lineCap = "round";
              ctx.lineJoin = "round";
              for (const line of strokes()) {
                if (line.length === 0) continue;
                ctx.beginPath();
                ctx.moveTo(line[0]!.x, line[0]!.y);
                for (let i = 1; i < line.length; i++) {
                  ctx.lineTo(line[i]!.x, line[i]!.y);
                }
                ctx.stroke();
              }
            }}
          />
        </Card>
      </Section>
    </View>
  );
}
