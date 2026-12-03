import { Image, Text, type ImageAsset, type NodeHandle, type StyleProps, type ViewStyle } from "@impasto/solid-renderer";
import { createSignal, Show, splitProps } from "solid-js";
import { PressableRoot } from "./Pressable.tsx";
import type { ViewProps } from "./props.ts";
import { Spinner } from "./Spinner.tsx";
import { useTheme } from "./use-theme.ts";
import { StyledView } from "./View.tsx";

export type DividerProps = Omit<ViewProps, "children"> & {
  orientation?: "horizontal" | "vertical";
  thickness?: number;
  inset?: number;
};

export function Divider(props: DividerProps): NodeHandle {
  const theme = useTheme();
  const vertical = () => props.orientation === "vertical";
  return <StyledView {...props} componentStyle={{
    alignSelf: "stretch", flexShrink: 0, backgroundColor: theme().color.outlineVariant,
    width: vertical() ? props.thickness ?? 1 : undefined,
    height: vertical() ? undefined : props.thickness ?? 1,
    marginTop: vertical() ? props.inset : undefined, marginBottom: vertical() ? props.inset : undefined,
    marginLeft: vertical() ? undefined : props.inset, marginRight: vertical() ? undefined : props.inset,
  }} />;
}

export type CardProps = ViewProps & {
  variant?: "elevated" | "outlined" | "filled";
  pressable?: boolean;
};

export function Card(props: CardProps): NodeHandle {
  const theme = useTheme();
  const defaults = (): ViewStyle => ({
    backgroundColor: props.variant === "filled" ? theme().color.surfaceContainer : theme().color.surface,
    borderRadius: theme().shape.l,
    borderWidth: props.variant === "outlined" ? 1 : 0,
    borderColor: theme().color.outlineVariant,
    boxShadow: props.variant === "elevated" ? [{ offset: [0, 2], blurSigma: 4, color: "#00000022" }] : undefined,
    _active: props.pressable ? { opacity: 0.84 } : undefined,
  });
  return (
    <Show when={props.pressable} fallback={<StyledView {...props} componentStyle={defaults()} />}>
      <PressableRoot {...props} componentStyle={defaults()} />
    </Show>
  );
}

export type BadgeProps = Omit<ViewProps, "children"> & {
  count?: number;
  dot?: boolean;
  max?: number;
  tone?: "accent" | "danger" | "neutral";
};

export function Badge(props: BadgeProps): NodeHandle {
  const theme = useTheme();
  const limit = () => props.max ?? 99;
  const label = () => (props.count ?? 0) > limit() ? `${limit()}+` : String(props.count ?? 0);
  return (
    <StyledView {...props} componentStyle={{
      minWidth: props.dot ? 8 : 20, minHeight: props.dot ? 8 : 20, alignSelf: "start",
      paddingLeft: props.dot ? 0 : 5, paddingRight: props.dot ? 0 : 5,
      alignItems: "center", justifyContent: "center", borderRadius: theme().shape.full,
      backgroundColor: props.tone === "danger" ? theme().color.danger
        : props.tone === "neutral" ? theme().color.surfaceContainer : theme().color.primaryContainer,
      color: props.tone === "danger" ? theme().color.background
        : props.tone === "neutral" ? theme().color.onSurfaceContainer : theme().color.onPrimaryContainer,
    }}>
      {!props.dot && <Text>{label()}</Text>}
    </StyledView>
  );
}

export type AvatarProps = Omit<ViewProps, "children"> & {
  source?: string | ImageAsset;
  name?: string;
  size?: number;
};

export function Avatar(props: AvatarProps): NodeHandle {
  const theme = useTheme();
  const [failed, fail] = createSignal<string>();
  const uri = () => typeof props.source === "object" ? props.source.uri : props.source;
  return (
    <StyledView {...props} accessibilityLabel={props.accessibilityLabel ?? props.name} componentStyle={{
      width: props.size ?? 40, height: props.size ?? 40, borderRadius: theme().shape.full, overflow: "clip",
      alignItems: "center", justifyContent: "center", backgroundColor: theme().color.surfaceContainer,
      color: theme().color.onSurfaceContainer,
    }}>
      {uri() !== undefined && uri() !== failed()
        ? <Image source={props.source} style={{ width: "100%", height: "100%", objectFit: "cover" }}
            onError={(event) => fail(event.source)} />
        : <Text>{props.name?.trim().split(/\s+/u).slice(0, 2).map((word) => [...word][0]).join("").toUpperCase()}</Text>}
    </StyledView>
  );
}

export type ProgressBarProps = Omit<ViewProps, "children"> & {
  value?: number;
  indeterminate?: boolean;
  trackProps?: StyleProps;
  fillProps?: StyleProps;
};

export function ProgressBar(props: ProgressBarProps): NodeHandle {
  const theme = useTheme();
  const [progress, viewProps] = splitProps(props, ["value", "indeterminate", "trackProps", "fillProps"]);
  const normalized = () => {
    const value = progress.value ?? 0;
    return Number.isFinite(value) ? Math.min(1, Math.max(0, value)) : 0;
  };
  return (
    <Show when={!progress.indeterminate} fallback={<Spinner {...viewProps} />}>
      <StyledView
        {...viewProps}
        class={progress.trackProps?.class ?? props.class}
        classList={{ ...props.classList, ...progress.trackProps?.classList }}
        style={[...[props.style].flat(), ...[progress.trackProps?.style].flat()]}
        accessibilityValue={props.accessibilityValue ?? `${Math.round(normalized() * 100)}%`}
        componentStyle={{ height: 4, borderRadius: 2, overflow: "clip", backgroundColor: theme().color.surfaceContainer }}
      >
        <StyledView {...progress.fillProps} componentStyle={{
          height: "100%", width: `${normalized() * 100}%`, backgroundColor: theme().color.accent,
        }} />
      </StyledView>
    </Show>
  );
}
