import {
  Canvas,
  cleanup,
  createAnimationLoop,
  effect,
  signal,
  Text,
  View,
  type AnimationHandle,
  type Node,
} from "impasto";
import { bindMotion, decay, motionValue, parallel, play, spring } from "impasto/motion";
import { invalidateCanvas } from "impasto/canvas";
import { ActionButton, Card, Chip, PageHeader, Section, StatTile, usePalette } from "../components/chrome";

const FEELS = {
  soft: { label: "Soft", stiffness: 90, damping: 12 },
  bouncy: { label: "Bouncy", stiffness: 180, damping: 11 },
  firm: { label: "Firm", stiffness: 420, damping: 32 },
} as const;
type FeelKey = keyof typeof FEELS;
type ReleaseMode = "spring" | "corners" | "decay";

export function PhysicsDemo() {
  const palette = usePalette();
  const cardNode = signal<Node | null>(null);
  const tetherCanvas = signal<Node | null>(null);
  const feel = signal<FeelKey>("bouncy");
  const mode = signal<ReleaseMode>("spring");
  const releases = signal(0);
  const targetLabel = signal("Center");

  const xMV = motionValue(0);
  const yMV = motionValue(0);
  const scaleMV = motionValue(1);
  let activeHandle: AnimationHandle | null = null;
  let lastDx = 0;
  let lastDy = 0;

  // Redraws the dashed Canvas tether on demand while native MotionGraph springs run.
  const tetherLoop = createAnimationLoop(
    () => {
      const canvas = tetherCanvas();
      if (canvas) invalidateCanvas(canvas);
      return activeHandle !== null;
    },
    { frameRate: "high", respectReduceMotion: false },
  );

  const stopMotion = () => {
    activeHandle?.stop();
    activeHandle = null;
    tetherLoop.stop();
  };

  effect(() => {
    const node = cardNode();
    if (!node) return;
    return bindMotion(node, {
      translateX: xMV,
      translateY: yMV,
      scale: scaleMV,
    });
  });

  cleanup(() => {
    stopMotion();
    xMV.dispose();
    yMV.dispose();
    scaleMV.dispose();
  });

  const runHandle = (handle: AnimationHandle) => {
    activeHandle = handle;
    tetherLoop.start();
    void handle.finished.then(() => {
      if (activeHandle === handle) {
        activeHandle = null;
        tetherLoop.stop();
        const canvas = tetherCanvas();
        if (canvas) invalidateCanvas(canvas);
      }
    });
  };

  const springTo = (toX: number, toY: number, label: string) => {
    const cfg = FEELS[feel()];
    stopMotion();
    targetLabel.set(label);
    const handle = play(
      parallel(
        spring(xMV, toX, { stiffness: cfg.stiffness, damping: cfg.damping }),
        spring(yMV, toY, { stiffness: cfg.stiffness, damping: cfg.damping }),
        spring(scaleMV, [1.05, 1.0], { stiffness: 280, damping: 22 }),
      ),
    );
    runHandle(handle);
  };

  const flingDecay = (vx: number, vy: number) => {
    stopMotion();
    targetLabel.set("Fling Bounce");
    const handle = play(
      parallel(
        decay(xMV, { velocity: vx, deceleration: 0.994, clamp: [-130, 130], bounce: true }),
        decay(yMV, { velocity: vy, deceleration: 0.994, clamp: [-60, 60], bounce: true }),
        spring(scaleMV, [1.04, 1.0], { stiffness: 280, damping: 22 }),
      ),
    );
    runHandle(handle);
  };

  return (
    <View style={{ gap: 18 }}>
      <PageHeader
        title="Physics & Motion"
        subtitle="Drag-driven card powered by native MotionGraph springs & decay bounce with zero-signal Canvas tether redraws."
        badge="Motion"
      />

      <Section title="Spring Presets & Mode">
        <Card>
          <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 8, alignItems: "center" }}>
            <Each of={["soft", "bouncy", "firm"] as const}>
              {(k) => (
                <Chip
                  label={FEELS[k()].label}
                  selected={feel() === k()}
                  onClick={() => feel.set(k())}
                />
              )}
            </Each>
            <Chip
              label="Spring Home"
              selected={mode() === "spring"}
              onClick={() => mode.set("spring")}
            />
            <Chip
              label="Snap Corners"
              selected={mode() === "corners"}
              onClick={() => mode.set("corners")}
            />
            <Chip
              label="Decay Bounce"
              selected={mode() === "decay"}
              onClick={() => mode.set("decay")}
            />
            <ActionButton label="Reset Center" onClick={() => springTo(0, 0, "Center")} />
          </View>
        </Card>
      </Section>

      <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 12 }}>
        <StatTile label="Stiffness" value={`${FEELS[feel()].stiffness}`} />
        <StatTile label="Damping" value={`${FEELS[feel()].damping}`} />
        <StatTile label="Releases" value={`${releases()}`} />
        <StatTile label="Target" value={targetLabel()} />
      </View>

      <Card style={{ height: 240, padding: 0, overflow: "hidden" }}>
        <View
          style={{
            flex: 1,
            backgroundColor: palette().surfaceAlt,
            alignItems: "center",
            justifyContent: "center",
          }}
        >
          <Canvas
            ref={tetherCanvas}
            style={{ position: "absolute", top: 0, right: 0, bottom: 0, left: 0 }}
            draw={(ctx, size) => {
              const p = palette();
              const cx = size.width / 2;
              const cy = size.height / 2;
              const x = xMV.get();
              const y = yMV.get();
              ctx.strokeStyle = p.border;
              ctx.lineWidth = 1.5;
              ctx.setLineDash([5, 5]);
              ctx.beginPath();
              ctx.moveTo(cx, cy);
              ctx.lineTo(cx + x, cy + y);
              ctx.stroke();
              ctx.setLineDash([]);
              ctx.fillStyle = p.accent;
              ctx.beginPath();
              ctx.arc(cx, cy, 4, 0, Math.PI * 2);
              ctx.fill();
            }}
          />

          <View
            ref={cardNode}
            role="button"
            accessibilityLabel="Spring Card"
            dragClaim="free"
            recognizers={{ drag: "free", tap: true }}
            onDragBegin={() => {
              stopMotion();
              lastDx = 0;
              lastDy = 0;
            }}
            onDragBy={(dx, dy) => {
              lastDx = dx;
              lastDy = dy;
              xMV.set(Math.max(-130, Math.min(130, xMV.get() + dx)));
              yMV.set(Math.max(-60, Math.min(60, yMV.get() + dy)));
              const canvas = tetherCanvas();
              if (canvas) invalidateCanvas(canvas);
            }}
            onDragEnd={(vx, vy) => {
              releases.update((n) => n + 1);
              if (mode() === "corners") {
                const tx = xMV.get() >= 0 ? 110 : -110;
                const ty = yMV.get() >= 0 ? 50 : -50;
                springTo(tx, ty, `${tx > 0 ? "Right" : "Left"} ${ty > 0 ? "Bottom" : "Top"}`);
              } else if (mode() === "decay") {
                const flingVx = Math.abs(vx) > 20 ? vx : lastDx * 60;
                const flingVy = Math.abs(vy) > 20 ? vy : lastDy * 60;
                flingDecay(flingVx, flingVy);
              } else {
                springTo(0, 0, "Center");
              }
            }}
            style={{
              width: 112,
              height: 68,
              borderRadius: 14,
              backgroundColor: palette().accent,
              alignItems: "center",
              justifyContent: "center",
              boxShadow: "0px 10px 20px rgba(0, 0, 0, 0.18)",
            }}
          >
            <Text style={{ fontSize: 12, fontWeight: "700", color: palette().accentText }}>
              Drag & Release
            </Text>
          </View>
        </View>
      </Card>
    </View>
  );
}
