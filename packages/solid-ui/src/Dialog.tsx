import { Show } from "solid-js";
import { StyledText } from "./styled-text.ts";
import { Dialog as DialogPrimitive } from "./primitives/modal.tsx";
import { View } from "./View.tsx";
import type { DialogProps } from "./props.ts";
import { useTheme } from "./use-theme.ts";

export function Dialog(props: DialogProps) {
  const theme = useTheme();
  return (
    <DialogPrimitive
      {...props}
      style={[{ gap: theme().space.m }, ...[props.style].flat()]}
      scrimProps={{
        ...props.scrimProps,
        style: [
          { backgroundColor: theme().color.scrim },
          ...[props.scrimProps?.style].flat(),
        ],
      }}
    >
      <Show when={props.title}>
        <StyledText
          {...props.titleProps}
          defaults={{
            fontSize: theme().fontSize.title,
            fontWeight: theme().weight.emphasis,
            color: theme().color.text,
          }}
        >
          {props.title}
        </StyledText>
      </Show>
      <View
        {...props.contentProps}
        style={[
          { gap: theme().space.s },
          ...[props.contentProps?.style].flat(),
        ]}
      >
        {props.children}
      </View>
    </DialogPrimitive>
  );
}
