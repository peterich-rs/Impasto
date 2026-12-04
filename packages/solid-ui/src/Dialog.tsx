import { Show } from "solid-js";
import { StyledText } from "./styled-text.ts";
import { Dialog as DialogPrimitive } from "./primitives/modal.tsx";
import { StyledView } from "./View.tsx";
import type { DialogProps } from "./props.ts";
import { useTheme } from "./use-theme.ts";

export function Dialog(props: DialogProps) {
  const theme = useTheme();
  return (
    <DialogPrimitive
      {...props}
      componentStyle={{
        backgroundColor: theme().color.surface,
        borderRadius: theme().shape.l,
        borderWidth: 1,
        borderColor: theme().color.outlineVariant,
        padding: theme().space.l,
        maxWidth: "90%",
        gap: theme().space.m,
      }}
      scrimComponentStyle={{ backgroundColor: theme().color.scrim }}
    >
      <Show when={props.title}>
        <StyledText
          {...props.titleProps}
          defaults={{
            fontSize: theme().typography.title.size,
            fontWeight: theme().typography.title.weight,
            color: theme().color.text,
          }}
        >
          {props.title}
        </StyledText>
      </Show>
      <StyledView {...props.contentProps} componentStyle={{ gap: theme().space.s }}>
        {props.children}
      </StyledView>
    </DialogPrimitive>
  );
}
