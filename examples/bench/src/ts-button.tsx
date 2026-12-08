import { Text, View, type Child, type StyleProp, type ViewStyle } from "impasto";

export interface ButtonProps {
  title: string;
  onPress?: () => void;
  variant?: "primary" | "secondary" | "danger" | "plain";
  disabled?: boolean;
  class?: string;
  style?: StyleProp<ViewStyle>;
  accessibilityLabel?: string;
  testID?: string;
}

const base = "flex-row items-center justify-center rounded-xl px-4 py-3 disabled:opacity-50";

const variants: Record<NonNullable<ButtonProps["variant"]>, string> = {
  primary:
    "bg-neutral-900 active:bg-neutral-950 text-neutral-50 dark:bg-neutral-50 dark:active:bg-neutral-200 dark:text-neutral-900",
  secondary:
    "bg-neutral-200 active:bg-neutral-300 text-neutral-900 dark:bg-neutral-800 dark:active:bg-[#212121] dark:text-neutral-50",
  danger:
    "bg-red-500 active:bg-red-600 text-neutral-50 dark:bg-red-400 dark:active:bg-red-500 dark:text-red-600",
  plain: "active:bg-neutral-100 text-neutral-950 dark:active:bg-neutral-800 dark:text-neutral-50",
};

export function TsButton(props: ButtonProps): Child {
  return (
    <View
      focusable={!props.disabled}
      role="button"
      accessibilityLabel={props.accessibilityLabel ?? props.title}
      state={{ disabled: !!props.disabled }}
      testID={props.testID}
      onClick={() => {
        if (!props.disabled) props.onPress?.();
      }}
      class={`${base} ${variants[props.variant ?? "primary"]} ${props.class ?? ""}`}
      style={props.style}
    >
      <Text class="text-[16px] font-semibold">{props.title}</Text>
    </View>
  );
}
