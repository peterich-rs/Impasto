import { Show } from "solid-js";
import { StyledText } from "./styled-text.ts";
import { Sheet as SheetPrimitive } from "./primitives/modal.tsx";
import { StyledView, View } from "./View.tsx";
import type { SheetProps } from "./props.ts";
import { useTheme } from "./use-theme.ts";
import { createScrollController } from "./ScrollController.ts";
import { ScrollArea, bouncing } from "./ScrollArea.tsx";
import { scene } from "@impasto/solid-renderer";

export function Sheet(props: SheetProps) {
  const theme = useTheme();
  const grip = createScrollController();
  return (
    <SheetPrimitive
      {...props}
      componentStyle={{ backgroundColor: theme().color.surface, borderRadius: theme().shape.m }}
      scrimComponentStyle={{ backgroundColor: theme().color.scrim }}
    >
      <Show when={props.dragToDismiss}>
        <ScrollArea
          controller={grip}
          style={{ height: 28 }}
          physics={{
            ...bouncing,
            band: { linear: 1 },
            chain: false,
            accept: "always",
          }}
          onDragEnd={() => {
            const id = grip.node();
            if (id && scene.overscroll(id).y <= -48) props.onClose();
          }}
        >
          <View
            style={{
              width: 32,
              height: 4,
              alignSelf: "center",
              backgroundColor: theme().color.text,
              borderRadius: 2,
            }}
          />
        </ScrollArea>
      </Show>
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
    </SheetPrimitive>
  );
}
