import {
  animate,
  Canvas,
  cleanup,
  signal,
  stopAnimation,
  Text,
  View,
  type Node,
} from "impasto";
import { ActionButton, Card, Chip, PageHeader, Section, StatTile, usePalette } from "../components/chrome";

const FEELS = {
  soft: { label: "Soft", stiffness: 90, damping: 12 },
  bouncy: { label: "Bouncy", stiffness: 180, damping: 11 },
  firm: { label: "Firm", stiffness: 420, damping: 32 },
} as const;
type FeelKey = keyof typeof FEELS;
type ReleaseMode = "spring" | "corners";

export function PhysicsDemo() {
  const palette = usePalette();
  const cardNode = signal<Node | null>(null);
  const feel = signal<FeelKey>("bouncy");
  const mode = signal<ReleaseMode>("spring");
  const pos = signal({ x: 0, y: 0 });
  const releases = signal(0);
  const targetLabel = signal("Center");
  let activeTracks: number[] = [];

  const cancelTracks = () => {
    for (const id of activeTracks) stopAnimation(id);
    activeTracks = [];
  };
  cleanup(cancelTracks);

  const springTo = (toX: number, toY: number, label: string) => {
    const node = cardNode();
    const fromX = pos().x;
    const fromY = pos().y;
    const cfg = FEELS[feel()];
    cancelTracks();
    pos.set({ x: toX, y: toY });
    targetLabel.set(label);
    if (node) {
      activeTracks = [
        animate(node, "translateX", fromX, toX, cfg.stiffness, cfg.damping, true),
        animate(node, "translateY", fromY, toY, cfg.stiffness, cfg.damping, true),
        animate(node, "scale", 1.05, 1.0, 280, 22, true),
      ];
    }
  };

  return (
    <View style={{ gap: 18 }}>
      <PageHeader
        title="Physics & Motion"
        subtitle="Drag-driven card released with compositor spring tracks (animate API) and live Canvas elastic tether."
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
            style={{ position: "absolute", top: 0, right: 0, bottom: 0, left: 0 }}
            draw={(ctx, size) => {
              const p = palette();
              const cx = size.width / 2;
              const cy = size.height / 2;
              ctx.strokeStyle = p.border;
              ctx.lineWidth = 1.5;
              ctx.setLineDash([5, 5]);
              ctx.beginPath();
              ctx.moveTo(cx, cy);
              ctx.lineTo(cx + pos().x, cy + pos().y);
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
            onDragBegin={() => cancelTracks()}
            onDragBy={(dx, dy) => {
              pos.update((cur) => ({
                x: Math.max(-130, Math.min(130, cur.x + dx)),
                y: Math.max(-60, Math.min(60, cur.y + dy)),
              }));
            }}
            onDragEnd={() => {
              releases.update((n) => n + 1);
              if (mode() === "corners") {
                const tx = pos().x >= 0 ? 110 : -110;
                const ty = pos().y >= 0 ? 50 : -50;
                springTo(tx, ty, `${tx > 0 ? "Right" : "Left"} ${ty > 0 ? "Bottom" : "Top"}`);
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
              translate: `${pos().x}px ${pos().y}px`,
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
