import { registerShaderProgram } from "impasto";
import { assert, test } from "impasto:test";
import {
  AURORA_SKSL,
  buildFeatherCssGradient,
  LIQUID_GLASS_SKSL,
  packAuroraUniforms,
  packGlassUniforms,
  resolveFeatherGradient,
  sampleFeatherOpacity,
} from "./shader";
import { createSpring } from "./spring";
import {
  ACCENT_TOKENS,
  CONTROL_SIZES,
  DARK_TOKENS,
  LIGHT_TOKENS,
  RADIUS,
  concentricRadius,
  parseColorToLinearRgba,
  springParamsFromResponse,
} from "./tokens";

test("parseColorToLinearRgba converts hex, rgb, rgba, and named colors to linear values", () => {
  const white = parseColorToLinearRgba("#ffffff");
  assert.deepEqual(white, [1, 1, 1, 1]);

  const black = parseColorToLinearRgba("#000");
  assert.deepEqual(black, [0, 0, 0, 1]);

  const semi = parseColorToLinearRgba("rgba(255, 0, 128, 0.5)");
  assert.ok(Math.abs(semi[0] - 1) < 1e-4);
  assert.equal(semi[1], 0);
  assert.ok(semi[2] > 0.2 && semi[2] < 0.25);
  assert.equal(semi[3], 0.5);

  const slash = parseColorToLinearRgba("rgb(255 255 255 / 0.6)");
  assert.ok(Math.abs(slash[3] - 0.6) < 1e-4);

  assert.deepEqual(parseColorToLinearRgba("transparent"), [0, 0, 0, 0]);
  assert.equal(ACCENT_TOKENS.blue, "#5C94FA");
  assert.equal(ACCENT_TOKENS.emerald, "#4CDB90");
  assert.equal(ACCENT_TOKENS.coral, "#FF7A75");
  assert.equal(LIGHT_TOKENS.fill, ACCENT_TOKENS.blue);
  assert.equal(DARK_TOKENS.fill, ACCENT_TOKENS.blue);
  assert.deepEqual(
    [CONTROL_SIZES.xs.height, CONTROL_SIZES.sm.height, CONTROL_SIZES.md.height, CONTROL_SIZES.lg.height],
    [20, 28, 36, 44],
  );
  assert.equal(concentricRadius(RADIUS["3xl"], 10), RADIUS.lg);
  assert.equal(concentricRadius(RADIUS.sm, 2), RADIUS.xs);
});

test("createSpring converges cleanly across underdamped, critically damped, and instant modes", async () => {
  let latest = 0;
  const underdamped = createSpring(0, 420, 26, (v) => {
    latest = v;
  });
  underdamped.set(100);
  await new Promise<void>((resolve) => setTimeout(resolve, 0));
  underdamped.set(42, true);
  assert.equal(latest, 42);
  assert.equal(underdamped.get(), 42);
  underdamped.stop();

  const [stiffness, damping] = springParamsFromResponse(0.54, 0.8);
  let critVal = 0;
  const critical = createSpring(0, stiffness, damping, (v) => {
    critVal = v;
  });
  critical.set(1, true);
  assert.equal(critVal, 1);
  critical.stop();
});

test("resolveFeatherGradient interpolates spec presets and clamps bounds cleanly", () => {
  const clearPreset = resolveFeatherGradient({ degree: 0.8 });
  assert.ok(Math.abs(clearPreset.anchorLength - 0.06) < 1e-4);
  assert.ok(Math.abs(clearPreset.featherLength - 0.62) < 1e-4);
  assert.ok(Math.abs(clearPreset.curveSteepness - 2.0) < 1e-4);
  assert.equal(clearPreset.floorOpacity, 0.18);

  const defaultPreset = resolveFeatherGradient({ degree: 0.45 });
  assert.ok(Math.abs(defaultPreset.anchorLength - 0.369) < 1e-4);
  assert.ok(Math.abs(defaultPreset.featherLength - 0.486) < 1e-4);
  assert.ok(Math.abs(defaultPreset.curveSteepness - 1.65) < 1e-4);

  const darkPreset = resolveFeatherGradient({ degree: 0.2 });
  assert.ok(Math.abs(darkPreset.anchorLength - 0.7) < 1e-4);
  assert.ok(Math.abs(darkPreset.featherLength - 0.28) < 1e-4);
  assert.ok(Math.abs(darkPreset.curveSteepness - 1.4) < 1e-4);

  const custom = resolveFeatherGradient({ startOpacity: 0.85, floorOpacity: 0.3, anchorLength: 0.5, featherLength: 0.9 });
  assert.equal(custom.startOpacity, 0.85);
  assert.equal(custom.floorOpacity, 0.3);
  assert.ok(custom.anchorLength + custom.featherLength <= 1.0 + 1e-6);
  assert.ok(sampleFeatherOpacity(custom, 0) <= 0.851);
  assert.ok(sampleFeatherOpacity(custom, 1) >= 0.299);
  assert.ok(buildFeatherCssGradient(custom).startsWith("linear-gradient("));
});

test("packGlassUniforms & AURORA_SKSL pass finite byte packing and shader registration", () => {
  const feather = resolveFeatherGradient({ degree: 0.45 });
  const bytes = packGlassUniforms({
    radius: 16,
    curve: 5.0,
    depth: 10,
    bend: 12,
    split: 0.45,
    zoom: 1.0,
    saturation: 1.38,
    gain: 1.02,
    tint: [0.1, 0.1, 0.1, 0.2],
    rimWidth: 1.25,
    rimShine: 0.78,
    glowReach: 8.5,
    rimMode: 0,
    edgeColor: [1, 1, 1, 0.3],
    pointerX: 0.5,
    pointerY: 0.5,
    pressGlow: 0,
    darkMode: true,
    topShade: 0,
    refractEnabled: true,
    feather,
    separatesTint: true,
    sheen: 0.1,
  });
  assert.equal(bytes.byteLength, 128);
  const f32 = new Float32Array(bytes.buffer);
  for (let i = 0; i < f32.length; i++) {
    assert.ok(Number.isFinite(f32[i]), `uniform index ${i} must be finite`);
  }
  assert.equal(f32[0], 16);
  assert.equal(f32[1], 5.0);
  assert.equal(f32[25], 1);
  assert.equal(f32[26], feather.startOpacity);
  assert.ok(Math.abs(f32[31]! - 2.1) < 1e-5);

  const auroraBytes = packAuroraUniforms({ preset: "brandBlue", radius: 22, highContrast: true });
  assert.equal(auroraBytes.byteLength, 128);

  assert.doesNotThrow(() => {
    const glassId = registerShaderProgram("test-glisse-liquid-glass", LIQUID_GLASS_SKSL, false);
    const auroraId = registerShaderProgram("test-glisse-aurora", AURORA_SKSL, true);
    assert.ok(glassId > 0, `expected positive glass shader id, got ${glassId}`);
    assert.ok(auroraId > 0, `expected positive aurora shader id, got ${auroraId}`);
  });
});
