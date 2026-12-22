import { fire, screen, test } from "impasto:test";
import { Canvas, Scroll, Text, View, type CanvasRenderingContext2D } from "impasto";
import {
  SakugaButton,
  SakugaCopy,
  SakugaDial,
  SakugaHoldButton,
  SakugaProvider,
  SakugaSegmented,
  SakugaStarRating,
  SakugaStepper,
  SakugaToggle,
  advanceClock,
  afterimageRoll,
  clearAllFx,
  dotted,
  hollow,
  impactRays,
  kutsunaBolt,
  paintWord,
  pauseClock,
  resetSakugaTune,
  resumeClock,
  sakugaTokens,
  setSakugaTune,
  sfx,
  starNova,
  yutaponCubes,
  type SakugaWordName,
} from "@impasto/sakuga";

const FEATURED_WORDS: readonly SakugaWordName[] = [
  "don",
  "zubaan",
  "bachi",
  "kiraan",
  "shakin",
  "zudon",
  "gachan",
  "dododo",
  "shun",
  "byun",
  "basha",
  "dogon",
];

async function withSeededRandom(seed: number, fn: () => Promise<void>): Promise<void> {
  const orig = Math.random;
  let s = seed >>> 0;
  Math.random = () => {
    s = (s * 1664525 + 1013904223) >>> 0;
    return s / 4294967296;
  };
  try {
    await fn();
  } finally {
    Math.random = orig;
  }
}

test("GPU snapshot: Classic Paper hero controls + deterministic sakuga hit frame", async () => {
  await withSeededRandom(0x5a60_cafe, async () => {
    resetSakugaTune();
    clearAllFx();
    pauseClock();
    try {
      await screen.viewport(920, 560);
      await screen.mount(() => (
        <SakugaProvider>
          <View
            style={{
              width: 920,
              height: 560,
              backgroundColor: sakugaTokens().paper,
              padding: 28,
              gap: 20,
            }}
          >
            <Text
              style={{ fontSize: 24, fontWeight: 800, color: sakugaTokens().ink }}
              value="Sakuga VFX — Classic Paper Keyframe"
            />
            <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 24, alignItems: "center" }}>
              <SakugaButton label="Confirm" />
              <SakugaToggle label="Notifications" checked />
              <SakugaStepper value={42} />
              <SakugaSegmented
                options={[
                  { value: "All", label: "All" },
                  { value: "FX", label: "FX" },
                  { value: "Genga", label: "Genga" },
                  { value: "UI", label: "UI" },
                ]}
              />
              <SakugaStarRating value={5} />
              <SakugaDial value={1.65} />
            </View>
          </View>
        </SakugaProvider>
      ));

      await screen.advanceFrames(2);

      // Trigger deterministic VFX composition (katakana + 3D cubes + lightning + strokeText afterimage)
      sfx("don", 190, 445, { size: 108, rot: -0.1, life: 1.0, ...dotted() });
      yutaponCubes(690, 390, { n: 8, speed: 150, life: 0.9 });
      kutsunaBolt(580, 315, 815, 425, { life: 0.7 });
      afterimageRoll(460, 140, "41", "42", { dir: 1, life: 0.8 });

      // Advance virtual VFX clock to peak mid-impact frame
      advanceClock(0.12);
      await screen.advanceFrames(2);
      await screen.snapshot("sakuga_classic_paper_hero");
    } finally {
      clearAllFx();
      resumeClock();
      resetSakugaTune();
    }
  });
});

test("GPU snapshot: Manga Ink theme + energy/nova hit frame", async () => {
  await withSeededRandom(0x1337_beef, async () => {
    resetSakugaTune();
    setSakugaTune({ theme: "manga-ink", accent: "#ff5fa8" });
    clearAllFx();
    pauseClock();
    try {
      await screen.viewport(920, 520);
      await screen.mount(() => (
        <SakugaProvider>
          <View
            style={{
              width: 920,
              height: 520,
              backgroundColor: sakugaTokens().paper,
              padding: 28,
              gap: 20,
            }}
          >
            <Text
              style={{ fontSize: 24, fontWeight: 800, color: sakugaTokens().ink }}
              value="Sakuga VFX — Manga Ink Keyframe"
            />
            <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 24, alignItems: "center" }}>
              <SakugaButton label="Unleash" />
              <SakugaHoldButton label="Hold to deploy" />
              <SakugaSegmented
                options={[
                  { value: "Impact", label: "Impact" },
                  { value: "Bolt", label: "Bolt" },
                  { value: "Nova", label: "Nova" },
                ]}
              />
              <SakugaStepper value={99} />
            </View>
          </View>
        </SakugaProvider>
      ));

      await screen.advanceFrames(2);

      impactRays(460, 315, { innerR: 26, outerR: 150, life: 0.7 });
      starNova(460, 315, { r: 72, life: 0.7 });
      sfx("zubaan", 460, 300, { size: 108, rot: -0.08, life: 1.0, ...hollow() });

      advanceClock(0.1);
      await screen.advanceFrames(2);
      await screen.snapshot("sakuga_manga_ink_nova");
    } finally {
      clearAllFx();
      resumeClock();
      resetSakugaTune();
    }
  });
});

test("GPU snapshot: Brushed & Potrace-traced Katakana SFX specimen sheet", async () => {
  await withSeededRandom(0x2026_0001, async () => {
    resetSakugaTune();
    clearAllFx();
    pauseClock();
    try {
      await screen.viewport(840, 420);
      const tk = sakugaTokens();
      const bakedWords = FEATURED_WORDS.map((word, i) => {
        const mode = i % 3;
        return paintWord(word, {
          col: mode === 2 ? tk.card : mode === 1 ? tk.acc : tk.ink,
          edge: mode === 0 ? tk.card : tk.ink,
          dots: mode === 1,
        });
      });

      const drawSheet = (
        ctx: CanvasRenderingContext2D,
        size: { width: number; height: number },
      ) => {
        const w = size.width;
        const h = size.height;
        ctx.fillStyle = tk.paper;
        ctx.fillRect(0, 0, w, h);
        const cols = 4;
        const cellW = w / cols;
        const cellH = (h - 40) / 3;
        for (let i = 0; i < bakedWords.length; i++) {
          const baked = bakedWords[i];
          const col = i % cols;
          const row = Math.floor(i / cols);
          const cx = col * cellW + cellW * 0.5;
          const cy = 24 + row * cellH + cellH * 0.5;
          if (baked) {
            const fit = Math.min((cellW - 26) / baked.width, (cellH - 22) / baked.height);
            const dw = baked.width * fit;
            const dh = baked.height * fit;
            ctx.drawImage(baked, cx - dw * 0.5, cy - dh * 0.5, dw, dh);
          }
        }
      };

      await screen.mount(() => (
        <View style={{ width: 840, height: 420, backgroundColor: "#ffffff" }}>
          <Canvas style={{ width: 840, height: 420 }} draw={drawSheet} />
        </View>
      ));

      await screen.advanceFrames(2);
      await screen.snapshot("sakuga_katakana_specimen");
    } finally {
      clearAllFx();
      resumeClock();
      resetSakugaTune();
    }
  });
});

test("GPU snapshot: SakugaCopy pill containment + scrolled local-Canvas interaction VFX", async () => {
  await withSeededRandom(0x5a60_2026, async () => {
    resetSakugaTune();
    clearAllFx();
    pauseClock();
    try {
      await screen.viewport(820, 480);
      await screen.mount(() => (
        <SakugaProvider>
          <View
            style={{
              width: 820,
              height: 480,
              backgroundColor: sakugaTokens().paper,
              padding: 24,
              flexDirection: "row",
              gap: 24,
            }}
          >
            <View
              style={{
                width: 368,
                padding: 18,
                borderWidth: 1.5,
                borderColor: sakugaTokens().soft,
                borderRadius: 18,
                backgroundColor: sakugaTokens().card,
                alignItems: "center",
                justifyContent: "center",
                gap: 16,
              }}
            >
              <Text
                style={{ fontSize: 16, fontWeight: 800, color: sakugaTokens().ink }}
                value="Impact Copy Pill"
              />
              <SakugaCopy value="impasto add @impasto/sakuga" />
            </View>

            <Scroll
              style={{
                width: 380,
                height: 432,
                borderWidth: 1.5,
                borderColor: sakugaTokens().soft,
                borderRadius: 18,
                backgroundColor: sakugaTokens().card,
              }}
            >
              <View style={{ padding: 28, height: 900, alignItems: "center", gap: 36 }}>
                <View style={{ height: 110 }} />
                <SakugaButton label="Launch Rocket" />
                <SakugaStepper defaultValue={4} />
              </View>
            </Scroll>
          </View>
        </SakugaProvider>
      ));

      await screen.advanceFrames(3, 16);

      // Click button and stepper to spawn real local-Canvas VFX, then scroll 120px and advance clock.
      const btn = await screen.byRole("button", { name: "Launch Rocket" });
      const plus = await screen.byRole("button", { name: "Increase" });
      const scroll = await screen.byRole("scroll");
      await fire.click(btn);
      await fire.click(plus);
      await fire.wheel(scroll, 0, 120);
      await screen.advanceFrames(2, 16);
      advanceClock(0.1);
      await screen.advanceFrames(2, 16);

      await screen.snapshot("sakuga_copy_and_scrolled_local_vfx");
    } finally {
      clearAllFx();
      resumeClock();
      resetSakugaTune();
    }
  });
});
