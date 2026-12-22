import {
  type Child,
  type Node,
  type ScrollController,
  Text,
  View,
  cleanup,
  effect,
  signal,
  untracked,
  type StyleProp,
  type ViewStyle,
} from "impasto";
import {
  P,
  SakugaLayerHost,
  type SakugaPad,
  animeBolt,
  atInLayer,
  auraSwirl,
  hollow,
  kira,
  later,
  lines,
  pebble,
  puff,
  rnd,
  sakugaTokens,
  sfx,
  shards,
  triggerHaptic,
  useSakugaFrame,
  useSakugaLayers,
  useSquashy,
} from "../core/index.ts";
import { useScrollVisibility } from "../core/visibility.ts";

const AGENT_STATUS_PAD: SakugaPad = { top: 200, right: 210, bottom: 210, left: 210 };

export type SakugaAgentPhase = "idle" | "thinking" | "tool" | "streaming" | "done";

export interface SakugaAgentStatusProps {
  state?: SakugaAgentPhase;
  defaultState?: SakugaAgentPhase;
  onStateChange?: (state: SakugaAgentPhase) => void;
  scrollController?: ScrollController;
  testID?: string;
  style?: StyleProp<ViewStyle>;
}

const LABELS: Record<SakugaAgentPhase, string> = {
  idle: "Ready",
  thinking: "Thinking...",
  tool: "Running tool",
  streaming: "Streaming...",
  done: "Done ✓",
};

const ORDER: readonly SakugaAgentPhase[] = ["idle", "thinking", "tool", "streaming", "done"];

export function SakugaAgentStatus(props: SakugaAgentStatusProps): Child {
  const internal = signal<SakugaAgentPhase>(
    untracked(() => props.defaultState ?? props.state ?? "idle"),
  );
  const current = () => (props.state !== undefined ? props.state : internal());
  const pillNode = signal<Node | null>(null);
  const { back, front } = useSakugaLayers();
  const visible = useScrollVisibility(pillNode, () => props.scrollController, 0);

  const sq = useSquashy({ k: 440, d: 15, wide: 0.25 });
  let turnSeq = 0;
  cleanup(() => { turnSeq++; });
  let auraAcc = 0;

  effect(() => {
    const node = pillNode();
    if (!node) return;
    return sq.bind(node);
  });

  // Only wakes the shared Sakuga FrameClock while in the `thinking` phase to emit pebbles.
  const wakePebbles = useSakugaFrame((dt) => {
    if (!visible() || current() !== "thinking") return false;
    auraAcc += dt;
    if (auraAcc > 0.24) {
      auraAcc = 0;
      const c = atInLayer(pillNode(), front);
      if (c.valid && c.w > 0) {
        pebble(c.x + rnd(-72, 72), c.y + 28, {
          size: rnd(6.4, 9.2),
          vy: -rnd(20, 36),
          life: 0.62,
          drift: 7,
          layer: back,
        });
      }
    }
    return true;
  });

  effect(() => {
    if (visible() && current() === "thinking") {
      wakePebbles();
    }
  });

  const setState = (st: SakugaAgentPhase) => {
    internal.set(st);
    props.onStateChange?.(st);
    if (!visible()) return;
    const c = atInLayer(pillNode(), front);
    sq.squash.to(1, { from: 0.84 });
    sq.pop.to(1, { from: 1.12, stiffness: 320, damping: 13 });
    sq.tilt.to(0, {
      from: st === "streaming" ? -4 : st === "tool" ? 4 : 0,
      stiffness: 260,
      damping: 12,
    });

    if (!c.valid) return;

    if (st === "thinking") {
      auraSwirl(c.x, c.y + 12, c.w * 0.54, { life: 0.72, layer: back });
      for (let i = 0; i < 4; i++) {
        pebble(c.x + rnd(-74, 74), c.y + rnd(-22, 32), {
          size: rnd(6.8, 9.6),
          vy: -rnd(18, 36),
          life: rnd(0.54, 0.72),
          drift: 6,
          layer: i % 2 === 0 ? back : front,
        });
      }
      puff(c.x - 66, c.y + 26, { size: 8.5, n: 3, vx: -18, vy: -2, life: 0.56, layer: front });
      puff(c.x + 66, c.y + 26, { size: 8.5, n: 3, vx: 18, vy: -2, life: 0.56, layer: front });
      lines(c.x, c.y + 6, { n: 7, dir: -Math.PI / 2, len: 64, spread: 88, life: 0.52, col: P.shade, layer: back });
      lines(c.x, c.y - 44, { n: 5, dir: -Math.PI / 2, len: 34, spread: 78, life: 0.46, col: P.shade, layer: front });
      sfx("gogo", c.x + 6, c.y - 84, { size: 118, rot: -0.06, life: 0.64, layer: front });
      triggerHaptic("light");
    } else if (st === "tool") {
      animeBolt(c.x + 12, c.y - 26, c.x + 88, c.y - 108, { width: 15, color: "lav", life: 0.44, layer: front });
      animeBolt(c.x - 10, c.y + 26, c.x - 78, c.y + 94, { width: 14, color: "lav", life: 0.42, layer: front });
      sfx("bachi", c.x - 38, c.y - 68, { size: 116, rot: -0.14, life: 0.56, layer: front });
      triggerHaptic("medium");
    } else if (st === "streaming") {
      lines(c.x - 108, c.y + 4, { n: 8, dir: -0.17, len: 64, spread: 26, life: 0.36, layer: front });
      lines(c.x - 8, c.y - 34, { n: 3, dir: -0.17, len: 74, spread: 8, life: 0.36, layer: front });
      lines(c.x - 8, c.y + 34, { n: 3, dir: -0.17, len: 74, spread: 8, life: 0.36, layer: front });
      shards(c.x - 96, c.y + 22, { n: 3, speed: 125, size: 5.5, dir: Math.PI - 0.18, arc: 0.62, grav: 36, life: 0.44, layer: front });
      sfx("shubaba", c.x - 4, c.y - 72, { size: 122, rot: -0.15, life: 0.58, layer: front });
      triggerHaptic("light");
    } else if (st === "done") {
      puff(c.x - 58, c.y + 38, { size: 10.5, n: 4, vx: -12, vy: 6, life: 0.76, layer: back });
      later(60, () => puff(c.x - 82, c.y + 52, { size: 6.2, n: 3, vx: -10, vy: 8, life: 0.64, layer: back }));
      kira(c.x + 82, c.y - 20, { r: 28, life: 0.98, layer: front });
      later(55, () => kira(c.x + 48, c.y - 36, { r: 11, life: 0.74, layer: front }));
      sfx("kira", c.x - 6, c.y - 68, { size: 122, rot: -0.1, life: 0.88, ...hollow(), layer: front });
      triggerHaptic("heavy");
    }
  };

  const runCycle = () => {
    const seq = ++turnSeq;
    const plan: readonly [number, SakugaAgentPhase][] = [
      [0, "thinking"],
      [880, "tool"],
      [1650, "streaming"],
      [2380, "done"],
    ];
    for (const [ms, st] of plan) {
      later(ms, () => {
        if (seq === turnSeq) setState(st);
      });
    }
  };

  const dotColor = () => {
    const st = current();
    if (st === "tool" || st === "done") return sakugaTokens().acc;
    if (st === "thinking" || st === "streaming") return sakugaTokens().pri;
    return sakugaTokens().dim;
  };

  return (
    <SakugaLayerHost back={back} front={front} pad={AGENT_STATUS_PAD} style={props.style}>
      <View style={{ alignItems: "center", gap: 10 }} testID={props.testID}>
        <View
          ref={pillNode}
          role="status"
          onClick={() => {
            const idx = ORDER.indexOf(current());
            setState(ORDER[(idx + 1) % ORDER.length]);
          }}
          style={{
            flexDirection: "row",
            alignItems: "center",
            gap: 10,
            paddingTop: 11,
            paddingBottom: 11,
            paddingLeft: 18,
            paddingRight: 20,
            borderWidth: sakugaTokens().borderWidth,
            borderStyle: "solid",
            borderColor: sakugaTokens().ink,
            borderRadius: 999,
            backgroundColor: sakugaTokens().card,
            boxShadow: sakugaTokens().shadow,
            cursor: "pointer",
          }}
        >
          <View
            style={{
              width: 11,
              height: 11,
              borderRadius: 6,
              backgroundColor: dotColor(),
              borderWidth: 2,
              borderStyle: "solid",
              borderColor: sakugaTokens().ink,
            }}
          />
          <Text
            value={LABELS[current()]}
            style={{ fontSize: 15, fontWeight: "800", color: sakugaTokens().ink }}
          />
        </View>

        <View
          role="button"
          focusable
          onClick={runCycle}
          style={{
            paddingTop: 5,
            paddingBottom: 5,
            paddingLeft: 12,
            paddingRight: 12,
            borderWidth: 2,
            borderStyle: "solid",
            borderColor: sakugaTokens().ink,
            borderRadius: 9,
            backgroundColor: sakugaTokens().card,
            cursor: "pointer",
          }}
        >
          <Text
            value="Run full agent turn ▶"
            style={{ fontSize: 12, fontWeight: "700", color: sakugaTokens().ink }}
          />
        </View>
      </View>
    </SakugaLayerHost>
  );
}
