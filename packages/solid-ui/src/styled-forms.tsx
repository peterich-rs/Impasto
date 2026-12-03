import { Text, type StyleProps } from "@impasto/solid-renderer";
import {
  Checkbox as BehaviorCheckbox,
  Combobox as BehaviorCombobox,
  RadioGroup as BehaviorRadioGroup,
  RadioRoot,
  Select as BehaviorSelect,
  Slider as BehaviorSlider,
  type Choice,
  type RadioItemProps as BehaviorRadioItemProps,
  type SelectProps as BehaviorSelectProps,
  type SliderProps as BehaviorSliderProps,
  type ToggleProps,
} from "./primitives/forms.tsx";
import { StyledView } from "./View.tsx";
import { minTarget, type Theme } from "./theme.ts";
import { useTheme } from "./use-theme.ts";

function row(theme: Theme) {
  return {
    minHeight: minTarget("md", theme.density), flexDirection: "row", alignItems: "center", gap: theme.space.s,
  } as const;
}

function CheckIndicator(props: { checked: boolean; mixed?: boolean; radio?: boolean; boxProps?: StyleProps }) {
  const theme = useTheme();
  const filled = () => props.checked || props.mixed;
  return (
    <StyledView {...props.boxProps} pointerEvents="none" componentStyle={{
      width: 20, height: 20, flexShrink: 0, borderWidth: 1,
      borderRadius: props.radio ? theme().shape.full : theme().shape.s,
      borderColor: filled() ? theme().color.primary : theme().color.outline,
      backgroundColor: !props.radio && filled() ? theme().color.primary : "transparent",
      alignItems: "center", justifyContent: "center",
    }}>
      {filled() && (props.radio
        ? <StyledView componentStyle={{ width: 10, height: 10, borderRadius: 5, backgroundColor: theme().color.primary }} />
        : <Text style={{ fontSize: 14, color: theme().color.onPrimary }}>{props.mixed ? "−" : "✓"}</Text>)}
    </StyledView>
  );
}

export type CheckboxProps = ToggleProps & { label?: string; boxProps?: StyleProps; labelProps?: StyleProps };
export function Checkbox(props: CheckboxProps) {
  const theme = useTheme();
  return (
    <BehaviorCheckbox
      {...props}
      componentStyle={row(theme())}
      accessibilityLabel={props.accessibilityLabel ?? props.label}
      renderContent={(checked, mixed) => [
        <CheckIndicator checked={checked} mixed={mixed} boxProps={props.boxProps} />,
        typeof props.children !== "function" ? props.children ?? (
          props.label ? <Text {...props.labelProps}>{props.label}</Text> : undefined
        ) : undefined,
      ]}
    />
  );
}

export type RadioItemProps = BehaviorRadioItemProps & { label?: string; boxProps?: StyleProps; labelProps?: StyleProps };
function RadioItem(props: RadioItemProps) {
  const theme = useTheme();
  return (
    <BehaviorRadioGroup.Item
      {...props}
      componentStyle={row(theme())}
      accessibilityLabel={props.accessibilityLabel ?? props.label}
      renderContent={checked => [
        <CheckIndicator radio checked={checked} boxProps={props.boxProps} />,
        typeof props.children !== "function" ? props.children ?? (
          props.label ? <Text {...props.labelProps}>{props.label}</Text> : undefined
        ) : undefined,
      ]}
    />
  );
}

export const RadioGroup = { Root: RadioRoot, Item: RadioItem };

export type SliderProps = BehaviorSliderProps & { trackProps?: StyleProps; fillProps?: StyleProps; thumbProps?: StyleProps };
export function Slider(props: SliderProps) {
  const theme = useTheme();
  const vertical = () => props.orientation === "vertical";
  const thumbSize = 18;
  return (
    <BehaviorSlider
      {...props}
      componentStyle={{
        width: vertical() ? minTarget("md", theme().density) : 160,
        height: vertical() ? 160 : minTarget("md", theme().density),
        alignItems: "center", justifyContent: "center",
        opacity: props.disabled ? 0.5 : 1,
      }}
      renderContent={progress => {
        const percent = () => `${progress * 100}%` as const;
        return (
          <StyledView {...props.trackProps} pointerEvents="none" componentStyle={{
            width: vertical() ? 4 : "100%", height: vertical() ? "100%" : 4,
            position: "relative", backgroundColor: theme().color.outlineVariant, borderRadius: 2,
          }}>
            <StyledView {...props.fillProps} componentStyle={{
              position: "absolute", bottom: 0, left: 0, width: vertical() ? "100%" : percent(),
              height: vertical() ? percent() : "100%", backgroundColor: theme().color.primary, borderRadius: 2,
            }} />
            <StyledView {...props.thumbProps} componentStyle={{
              position: "absolute", left: vertical() ? 2 : percent(),
              top: vertical() ? undefined : 2, bottom: vertical() ? percent() : undefined,
              translateX: -thumbSize / 2, translateY: vertical() ? thumbSize / 2 : -thumbSize / 2,
              width: thumbSize, height: thumbSize, borderRadius: thumbSize / 2,
              backgroundColor: theme().color.primary,
            }} />
          </StyledView>
        );
      }}
    />
  );
}

function menu(theme: Theme) {
  return {
    backgroundColor: theme.color.surface, borderColor: theme.color.outline, borderWidth: 1,
    borderRadius: theme.shape.m, padding: theme.space.s,
  } as const;
}

function option(theme: Theme) {
  return {
    ...row(theme), borderRadius: theme.shape.s, paddingLeft: theme.space.s, paddingRight: theme.space.s,
    color: theme.color.onSurface,
    _selected: { backgroundColor: theme.color.primaryContainer, color: theme.color.onPrimaryContainer },
    _hover: { backgroundColor: theme.color.surfaceContainer },
  } as const;
}

export type SelectProps = BehaviorSelectProps;
export function Select(props: SelectProps) {
  const theme = useTheme();
  return (
    <BehaviorSelect
      {...props}
      triggerStyle={{ ...row(theme()), ...menu(theme()), justifyContent: "space-between", color: theme().color.onSurface }}
      menuStyle={menu(theme())}
      optionStyle={option(theme())}
      renderTrigger={(label, open) => [<Text>{label}</Text>, <Text>{open ? "⌃" : "⌄"}</Text>]}
    />
  );
}

export type ComboboxProps = Parameters<typeof BehaviorCombobox>[0];
export function Combobox(props: ComboboxProps) {
  const theme = useTheme();
  return <BehaviorCombobox {...props} menuStyle={menu(theme())} optionStyle={option(theme())} />;
}

export type { Choice };
