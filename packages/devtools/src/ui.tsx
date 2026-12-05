import { Input, Text, View, colorScheme, type TextProps, type ViewProps, type InputProps } from "impasto";

const dark = {
  background: "#18181b", surface: "#27272a", text: "#fafafa", textMuted: "#a1a1aa",
  primary: "#a5b4fc", onPrimary: "#18181b", danger: "#fb7185", warning: "#fbbf24", success: "#4ade80", scrim: "#00000080",
};
const light = {
  background: "#fafafa", surface: "#e4e4e7", text: "#18181b", textMuted: "#52525b",
  primary: "#4338ca", onPrimary: "#ffffff", danger: "#be123c", warning: "#92400e", success: "#166534", scrim: "#00000066",
};

export function useTheme() {
  return () => ({ color: colorScheme() === "dark" ? dark : light });
}

export function Row(props: ViewProps) {
  return <View class="flex-row" {...props} />;
}

export function SelectableText(props: TextProps) {
  return <Text {...props} selectable />;
}

export function SelectionArea(props: ViewProps) {
  return <View {...props} selectionArea />;
}

export function Button(props: ViewProps & { label: string; variant?: string; size?: string; active?: boolean }) {
  const theme = useTheme();
  return <View class="items-center justify-center rounded px-2 py-1" role="button" focusable
    accessibilityLabel={props.accessibilityLabel ?? props.label}
    onClick={props.onClick} state={{ selected: !!props.active }}
    style={[{ backgroundColor: props.variant === "ghost" ? "transparent" : theme().color.surface }, props.style]}
    selectedStyle={{ backgroundColor: theme().color.primary }} hoverStyle={{ opacity: 0.82 }}>
    <Text style={{ fontSize: 11, color: props.active ? theme().color.onPrimary : theme().color.text }}>{props.label}</Text>
  </View>;
}

export function Field(props: { value: string; placeholder: string; onChange: (value: string) => void; style?: InputProps["style"]; controlProps?: ViewProps; textProps?: TextProps }) {
  const theme = useTheme();
  return <Input class="min-h-6 rounded px-2 text-xs" style={[{ backgroundColor: theme().color.surface, color: theme().color.text }, props.style, props.controlProps?.style, props.textProps?.style]}
    value={props.value} placeholder={props.placeholder} onChange={props.onChange} />;
}
