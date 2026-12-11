import { split, Text, View, type Child, type Ref, type StyleProp, type ViewProps, type ViewStyle } from "impasto";
import { forwardNodeRef } from "./glass";
import {
  ACCENT_TOKENS,
  DARK_INK_TOKENS,
  RADIUS,
  SPACE,
  TYPOGRAPHY,
  concentricRadius,
  useGlisseTheme,
  withAlpha,
} from "./internal/tokens";

export type BuiltinTileVariant = "notch" | "pill" | "auto-shape" | "light" | "dark" | "auto-theme";

export interface VisualChoiceTileItem {
  value: string;
  label: string;
  preset?: BuiltinTileVariant;
  renderThumbnail?: () => Child;
}

export interface VisualChoiceTilesProps extends Omit<ViewProps, "defaultValue"> {
  items: readonly VisualChoiceTileItem[];
  value?: string;
  defaultValue?: string;
  onValueChange?: (value: string) => void;
  ref?: Ref;
  style?: StyleProp<ViewStyle>;
}

function CollapsedShapePreview(props: { mode: "notch" | "pill" | "auto" }) {
  const wallpaperBg = "linear-gradient(135deg, #1E3A8A, #5B21B6 55%, #0E7490)";
  const renderHalf = (kind: () => "notch" | "pill") => (
    <View
      style={{
        flex: 1,
        height: "100%",
        position: "relative",
        backgroundImage: wallpaperBg as `linear-gradient(${string})`,
        alignItems: "center",
      }}
    >
      <If
        when={kind() === "notch"}
        else={
          <View
            style={{
              marginTop: 7,
              width: 34,
              height: 11,
              borderRadius: 5.5,
              backgroundColor: "rgba(0, 0, 0, 0.88)",
              borderWidth: 0.5,
              borderColor: "rgba(255, 255, 255, 0.30)",
            }}
          />
        }
      >
        <View
          style={{
            marginTop: 0,
            width: 38,
            height: 13,
            borderBottomLeftRadius: 6,
            borderBottomRightRadius: 6,
            backgroundColor: "#000000",
            borderBottomWidth: 0.5,
            borderLeftWidth: 0.5,
            borderRightWidth: 0.5,
            borderColor: "rgba(255, 255, 255, 0.22)",
          }}
        />
      </If>
    </View>
  );

  return (
    <If
      when={props.mode === "auto"}
      else={renderHalf(() => (props.mode === "notch" ? "notch" : "pill"))}
    >
      <View style={{ flex: 1, flexDirection: "row", position: "relative" }}>
        <View style={{ flex: 1, overflow: "hidden" }}>{renderHalf(() => "notch")}</View>
        <View style={{ width: 0.5, backgroundColor: "rgba(255, 255, 255, 0.35)" }} />
        <View style={{ flex: 1, overflow: "hidden" }}>{renderHalf(() => "pill")}</View>
      </View>
    </If>
  );
}

function ThemeModePreview(props: { mode: "light" | "dark" | "auto" }) {
  const halfCard = (dark: () => boolean) => (
    <View
      style={{
        flex: 1,
        height: "100%",
        backgroundColor: dark() ? "#111318" : "#F3F5F9",
        padding: 7,
        justifyContent: "space-between",
      }}
    >
      <View
        style={{
          height: 10,
          borderRadius: 4,
          backgroundColor: dark() ? "rgba(255,255,255,0.12)" : "rgba(15,20,32,0.10)",
        }}
      />
      <View style={{ flexDirection: "row", gap: 4 }}>
        <View
          style={{
            flex: 1,
            height: 14,
            borderRadius: 4,
            backgroundColor: dark() ? "rgba(92,148,250,0.45)" : ACCENT_TOKENS.blue,
          }}
        />
        <View
          style={{
            width: 14,
            height: 14,
            borderRadius: 7,
            backgroundColor: dark() ? "rgba(255,255,255,0.22)" : "rgba(15,20,32,0.14)",
          }}
        />
      </View>
    </View>
  );

  return (
    <If when={props.mode === "auto"} else={halfCard(() => props.mode === "dark")}>
      <View style={{ flex: 1, flexDirection: "row" }}>
        {halfCard(() => false)}
        <View style={{ width: 0.5, backgroundColor: "rgba(128, 128, 140, 0.38)" }} />
        {halfCard(() => true)}
      </View>
    </If>
  );
}

function renderPresetThumbnail(preset?: BuiltinTileVariant): Child {
  switch (preset) {
    case "notch":
      return <CollapsedShapePreview mode="notch" />;
    case "pill":
      return <CollapsedShapePreview mode="pill" />;
    case "auto-shape":
      return <CollapsedShapePreview mode="auto" />;
    case "light":
      return <ThemeModePreview mode="light" />;
    case "dark":
      return <ThemeModePreview mode="dark" />;
    case "auto-theme":
      return <ThemeModePreview mode="auto" />;
    default:
      return <CollapsedShapePreview mode="pill" />;
  }
}

/**
 * 3-column thumbnail choice tiles (`components.md §7`):
 * `52pt` preview height, `8pt` inner radius, `3pt` padding, and `1.5pt` concentric `10pt`
 * active border, with built-in collapsed Notch/Pill/Auto and Light/Dark/Auto 50/50 thumbnails.
 */
export function VisualChoiceTiles(props: VisualChoiceTilesProps) {
  const [own, rest] = split(props, ["items", "value", "defaultValue", "onValueChange", "style", "ref"]);
  const { scheme, tokens, cornerShape } = useGlisseTheme();
  const items = () => own.items ?? [];
  const active = () => own.value ?? own.defaultValue ?? items()[0]?.value ?? "";
  const outerR = RADIUS.sm;
  const innerR = concentricRadius(outerR, 2); // 8pt (`radius.xs`)
  const isSquircle = () => cornerShape() === "squircle";

  return (
    <View
      role="radiogroup"
      {...rest}
      ref={(node) => forwardNodeRef(own.ref, node)}
      style={[{ flexDirection: "row", gap: SPACE["2_5"], width: "100%" }, own.style]}
    >
      <Each of={items()} key={(item) => item.value}>
        {(item) => {
          const selected = () => item().value === active();
          const ringColor = () =>
            selected()
              ? scheme() === "dark"
                ? withAlpha(DARK_INK_TOKENS.primary, 0.72)
                : withAlpha(tokens().foreground, 0.72)
              : "transparent";

          return (
            <View
              role="radio"
              focusable
              accessibilityLabel={item().label}
              state={{ selected: selected(), checked: selected() }}
              onClick={() => own.onValueChange?.(item().value)}
              style={{ flex: 1, minWidth: 0, alignItems: "center", gap: 6 }}
            >
              <View
                style={{
                  width: "100%",
                  padding: 3,
                  borderRadius: outerR,
                  cornerSmoothing: isSquircle(),
                  borderCurve: isSquircle() ? "continuous" : "circular",
                  borderWidth: 1.5,
                  borderColor: ringColor(),
                }}
              >
                <View
                  style={{
                    width: "100%",
                    height: 52,
                    borderRadius: innerR,
                    cornerSmoothing: isSquircle(),
                    borderCurve: isSquircle() ? "continuous" : "circular",
                    overflow: "hidden",
                    backgroundColor: "rgba(0, 0, 0, 0.25)",
                  }}
                >
                  {item().renderThumbnail ? item().renderThumbnail!() : renderPresetThumbnail(item().preset)}
                </View>
              </View>
              <Text
                style={{
                  fontSize: TYPOGRAPHY.caption.fontSize,
                  fontWeight: selected() ? "600" : "500",
                  color: selected()
                    ? scheme() === "dark"
                      ? DARK_INK_TOKENS.primary
                      : tokens().foreground
                    : scheme() === "dark"
                      ? DARK_INK_TOKENS.secondary
                      : tokens().muted,
                  numberOfLines: 1,
                }}
              >
                {item().label}
              </Text>
            </View>
          );
        }}
      </Each>
    </View>
  );
}
