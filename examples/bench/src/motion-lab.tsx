import { Canvas, cleanup, signal, Text, View, type MotionValue } from "impasto";
import { bindMotion, loop, motionValue, play, timing } from "impasto/motion";

const turn = Math.PI * 2;
const period = 2000;
const ink = "#f1f4fa";
const muted = "#a4adbd";
const orange = "#ff995b";
const mint = "#55e3bb";

function Dial(props: { angle: MotionValue; color: string; label: string }) {
  return (
    <View style={{ alignItems: "center", gap: 16 }}>
      <View style={{ width: 212, height: 212 }}>
        <Canvas
          deferWhenOffscreen={false}
          style={{ width: 212, height: 212 }}
          draw={(ctx) => {
            ctx.translate(106, 106);
            for (let i = 0; i < 60; i++) {
              const major = i % 5 === 0;
              ctx.strokeStyle = major ? "#94a0b4" : "#465064";
              ctx.lineWidth = major ? 3 : 1.5;
              ctx.beginPath();
              ctx.moveTo(0, -103);
              ctx.lineTo(0, major ? -89 : -97);
              ctx.stroke();
              ctx.rotate(turn / 60);
            }
          }}
        />
        <View
          ref={(node) => { bindMotion(node, { rotate: props.angle }); }}
          style={{ position: "absolute", top: 0, left: 0, width: 212, height: 212, alignItems: "center" }}
        >
          <View style={{ marginTop: 23, width: 6, height: 100, borderRadius: 3, backgroundColor: props.color }} />
          <View style={{ position: "absolute", top: 96, left: 96, width: 20, height: 20, borderRadius: 10, backgroundColor: props.color }} />
        </View>
      </View>
      <Text style={{ color: props.color, fontSize: 19, fontWeight: "600" }}>{props.label}</Text>
    </View>
  );
}

const stallMs = 100;

export function MotionLab(props: { block: (durationMs: number) => void }) {
  const js = motionValue(0);
  const native = motionValue(0);
  const started = performance.now();
  const hand = play(loop(timing(native, [0, turn], { duration: period, easing: "linear" })));
  const timer = setInterval(() => {
    js.set(((performance.now() - started) % period) / period * turn);
  }, 16);

  const pending = signal(false);
  const result = signal("Both hands turn once every 2 seconds.");
  let task: ReturnType<typeof setTimeout>;

  function run(count: number) {
    if (pending()) return;
    clearTimeout(task);
    pending.set(true);
    let total = 0;
    let completed = 0;
    function step() {
      const before = Date.now();
      props.block(stallMs);
      total += Date.now() - before;
      completed++;
      if (completed < count) {
        task = setTimeout(step, 100);
        return;
      }
      result.set(`JS resumed after ${count} × ${stallMs} ms  ·  ${total} ms busy`);
      pending.set(false);
    }
    result.set(`Watch the two hands  ·  ${count} × ${stallMs} ms`);
    // Paint the status and allow compositor handoff before the first busy turn.
    task = setTimeout(step, 250);
  }

  task = setTimeout(() => run(1), 4000);
  cleanup(() => {
    clearInterval(timer);
    clearTimeout(task);
    hand.stop();
    native.dispose();
    js.dispose();
  });

  return (
    <View style={{ flex: 1, backgroundColor: "#10141c", justifyContent: "center", alignItems: "center", gap: 26 }}>
      <View style={{ alignItems: "center", gap: 6 }}>
        <Text style={{ color: muted, fontSize: 13, fontWeight: "600", letterSpacing: 2 }}>IMPASTO   /   MOTION LAB</Text>
        <Text style={{ color: ink, fontSize: 32, fontWeight: "700" }}>What happens when JS stalls?</Text>
      </View>
      <View style={{ flexDirection: "row", gap: 94 }}>
        <Dial label="JavaScript timer" angle={js} color={orange} />
        <Dial label="Rust compositor" angle={native} color={mint} />
      </View>
      <View style={{ alignItems: "center", gap: 12 }}>
        <View style={{ flexDirection: "row", gap: 12 }}>
          <Each of={[1, 5]}>
            {(count) => {
              const label = () => count() === 1 ? `Block JS for ${stallMs} ms` : `Burst  ·  5 × ${stallMs} ms`;
              return (
                <View
                  role="button"
                  focusable
                  accessibilityLabel={label()}
                  state={{ disabled: pending() }}
                  onClick={() => run(count())}
                  style={{
                    paddingVertical: 13, width: 184, alignItems: "center", borderRadius: 10,
                    backgroundColor: pending() ? orange : ink,
                  }}
                >
                  <Text style={{ fontSize: 16, fontWeight: "600", color: "#10141c" }}>{label()}</Text>
                </View>
              );
            }}
          </Each>
        </View>
        <Text style={{ color: muted, fontSize: 15 }}>{result()}</Text>
      </View>
    </View>
  );
}
