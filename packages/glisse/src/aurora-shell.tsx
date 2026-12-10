import { computed, ShaderEffect, split, Text, View, type Child, type GestureEvent, type Ref, type StyleProp, type ViewProps, type ViewStyle } from "impasto";
import { Button } from "./button";
import { forwardNodeRef } from "./glass";
import { GlassGroup } from "./glass-group";
import { CrossIcon } from "./internal/icons";
import { getAuroraShader, packAuroraUniforms } from "./internal/shader";
import {
  AURORA_PRESETS,
  DARK_BORDER_TOKENS,
  DARK_INK_TOKENS,
  DARK_SURFACE_TOKENS,
  RADIUS,
  SPACE,
  TYPOGRAPHY,
  useGlisseTheme,
  WithinGlassContext,
  withAlpha,
  type AuroraPresetName,
} from "./internal/tokens";

export interface AuroraBackdropProps extends ViewProps {
  preset?: AuroraPresetName;
  radius?: number;
  borderWidth?: number;
  scrimOpacityScale?: number;
  ref?: Ref;
  style?: StyleProp<ViewStyle>;
}

/**
 * Animated dark micro-aurora + top-radial halo + optional `0.75pt` top-lit border shader
 * (`tokens.json` `auroraPresets.*`, `liquid-glass.md §1`). Freezes automatically under `reduceMotion`.
 */
export function AuroraBackdrop(props: AuroraBackdropProps) {
  const [own, rest] = split(props, [
    "preset",
    "radius",
    "borderWidth",
    "scrimOpacityScale",
    "style",
    "ref",
  ]);
  const { reduceMotion, reduceTransparency, highContrast, cornerShape } = useGlisseTheme();
  const presetName = (): AuroraPresetName => own.preset ?? "brandBlue";
  const isAnimated = () => !reduceMotion();
  const shaderId = () => getAuroraShader(isAnimated());
  const isSquircle = () => cornerShape() === "squircle";

  const uniforms = computed(() =>
    packAuroraUniforms({
      preset: presetName(),
      radius: own.radius ?? 0,
      curve: isSquircle() ? 5.0 : 2.0,
      borderWidth: own.borderWidth ?? 0,
      highContrast: highContrast(),
      reduceTransparency: reduceTransparency(),
      reduceMotion: reduceMotion(),
      scrimOpacityScale: own.scrimOpacityScale ?? 1.0,
    }),
  );

  const fallbackGradient = () => {
    if (reduceTransparency()) return DARK_SURFACE_TOKENS.scrimSolid;
    const p = AURORA_PRESETS[presetName()];
    const c = withAlpha(p.radialAccent, 0.16);
    return `linear-gradient(to bottom, ${c}, ${DARK_SURFACE_TOKENS.scrimBottom})`;
  };

  return (
    <View
      pointerEvents="none"
      {...rest}
      ref={(node) => forwardNodeRef(own.ref, node)}
      style={[
        {
          position: "absolute",
          top: 0,
          right: 0,
          bottom: 0,
          left: 0,
          borderRadius: own.radius ?? 0,
          cornerSmoothing: isSquircle(),
          borderCurve: isSquircle() ? "continuous" : "circular",
          overflow: "hidden",
        },
        own.style,
      ]}
    >
      <If
        when={shaderId() >= 0}
        else={
          <View
            pointerEvents="none"
            style={{
              position: "absolute",
              top: 0,
              right: 0,
              bottom: 0,
              left: 0,
              backgroundColor: DARK_SURFACE_TOKENS.scrimSolid,
              backgroundImage: fallbackGradient() as `linear-gradient(${string})`,
            }}
          />
        }
      >
        <ShaderEffect
          pointerEvents="none"
          shader={shaderId()}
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
  );
}

export interface FloatingAuroraShellProps extends Omit<ViewProps, "title"> {
  preset?: AuroraPresetName;
  brand?: string;
  icon?: Child;
  status?: Child;
  onClose?: (e: GestureEvent) => void;
  closeLabel?: string;
  radius?: number;
  children?: Child;
  ref?: Ref;
  style?: StyleProp<ViewStyle>;
}

/**
 * Canonical dark micro-aurora floating shell (`components.md §8`):
 * `22pt` continuous corners, 4-layer aurora scrim + `0.75pt` top-lit border, unified top bar
 * (`icon + 14pt brand` left, `GlassGroup` status pill + circular `28×28` clear close right).
 */
export function FloatingAuroraShell(props: FloatingAuroraShellProps) {
  const [own, rest] = split(props, [
    "preset",
    "brand",
    "icon",
    "status",
    "onClose",
    "closeLabel",
    "radius",
    "children",
    "style",
    "ref",
  ]);
  const { cornerShape, highContrast } = useGlisseTheme();
  const radius = () => own.radius ?? RADIUS["2xl"];
  const isSquircle = () => cornerShape() === "squircle";

  return (
    <WithinGlassContext.Provider value={() => false}>
      <View
        {...rest}
        ref={(node) => forwardNodeRef(own.ref, node)}
        style={[
          {
            position: "relative",
            borderRadius: radius(),
            cornerSmoothing: isSquircle(),
            borderCurve: isSquircle() ? "continuous" : "circular",
            overflow: "hidden",
            boxShadow: "0px 20px 56px rgba(0, 0, 0, 0.52)",
          },
          own.style,
        ]}
      >
        <AuroraBackdrop
          preset={own.preset ?? "brandBlue"}
          radius={radius()}
          borderWidth={highContrast() ? 1.0 : 0.75}
        />

        <If when={own.brand != null || own.icon != null || own.status != null || own.onClose != null}>
          <View
            style={{
              minHeight: 48,
              paddingHorizontal: SPACE[4],
              paddingTop: 14,
              paddingBottom: SPACE[2],
              flexDirection: "row",
              alignItems: "center",
              justifyContent: "space-between",
              gap: SPACE[3],
            }}
          >
            <View style={{ flexDirection: "row", alignItems: "center", gap: SPACE[2], minWidth: 0, flex: 1 }}>
              <If when={own.icon != null}>
                <View style={{ width: 20, height: 20, alignItems: "center", justifyContent: "center" }}>
                  {own.icon}
                </View>
              </If>
              <If when={own.brand != null}>
                <Text
                  style={{
                    fontSize: TYPOGRAPHY.cta.fontSize,
                    fontWeight: TYPOGRAPHY.cta.fontWeight,
                    color: DARK_INK_TOKENS.primary,
                    numberOfLines: 1,
                    textOverflow: "ellipsis",
                  }}
                >
                  {own.brand!}
                </Text>
              </If>
            </View>

            <If when={own.status != null || own.onClose != null}>
              <GlassGroup spacing={SPACE["2_5"]}>
                {own.status}
                <If when={own.onClose != null}>
                  <Button
                    size="sm"
                    accessibilityLabel={own.closeLabel ?? "Close"}
                    icon={
                      <CrossIcon
                        size={11}
                        color="rgba(255, 255, 255, 0.86)"
                        strokeWidth={2.0}
                      />
                    }
                    onClick={(e) => own.onClose?.(e)}
                  />
                </If>
              </GlassGroup>
            </If>
          </View>
        </If>

        <View style={{ position: "relative" }}>{own.children}</View>
      </View>
    </WithinGlassContext.Provider>
  );
}
