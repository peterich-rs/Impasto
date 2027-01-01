import {
  cleanup,
  computed,
  createAnimationLoop,
  platformSettings,
  untracked,
  ShaderEffect,
  signal,
  Text,
  View,
  windowMetrics,
} from "impasto";
import { registerShaderProgram } from "impasto/canvas";
import material, { packUniforms } from "./material.sksl";

const pigments = [
  { name: "Vermilion", color: "#f33b18" },
  { name: "Ultramarine", color: "#1850ed" },
  { name: "Orchid", color: "#aa48e0" },
];
const ink = "#151417";
const hold = 4500;
const cycle = hold * pigments.length;
const fade = 1050;

export function Studio() {
  const shader = registerShaderProgram("studio-enamel", material, false);
  const playing = signal(!platformSettings().reduceMotion);
  const elapsed = signal(0);
  const spin = signal<[number, number]>([0, 0]);
  // Switch the label and swatch halfway through each crossfade.
  const progress = () => (elapsed() + fade / 2) % cycle;
  const index = computed(() => Math.floor(progress() / hold));
  const uniforms = computed(() => {
    const from = Math.floor(elapsed() / hold);
    const t = Math.max(0, (elapsed() % hold - (hold - fade)) / fade);
    const blend = t * t * (3 - 2 * t);
    const weights: [number, number, number] = [0, 0, 0];
    weights[from] = 1 - blend;
    weights[(from + 1) % pigments.length] = blend;
    return packUniforms({ phase: elapsed() / cycle * Math.PI * 2, spin: spin(), weights });
  });
  const loop = createAnimationLoop((dt) => {
    elapsed.update(t => (t + dt) % cycle);
    return true;
  }, { frameRate: "high", respectReduceMotion: false });
  if (untracked(playing)) loop.start();
  cleanup(() => loop.stop());

  function playback(active: boolean) {
    playing.set(active);
    if (active) loop.start();
    else loop.stop();
  }

  const scale = computed(() => Math.min(windowMetrics().width / 1120, windowMetrics().height / 630));
  return (
    <View style={{ flex: 1, justifyContent: "space-between", paddingHorizontal: 52 * scale(), paddingVertical: 56 * scale() }}>
      <View
        style={{ position: "absolute", top: 0, bottom: 0, left: 0, right: 0 }}
        accessibilityLabel="Rotate sculpture"
        dragClaim="free"
        recognizers={{ drag: "free" }}
        onDragBegin={() => playback(false)}
        onDragBy={(dx, dy) => {
          spin.update(([x, y]) => [x + dx * 0.009, y - dy * 0.009]);
        }}
      >
        <ShaderEffect pointerEvents="none" shader={shader} uniforms={uniforms()} style={{ flex: 1 }} />
      </View>
      <View pointerEvents="none" style={{ flexDirection: "row", justifyContent: "space-between" }}>
        <Text style={{ fontWeight: 700, color: ink, fontSize: 15 * scale(), letterSpacing: 2 }}>IMPASTO   /   STUDIO</Text>
        <Text style={{ color: ink, fontSize: 14 * scale(), fontWeight: 500 }}>Drag to rotate</Text>
      </View>
      <View pointerEvents="none" style={{ alignItems: "flex-start", gap: 14 * scale() }}>
        <Text style={{ color: ink, fontSize: 15 * scale(), fontWeight: 600, letterSpacing: 2 }}>{`MATERIAL    0${index() + 1}   /   03`}</Text>
        <Text style={{ color: ink, fontSize: 81 * scale(), fontWeight: 800, letterSpacing: -3.2 * scale() }}>{pigments[index()].name}</Text>
        <View style={{ width: 240 * scale(), height: 3, backgroundColor: "#17162122" }}>
          <View style={{ width: (progress() % hold) / hold * 240 * scale(), height: 3, backgroundColor: ink }} />
        </View>
      </View>
      <View style={{ flexDirection: "row", alignItems: "center", gap: 14 * scale() }}>
        <Each of={pigments}>{(item, i) => (
          <View role="button" focusable accessibilityLabel={item().name}
            state={{ selected: index() === i() }}
            onClick={() => { elapsed.set(i() * hold); playback(false); }}
            style={{
              width: 48 * scale(), height: 48 * scale(), padding: 4 * scale(), borderRadius: 99,
              borderWidth: 2, borderColor: index() === i() ? ink : "#00000000",
            }}>
            <View style={{ flex: 1, borderRadius: 99, backgroundColor: item().color }} />
          </View>
        )}</Each>
        <View role="button" focusable accessibilityLabel={playing() ? "Pause" : "Play"}
          onClick={() => playback(!playing())}
          style={{ marginLeft: 8 * scale(), width: 94 * scale(), height: 42 * scale(), borderRadius: 30, backgroundColor: ink, justifyContent: "center", alignItems: "center" }}>
          <Text style={{ color: "#ffffff", fontWeight: 600, fontSize: 15 * scale() }}>{playing() ? "Pause" : "Play"}</Text>
        </View>
      </View>
    </View>
  );
}
