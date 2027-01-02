import {
  cleanup,
  computed,
  effect,
  ShaderEffect,
  signal,
  split,
  View,
  type DerivedMotionValue,
  type Dispose,
  type MotionReadable,
  type Node,
  type PointerEvent,
  type Ref,
  type StyleProp,
  type ViewProps,
  type ViewStyle,
} from "impasto";
import { bindMotion, mul } from "impasto/motion";
import { createPressController } from "./internal/press";
import { updateSizeSignal } from "./internal/size";
import {
  buildFeatherCssGradient,
  getLiquidGlassShader,
  packGlassUniforms,
  resolveFeatherGradient,
  type FeatherGradientConfig,
} from "./internal/shader";
import {
  DARK_BORDER_TOKENS,
  DARK_SURFACE_TOKENS,
  parseColorToSrgbRgba,
  RADIUS,
  useGlisseTheme,
  WithinGlassContext,
  withAlpha,
  type GlisseCornerShape,
} from "./internal/tokens";

export type GlassShape = "rounded" | "capsule" | "circle";

export interface GlassProps extends ViewProps {
  /**
   * Apple's glasses plus `0kzh/glisse`'s default optical material:
   * - `default` (omitted): subtle `3px` blur + bezel refraction + diagonal specular rim (`Over a picture`)
   * - `regular`: frosted adaptive chrome (`16px` blur)
   * - `clear`: pure see-through glass (`0px` blur)
   */
  variant?: "default" | "regular" | "clear";
  /** Analytical SDF shape passed to Liquid Glass (`rounded`, `capsule`, `circle`). */
  shape?: GlassShape;
  /** Answers press with calibrated hover/press spring scale, drag stretch, and spotlight. */
  interactive?: boolean;
  /** CSS color tinting the glass surface. */
  tint?: string;
  /** Separates dark tint beneath clear glass optics (macOS 27 `separatesTint`). */
  separatesTint?: boolean;
  /** Optional parametric top-to-bottom dark feathered gradient layered over clear glass. */
  feather?: FeatherGradientConfig | boolean;
  /** Solid fill color used in Tier 3 (`reduceTransparency` or glass disabled). */
  solidFallback?: string;
  /** Corner geometry (`squircle` matches Apple continuous corners; `round` is circular). */
  cornerShape?: GlisseCornerShape;
  /** Enables optical refraction & chromatic dispersion shader. */
  refraction?: boolean;
  /** Override backdrop blur radius in points (`clear` defaults to `0`, `regular` to `12`). */
  blur?: number;
  /** Rim highlight style: `bezel` (key+fill), `along` (field top/bottom), or `lens`. */
  rimMode?: "bezel" | "along" | "lens";
  /** Bezel width in points where refraction bends. */
  depth?: number;
  /** Refraction displacement amplitude in points. */
  bend?: number;
  /** Chromatic dispersion strength. */
  dispersion?: number;
  /** Lens magnification factor (`1.0` = neutral, `> 1.0` = magnifying). */
  zoom?: number;
  /** Backdrop saturation boost. */
  saturation?: number;
  /** Backdrop brightness gain. */
  gain?: number;
  /** Specular rim highlight intensity. */
  rimShine?: number;
  /** Overhead upper-face glass sheen `[0..0.95]`. */
  sheen?: number;
  /** Optional custom 0.5pt perimeter outline color. */
  rimColor?: string;
  /** Inset top-lip shade intensity (macOS field glass). */
  topShade?: number;
  /** Override nested glass-on-glass indicator. */
  within?: boolean;
  /** External pressed state (when press controller lives on parent control). */
  pressed?: boolean;
  /** External normalized pointer X [0..1]. */
  pointerX?: number;
  /** External normalized pointer Y [0..1]. */
  pointerY?: number;
  /** External press spotlight glow [0..1]. */
  glow?: number;
  /** Native MotionValue driving Liquid Glass `press_glow` (`uniform:22`) off-thread. */
  glowMotion?: MotionReadable;
  /** Explicit border radius for the glass capsule/surface. */
  borderRadius?: number;
  /** Whether interactive drag stretches the glass. */
  stretch?: boolean;
  /** Optional hover scale override when `interactive` is true. */
  hoverScale?: number;
  /** Optional press scale override when `interactive` is true. */
  pressScale?: number;
}

const GLASS_KEYS = [
  "variant",
  "shape",
  "interactive",
  "tint",
  "separatesTint",
  "feather",
  "solidFallback",
  "cornerShape",
  "refraction",
  "blur",
  "rimMode",
  "depth",
  "bend",
  "dispersion",
  "zoom",
  "saturation",
  "gain",
  "rimShine",
  "sheen",
  "rimColor",
  "topShade",
  "within",
  "pressed",
  "pointerX",
  "pointerY",
  "glow",
  "glowMotion",
  "borderRadius",
  "stretch",
  "hoverScale",
  "pressScale",
  "style",
  "children",
  "ref",
  "onLayout",
  "onSizeChange",
  "onPointerEnter",
  "onPointerLeave",
  "onPointerDown",
  "onPointerMove",
  "onPointerUp",
  "onPointerCancel",
  "onPress",
  "onRelease",
] as const;

export function forwardNodeRef(refProp: Ref | undefined, node: Node): void {
  if (!refProp) return;
  if ("set" in refProp && typeof refProp.set === "function") {
    refProp.set(node);
  } else if (typeof refProp === "function") {
    refProp(node);
  }
}

export function extractStyleRadius(style: StyleProp<ViewStyle> | undefined): number | undefined {
  if (!style) return undefined;
  if (Array.isArray(style)) {
    for (let i = style.length - 1; i >= 0; i--) {
      const r = extractStyleRadius(style[i] as StyleProp<ViewStyle>);
      if (r !== undefined) return r;
    }
    return undefined;
  }
  if (typeof style === "object" && "borderRadius" in style && typeof style.borderRadius === "number") {
    return style.borderRadius;
  }
  return undefined;
}

/**
 * The Liquid Glass optical surface:
 * - Tier 1 (`liquid`): SkSL analytical continuous SDF refraction + chromatic dispersion + Fresnel specular rim + optional dark feather gradient
 * - Tier 2 (`material`): macOS 14–15 `backdropFilter` material fallback + `0.5pt` outline
 * - Tier 3 (`solid`): `reduceTransparency` / disabled opaque fallback + `0.5pt` contrast stroke
 * - Tier 4 (`reduceMotion`): suppresses hover/press scale transforms while preserving optical material
 */
export function Glass(props: GlassProps) {
  const [own, rest] = split(props, [...GLASS_KEYS]);
  const {
    scheme,
    tokens,
    cornerShape: themeCorner,
    refraction: themeRefraction,
    resolvedTier,
    reduceTransparency,
    reduceMotion,
    highContrast,
    glassActive,
  } = useGlisseTheme();
  const parentWithin = WithinGlassContext();
  const layoutSize = signal({ width: 0, height: 0 });
  const rootNode = signal<Node | null>(null);
  const shaderNode = signal<Node | null>(null);
  const shaderId = getLiquidGlassShader();

  const press = createPressController({
    active: () => Boolean(own.interactive),
    stretch: () => own.stretch ?? true,
    size: layoutSize,
    hoverScale: own.hoverScale,
    pressScale: own.pressScale,
    reducedMotion: reduceMotion,
  });

  effect(() => {
    const node = rootNode();
    if (!node || !own.interactive) return;
    cleanup(press.bindTransform(node));
  });

  // Bind Liquid Glass `press_glow` (`uniform:22`) directly to Raster CompositorProgram
  // so interactive press spotlight animates with zero JS callbacks and zero uniform repacks.
  effect(() => {
    const node = shaderNode();
    const source = own.glowMotion ?? (own.interactive ? press.glow : undefined);
    if (!node || !source) return;
    const gain = scheme() === "dark" ? 0.30 : 0.22;
    const scaled: DerivedMotionValue = mul(source, gain);
    const unbind: Dispose = bindMotion(node, { "uniform:22": scaled });
    cleanup(() => {
      unbind();
      scaled.dispose();
    });
  });

  const resolvedShape = (): GlassShape => own.shape ?? "rounded";
  const resolvedCornerShape = (): GlisseCornerShape => {
    const sh = resolvedShape();
    if (sh === "capsule" || sh === "circle") return "round";
    return own.cornerShape ?? themeCorner();
  };
  const resolvedRadius = (): number => {
    const sh = resolvedShape();
    if (sh === "circle" || sh === "capsule") {
      const { width, height } = layoutSize();
      if (width > 0 && height > 0) return Math.min(width, height) * 0.5;
      return RADIUS.full;
    }
    return own.borderRadius ?? extractStyleRadius(own.style) ?? RADIUS.xl;
  };
  const variant = (): "default" | "regular" | "clear" => own.variant ?? "default";

  const blurPx = (): number => {
    const tier = resolvedTier();
    if (tier === "solid") return 0;
    if (tier === "material") {
      if (own.blur !== undefined) return Math.max(0, own.blur);
      return variant() === "regular" ? 16 : variant() === "clear" ? 4 : 10;
    }
    if (own.blur !== undefined) return Math.max(0, own.blur);
    return variant() === "regular" ? 16 : variant() === "clear" ? 0 : 3;
  };

  const rimModeCode = (): 0 | 1 | 2 => {
    if (own.rimMode === "along") return 1;
    if (own.rimMode === "lens") return 2;
    return 0;
  };

  const activeGlow = (): number => {
    if (own.glowMotion || own.interactive) return 0;
    if (own.glow !== undefined) return own.glow;
    return own.pressed ? 1 : 0;
  };

  const resolvedTint = (): string => {
    const t = tokens();
    const isPressed = Boolean(own.pressed) || press.pressed();
    if (own.tint) return own.tint;
    if (own.rimMode === "along") {
      return isPressed ? t.fieldGlassActive : t.fieldGlass;
    }
    if (variant() === "clear") {
      return isPressed && own.interactive ? t.glassClearActive : t.glassClear;
    }
    return isPressed && own.interactive ? t.glassActive : t.glass;
  };

  const featherConfig = (): FeatherGradientConfig | undefined => {
    if (!own.feather) return undefined;
    return own.feather === true ? {} : own.feather;
  };

  const resolvedEdgeColor = (): string => {
    if (own.rimColor) return own.rimColor;
    if (highContrast()) {
      return scheme() === "dark"
        ? DARK_BORDER_TOKENS.highContrastStroke
        : "rgba(15, 20, 32, 0.34)";
    }
    if (own.rimMode === "along") return tokens().fieldOutline;
    return tokens().edge;
  };

  const uniforms = computed(() => {
    const t = tokens();
    const dark = scheme() === "dark";
    const { width, height } = layoutSize();
    const minDim = Math.max(1, Math.min(width || 80, height || 40));
    const maxR = minDim * 0.5;
    const radius = Math.min(resolvedRadius(), maxR);
    const isSquircle = resolvedCornerShape() === "squircle";
    const isClear = variant() === "clear";
    const isAlong = own.rimMode === "along";
    const isLens = own.rimMode === "lens";

    const defaultDepth = isLens ? 5 : Math.min(Math.max(6, minDim * 0.30), 36);
    const depth = own.depth ?? defaultDepth;
    const defaultBend = isLens ? 14 : isClear ? depth * 1.15 : depth * 1.0;
    const bend = own.bend ?? defaultBend;
    const splitVal = (own.dispersion ?? (isLens ? 0.95 : 0.6)) * 0.2;
    const zoom = own.zoom ?? (isLens ? 1.09 : 1.0);
    const saturation = own.saturation ?? (isAlong ? t.fieldSaturate : 1.5);
    const gain = own.gain ?? (isAlong ? t.fieldGain : 1.0);
    const activeFactor = glassActive() ? 1.0 : 0.55;
    const rimShine =
      (own.rimShine ??
        (isAlong
          ? t.fieldShine
          : isLens
            ? 0.85
            : isClear
              ? dark
                ? 0.28
                : 0.38
              : t.rimShine)) * activeFactor;
    const sheen = own.sheen ?? 0;
    const fCfg = featherConfig();

    return packGlassUniforms({
      radius,
      curve: isSquircle ? 5.0 : 2.0,
      depth,
      bend,
      split: splitVal,
      zoom,
      saturation,
      gain,
      tint: parseColorToSrgbRgba(resolvedTint()),
      rimWidth: isLens ? 1.5 : 1.22,
      rimShine,
      glowReach: isLens ? 11.0 : 8.5,
      rimMode: rimModeCode(),
      edgeColor: parseColorToSrgbRgba(resolvedEdgeColor()),
      pointerX: own.pointerX ?? press.pointerX(),
      pointerY: own.pointerY ?? press.pointerY(),
      pressGlow: activeGlow(),
      darkMode: dark,
      topShade: own.topShade ?? (isAlong ? (dark ? 0.12 : 0.05) : 0),
      refractEnabled: own.refraction ?? themeRefraction(),
      feather: fCfg ? resolveFeatherGradient(fCfg) : undefined,
      separatesTint: own.separatesTint,
      sheen,
    });
  });

  const blurStyle = (): ViewStyle => {
    const b = blurPx();
    return {
      position: "absolute",
      top: 0,
      right: 0,
      bottom: 0,
      left: 0,
      backdropFilter: b > 0 ? (`blur(${b}px)` as `blur(${number}px)`) : "none",
    };
  };

  const outerShadow = (): ViewStyle => {
    if (own.rimMode === "lens") {
      return {
        boxShadow:
          scheme() === "dark"
            ? "0px 6px 14px rgba(0, 0, 0, 0.36)"
            : "0px 6px 14px rgba(0, 0, 0, 0.14)",
      };
    }
    return {
      boxShadow:
        scheme() === "dark"
          ? "0px 2px 10px rgba(0, 0, 0, 0.24)"
          : "0px 2px 8px rgba(15, 20, 32, 0.10)",
    };
  };

  const fallbackFill = (): string => {
    const tier = resolvedTier();
    const dark = scheme() === "dark";
    const isClear = variant() === "clear";
    if (tier === "solid") {
      if (own.solidFallback) return own.solidFallback;
      if (own.separatesTint) return DARK_SURFACE_TOKENS.islandDarkCardSolid;
      if (own.tint) return withAlpha(own.tint, 0.94);
      return dark ? "rgba(30, 32, 38, 0.96)" : "rgba(242, 244, 248, 0.96)";
    }
    // Tier 2 ("material")
    if (own.tint && !isClear) return withAlpha(own.tint, 0.85);
    if (isClear) return dark ? "rgba(255, 255, 255, 0.08)" : "rgba(255, 255, 255, 0.24)";
    return dark ? "rgba(24, 26, 32, 0.78)" : "rgba(246, 248, 252, 0.85)";
  };

  const fallbackBorderColor = (): string => {
    const tier = resolvedTier();
    const dark = scheme() === "dark";
    if (own.rimColor) return own.rimColor;
    if (tier === "material") {
      if (highContrast()) {
        return dark ? DARK_BORDER_TOKENS.highContrastStroke : "rgba(15, 20, 32, 0.34)";
      }
      return dark ? "rgba(255, 255, 255, 0.24)" : "rgba(15, 20, 32, 0.16)";
    }
    // Tier 3 ("solid")
    if (reduceTransparency() || highContrast()) {
      return dark ? DARK_BORDER_TOKENS.highContrastStroke : "rgba(15, 20, 32, 0.30)";
    }
    return dark ? "rgba(255, 255, 255, 0.12)" : "rgba(15, 20, 32, 0.12)";
  };

  const isWithin = () => own.within ?? parentWithin();
  const useLiquidShader = () => resolvedTier() === "liquid" && shaderId >= 0;
  const fCfg = () => featherConfig();
  const isSquircle = () => resolvedCornerShape() === "squircle";

  return (
    <WithinGlassContext.Provider value={() => true}>
      <View
        {...rest}
        ref={(node) => {
          rootNode.set(node);
          forwardNodeRef(own.ref, node);
        }}
        onLayout={own.onLayout}
        onSizeChange={(size) => {
          updateSizeSignal(layoutSize, size);
          own.onSizeChange?.(size);
        }}
        onPointerEnter={(e) => {
          press.onHover();
          own.onPointerEnter?.(e);
        }}
        onPointerLeave={(e) => {
          press.onLeave();
          own.onPointerLeave?.(e);
        }}
        onPointerDown={(e: PointerEvent) => {
          press.onPointerDown(e);
          own.onPointerDown?.(e);
        }}
        onPointerMove={(e: PointerEvent) => {
          press.onPointerMove(e);
          own.onPointerMove?.(e);
        }}
        onPointerUp={(e: PointerEvent) => {
          press.onPointerUp(e);
          own.onPointerUp?.(e);
        }}
        onPointerCancel={(e: PointerEvent) => {
          press.onPointerCancel(e);
          own.onPointerCancel?.(e);
        }}
        onPress={() => {
          press.onPress();
          own.onPress?.();
        }}
        onRelease={() => {
          press.onRelease();
          own.onRelease?.();
        }}
        style={[
          {
            position: "relative",
            borderRadius: resolvedRadius(),
            cornerSmoothing: isSquircle(),
            borderCurve: isSquircle() ? "continuous" : "circular",
          },
          outerShadow(),
          own.style,
        ]}
      >
        <View
          pointerEvents="none"
          style={{
            position: "absolute",
            top: 0,
            right: 0,
            bottom: 0,
            left: 0,
            borderRadius: resolvedRadius(),
            cornerSmoothing: isSquircle(),
            borderCurve: isSquircle() ? "continuous" : "circular",
            overflow: "hidden",
          }}
        >
          <If when={blurPx() > 0}>
            <View pointerEvents="none" style={blurStyle()} />
          </If>
          <If
            when={useLiquidShader()}
            else={
              <View
                pointerEvents="none"
                style={{
                  position: "absolute",
                  top: 0,
                  right: 0,
                  bottom: 0,
                  left: 0,
                  backgroundColor: isWithin() ? tokens().within : fallbackFill(),
                  borderWidth: 0.5,
                  borderColor: fallbackBorderColor(),
                  borderRadius: resolvedRadius(),
                  cornerSmoothing: isSquircle(),
                  borderCurve: isSquircle() ? "continuous" : "circular",
                }}
              >
                <If when={fCfg() !== undefined}>
                  <View
                    pointerEvents="none"
                    style={{
                      position: "absolute",
                      top: 0,
                      right: 0,
                      bottom: 0,
                      left: 0,
                      backgroundImage: buildFeatherCssGradient(fCfg()) as `linear-gradient(${string})`,
                    }}
                  />
                </If>
              </View>
            }
          >
            <ShaderEffect
              ref={shaderNode}
              pointerEvents="none"
              shader={shaderId}
              textures={["backdrop:"]}
              uniforms={uniforms()}
              style={{
                position: "absolute",
                top: 0,
                right: 0,
                bottom: 0,
                left: 0,
              }}
            />
          </If>
        </View>
        {own.children}
      </View>
    </WithinGlassContext.Provider>
  );
}
