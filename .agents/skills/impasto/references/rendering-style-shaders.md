# Skia Rendering, SkSL Shaders, Canvas 2D, Styles & `@impasto/glisse`

Canonical sources:
- Style properties & exclusions: [`crates/engine/src/style/ts_types.rs`](../../../../crates/engine/src/style/ts_types.rs), [`docs/guides/styling-and-theming.md`](../../../../docs/guides/styling-and-theming.md)
- SkSL contract & validation: [`crates/engine/src/shader.rs`](../../../../crates/engine/src/shader.rs), [`crates/javascript/src/bundler/sksl.rs`](../../../../crates/javascript/src/bundler/sksl.rs), [`crates/engine/src/raster/runtime_effect.rs`](../../../../crates/engine/src/raster/runtime_effect.rs)
- Static asset declarations: [`crates/javascript/assets.d.ts`](../../../../crates/javascript/assets.d.ts)
- Skia playback & Canvas 2D: [`crates/engine/src/raster/playback/mod.rs`](../../../../crates/engine/src/raster/playback/mod.rs), [`crates/engine/src/raster/canvas2d.rs`](../../../../crates/engine/src/raster/canvas2d.rs)
- Liquid Glass UI library: [`packages/glisse/src/index.ts`](../../../../packages/glisse/src/index.ts), [`examples/glisse/src/app.tsx`](../../../../examples/glisse/src/app.tsx)
- Live shader examples: [`examples/showcase/src/demos/shaders.tsx`](../../../../examples/showcase/src/demos/shaders.tsx), [`examples/gallery/src/shaders/index.tsx`](../../../../examples/gallery/src/shaders/index.tsx)

---

## 1. Skia Rendering Pipeline

- GPU backends: Metal (macOS/iOS, with `PlatformView` slice interleaving), Vulkan & EGL (Android), and headless Skia surfaces for `impasto test --gpu`.
- Text shaping: Skia `SkParagraph` with bundled `"Sans"` font plus custom `.ttf`/`.otf` imports (max 4 MiB per font, max 8 custom families).
- Partial redraw damage tracking and LRU `ShadowCache` (128 entries / 16 MiB) accelerate static and partially-dirty subtrees. Use `repaintBoundary` to isolate high-frequency overlays (e.g., chart crosshair HUD) from heavy canvases.

---

## 2. SkSL `RuntimeEffect` Shaders (No WGSL)

### Registration & Usage
- **Compile-time `.sksl` import (recommended):**
  ```ts
  import source, { packUniforms, uniformIndex } from "./my-effect.sksl";
  const id = registerShaderProgram("my-effect", source, false);
  ```
  Bundler validates SkSL at build time; `impasto sync` emits typed `packUniforms(...)` declarations.
- **Inline registration:** `registerShaderProgram(name: string, sksl: string, frameClock?: boolean): number`.
  - Pass `frameClock: true` only when `iTime` needs per-vsync ticking; pass `frameClock: false` for uniform-driven shaders so idle/paused frames stay quiet.
- **Render component:** `<ShaderEffect shader={idOrName} uniforms={Uint8Array} textures={readonly string[]} />`.
- **Off-thread uniform animation:** Animate scalar uniform slots via `bindMotion(shaderNode, { [`uniform:${uniformIndex.progress}`]: val })` or `animate(shaderNode, { [`uniform:${uniformIndex.progress}`]: [0, 1] }, { duration: 400 })` — runs off-thread on Raster when the `<ShaderEffect>` is a leaf node (no children). See [animation-and-motion.md](animation-and-motion.md).

### SkSL Contract & Limits
- Entry point: `half4 main(float2 coord)` or `vec4 main(vec2 coord)` returning **premultiplied RGBA** (`half4(half3(rgb * a), a)`).
- Reserved built-ins:
  - `uniform float2 iResolution;` (logical bounds)
  - `uniform float iTime;` (seconds, ticked when `frameClock: true`)
  - `uniform shader iBackdrop;` (pass `textures={["backdrop:"]}` to sample pixels behind the layer; pair with an underlying `backdropFilter: "blur(20px)"` view for smooth Gaussian bokeh + optical rim refraction)
- User uniforms: `float`/`half` and `float2..4`/`vec2..4`/`half2..4` only (**no `int`, `bool`, or arrays**), packed little-endian `Float32Array` in declaration order.
- Hard limits: max **128 bytes** user uniforms (32 floats), max **64 KiB** SkSL source, max **4** `uniform shader` children (including `iBackdrop`).

---

## 3. `<Canvas>`, `Path2D`, `OffscreenCanvas` & Static Assets

- **`<Canvas draw={(ctx, size) => void} deferWhenOffscreen?: boolean onError?: (err) => boolean | void />`**:
  - `size`: `{ width, height, pixelRatio, textScale, reduceMotion }`.
  - **`draw` must be synchronous and pure**: mutating signals/scene inside `draw` throws `CanvasError` (`DrawSideEffect`). Reading lazy `computed` memos is safe.
- **`invalidateCanvas(node)`**: Marks a single `<Canvas>` dirty for redraw on the next frame without triggering layout, signal churn, or sibling repaints (preferred over dummy signal ticks for Canvas animation loops).
- **`CanvasRenderingContext2D`**:
  - Standard 2D state, transforms, clipping (`nonzero`/`evenodd`), `createLinearGradient`/`createRadialGradient`/`createConicGradient`, `createPattern`, `drawImage` (URI or `OffscreenCanvas`), `fillText`/`measureText`, `isPointInPath`/`isPointInStroke`, blend modes (`source-over`, `destination-over`, `destination-out`, `multiply`, `screen`, `lighter`, `xor`).
  - **High-throughput typed-array batching**: `polyline(Float64Array)`, `lineSegments(Float64Array)`, `fillRects(Float64Array)`.
- **`Path2D`**:
  - `new Path2D(svgPathOrPath?)` + `moveTo`/`lineTo`/`closePath`/`rect`/`roundRect`/`arc`/`arcTo`/`ellipse`/`bezierCurveTo`/`quadraticCurveTo` + `addPath`, `totalLength`, `pointAt(distance)`, `trim(start, end)`.
  - **Perf tip**: Pre-build and cache immutable `Path2D` instances at module scope for vector icons rather than constructing `new Path2D()` inside `draw`.
- **`createOffscreenCanvas(width, height)`**: `{ id, width, height, getContext("2d"), commit(), dispose() }`.
- **Static asset imports**:
  - `*.svg` -> `VectorAsset` (`{ width, height, draw(ctx, { color?, opacity? }) }`).
  - `*.png`/`*.jpg`/`*.jpeg`/`*.webp` (under `assets/`) -> `ImageAsset` (`{ uri, width, height, scales }` with automatic `@2x`/`@3x` resolution).
  - `*.ttf`/`*.otf` -> auto-registers font and exports `{ family, weight }`.

---

## 4. Tailwind v4, Visual Styles, Theme Tokens & Animations

- **Tailwind CSS v4 (Rust-native)**: flexbox & CSS Grid, LRU-cached class parser, later classes win (no `tailwind-merge`). Supports `dark:`, responsive breakpoints, `rtl:`/`ltr:`, `hover:`, `active:`, `focus:`, `focus-visible:`, `focus-within:`, `disabled:`, `selected:`, `checked:`, `indeterminate:`, `aria-*`, `first:`/`last:`/`odd:`/`even:`/`only:`, `group-*`, `data-*`.
- **Theme tokens**: Call `setTheme({ bg: { light: "#...", dark: "#..." }, ... })` and `setColorScheme("light" | "dark")` in app code. Read `token(name)()` in JS/Canvas; note `Token::Color` formats as 8-digit `#rrggbbaa`. (Static Tailwind analysis validates standard Tailwind palette names, so use `style={{ backgroundColor: tokenColor }}` for custom runtime tokens.)
- **Supported visual properties**:
  - Gradients & masks: `backgroundImage`, `maskImage` (`linear-gradient`, `radial-gradient`, `conic-gradient`)
  - Shadows: multi-layer outer & `inset` `boxShadow`, `textShadow`
  - Filters & backdrop: `filter` (`blur`, `hue-rotate`, `drop-shadow`, `brightness`, `contrast`, `grayscale`, `invert`, `opacity`, `saturate`, `sepia`), `backdropFilter: "none" | "blur(...)"`
  - Clipping & blending: `clipPath` (`inset`, `circle`, `ellipse`, `polygon`, `path`), `mixBlendMode`
  - Continuous squircle corners & borders: `borderCurve: "continuous" | "circular"`, `cornerSmoothing: boolean`, `borderStyle`/`outlineStyle`, `outlineOffset`
  - 2D/perspective transforms: `translate`, `rotate`, `scale`, `transform`, `transformOrigin`, `backfaceVisibility`
  - Transitions: `transitionProperty`, `transitionDuration`, `transitionDelay`, `transitionTimingFunction` (including `spring(...)`)
- **Excluded CSS properties** (compile-time type errors): `animation*` / `@keyframes`, `accentColor`, `glassEffect`/`glassTintColor`, `fill`/`stroke`/`strokeWidth`/`strokeDasharray`, `translateZ`, `matrix3d`, `transformStyle`, `userSelect`, `placeholderColor`, `selectionColor`, `caretColor`, `objectPosition`, `verticalAlign`, `textAlignVertical`, `textIndent`, `fontVariant`.
- **Animations**: Use the v2 native Motion system (`motionValue`, `bindMotion`, `bindScroll`, `timing`/`spring`/`decay`/`keyframes`, `sequence`/`parallel`/`stagger`/`loop`, `play`, `animate(node, targets, opts)`, `createMotion`) and `createAnimationLoop` — see [animation-and-motion.md](animation-and-motion.md). Legacy 6-arg `animate(node, property, from, to, stiffness, damping, retarget?) => number` & `stopAnimation(id)` remain for backwards compatibility (`scrollX`/`scrollY`/`backgroundColor`/`borderColor`/`color`/`overscrollX`/`overscrollY`).

---

## 5. `@impasto/glisse` Liquid Glass UI Library

Declare `"@impasto/glisse" = "builtin"` in `app.toml` `[dependencies]`.

- **4-tier adaptive optics**: `liquid` (SkSL `iBackdrop` SDF refraction + chromatic dispersion + Fresnel specular rim) -> `material` (`backdropFilter: blur(...)`) -> `solid` (`reduceTransparency` / `highContrast` fallback) + `reduceMotion` suppression.
- **Core primitives**: `GlisseProvider`, `useGlisseTheme`, `Glass`, `GlassGroup` / `GlassEffectContainer`, `GlassText`, `LiquidIslandShell`, `AuroraBackdrop`, `FloatingAuroraShell`, `InsetCard`, `DisclosureCard`, `HairlineDivider`, `UnderlinedFooterStrip`, `GlassBadge`, `StatusPill`, `VisualChoiceTiles`.
- **Controls & navigation**: `Button`, `Checkbox`, `Switch`, `RadioGroup`, `Slider`, `Stepper`, `Progress`, `Spinner`, `Input`, `SearchField`, `Select`, `Combobox`, `Sidebar` (+ `SidebarProvider`/`useSidebar`/`Sidebar*`), `Toolbar`, `ToolbarTitle`, `TabBar`, `SegmentedControl`, `ScrollArea`, `Menu`, `ContextMenu`, `Dialog`, `Modal` (+ `Modal*`), `Sheet` (with snap points).
- **Design rule**: Never nest `<Glass>` inside `<Glass>` (Zero Glass-on-Glass); use matte `<InsetCard>` for reading surfaces.
