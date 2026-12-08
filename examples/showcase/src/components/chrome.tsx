import {
  computed,
  platformSettings,
  setColorScheme,
  Text,
  View,
  type Child,
  type ColorScheme,
  type TextProps,
  type ViewProps,
  type ViewStyle,
} from "impasto";

export interface ShowcasePalette {
  scheme: ColorScheme;
  bg: string;
  surface: string;
  surfaceAlt: string;
  border: string;
  text: string;
  muted: string;
  accent: string;
  accentSoft: string;
  accentText: string;
  success: string;
  warning: string;
  danger: string;
}

const LIGHT: ShowcasePalette = {
  scheme: "light",
  bg: "#f4f6f8",
  surface: "#ffffff",
  surfaceAlt: "#eef1f4",
  border: "#d8dee4",
  text: "#111827",
  muted: "#57606a",
  accent: "#0969da",
  accentSoft: "#ddf4ff",
  accentText: "#ffffff",
  success: "#1a7f37",
  warning: "#9a6700",
  danger: "#cf222e",
};

const DARK: ShowcasePalette = {
  scheme: "dark",
  bg: "#0d1117",
  surface: "#161b22",
  surfaceAlt: "#21262d",
  border: "#30363d",
  text: "#e6edf3",
  muted: "#8b949e",
  accent: "#2f81f7",
  accentSoft: "#12294a",
  accentText: "#ffffff",
  success: "#3fb950",
  warning: "#d29922",
  danger: "#f85149",
};

export function usePalette(): () => ShowcasePalette {
  return computed(() => (platformSettings().colorScheme === "dark" ? DARK : LIGHT));
}

export function toggleColorScheme() {
  const next: ColorScheme = platformSettings().colorScheme === "dark" ? "light" : "dark";
  setColorScheme(next);
}

export function PageHeader(props: {
  title: string;
  subtitle: string;
  badge?: string;
  right?: Child;
}) {
  const palette = usePalette();
  return (
    <View
      style={{
        flexDirection: "row",
        alignItems: "center",
        justifyContent: "space-between",
        gap: 12,
        paddingBottom: 16,
        borderBottomWidth: 1,
        borderColor: palette().border,
      }}
    >
      <View style={{ flex: 1, gap: 4 }}>
        <View style={{ flexDirection: "row", alignItems: "center", gap: 8 }}>
          <Text style={{ fontSize: 22, fontWeight: "700", color: palette().text }}>
            {props.title}
          </Text>
          <If when={props.badge}>
            {(badge) => (
              <View
                style={{
                  paddingHorizontal: 8,
                  paddingVertical: 2,
                  borderRadius: 999,
                  backgroundColor: palette().accentSoft,
                }}
              >
                <Text style={{ fontSize: 11, fontWeight: "600", color: palette().accent }}>
                  {badge()}
                </Text>
              </View>
            )}
          </If>
        </View>
        <Text style={{ fontSize: 13, color: palette().muted }}>{props.subtitle}</Text>
      </View>
      <If when={props.right}>{props.right}</If>
    </View>
  );
}

export function Section(props: {
  title: string;
  description?: string;
  children?: Child;
  style?: ViewStyle;
}) {
  const palette = usePalette();
  return (
    <View style={{ gap: 10, ...props.style }}>
      <View style={{ gap: 2 }}>
        <Text style={{ fontSize: 15, fontWeight: "600", color: palette().text }}>
          {props.title}
        </Text>
        <If when={props.description}>
          {(desc) => <Text style={{ fontSize: 12, color: palette().muted }}>{desc()}</Text>}
        </If>
      </View>
      {props.children}
    </View>
  );
}

export function Card(props: {
  children?: Child;
  style?: ViewStyle;
  padded?: boolean;
  selectionArea?: boolean;
}) {
  const palette = usePalette();
  return (
    <View
      selectionArea={props.selectionArea}
      style={[
        {
          backgroundColor: palette().surface,
          borderRadius: 12,
          borderWidth: 1,
          borderColor: palette().border,
          padding: props.padded === false ? 0 : 16,
          gap: 12,
        },
        props.style,
      ]}
    >
      {props.children}
    </View>
  );
}

export function ActionButton(props: {
  label: string;
  onClick: () => void;
  variant?: "primary" | "secondary" | "danger";
  disabled?: boolean;
  accessibilityLabel?: string;
  style?: ViewStyle;
}) {
  const palette = usePalette();
  const bg = () => {
    const p = palette();
    const v = props.variant ?? "secondary";
    if (v === "primary") return p.accent;
    if (v === "danger") return p.danger;
    return p.surfaceAlt;
  };
  const fg = () => {
    const p = palette();
    const v = props.variant ?? "secondary";
    return v === "secondary" ? p.text : p.accentText;
  };
  return (
    <View
      role="button"
      focusable={!props.disabled}
      accessibilityLabel={props.accessibilityLabel ?? props.label}
      state={{ disabled: !!props.disabled }}
      onClick={() => {
        if (!props.disabled) props.onClick();
      }}
      hoverStyle={{ opacity: 0.9 }}
      activeStyle={{ opacity: 0.78 }}
      disabledStyle={{ opacity: 0.45 }}
      style={[
        {
          paddingHorizontal: 14,
          paddingVertical: 8,
          borderRadius: 8,
          borderWidth: (props.variant ?? "secondary") === "secondary" ? 1 : 0,
          borderColor: palette().border,
          backgroundColor: bg(),
          alignItems: "center",
          justifyContent: "center",
        },
        props.style,
      ]}
    >
      <Text style={{ fontSize: 13, fontWeight: "600", color: fg() }}>{props.label}</Text>
    </View>
  );
}

export function Chip(props: {
  label: string;
  selected?: boolean;
  onClick: () => void;
}) {
  const palette = usePalette();
  return (
    <View
      role="button"
      focusable
      accessibilityLabel={props.label}
      state={{ selected: !!props.selected }}
      onClick={props.onClick}
      hoverStyle={{ opacity: 0.9 }}
      activeStyle={{ opacity: 0.78 }}
      style={{
        paddingHorizontal: 12,
        paddingVertical: 6,
        borderRadius: 999,
        borderWidth: 1,
        borderColor: props.selected ? palette().accent : palette().border,
        backgroundColor: props.selected ? palette().accent : palette().surface,
      }}
    >
      <Text
        style={{
          fontSize: 12,
          fontWeight: "600",
          color: props.selected ? palette().accentText : palette().text,
        }}
      >
        {props.label}
      </Text>
    </View>
  );
}

export function StatTile(props: { label: string; value: string; accent?: string }) {
  const palette = usePalette();
  return (
    <View
      style={{
        flex: 1,
        minWidth: 110,
        padding: 12,
        borderRadius: 10,
        backgroundColor: palette().surfaceAlt,
        borderWidth: 1,
        borderColor: palette().border,
        gap: 4,
      }}
    >
      <Text style={{ fontSize: 11, color: palette().muted }}>{props.label}</Text>
      <Text style={{ fontSize: 18, fontWeight: "700", color: props.accent ?? palette().text }}>
        {props.value}
      </Text>
    </View>
  );
}

export function MonoLabel(props: { children?: Child; style?: TextProps["style"] }) {
  const palette = usePalette();
  return (
    <Text style={[{ fontFamily: "monospace", fontSize: 12, color: palette().text }, props.style]}>
      {props.children}
    </Text>
  );
}
