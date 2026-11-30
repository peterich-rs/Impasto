import { Show } from "solid-js";
import { StyledText } from "./styled-text.ts";
import { Sheet as SheetPrimitive } from "./primitives/modal.tsx";
import { View } from "./View.tsx";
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
      style={[
        {
          backgroundColor: theme().color.surface,
          borderRadius: theme().radius.m,
        },
        ...[props.style].flat(),
      ]}
      scrimProps={{
        ...props.scrimProps,
        style: [
          { backgroundColor: theme().color.scrim },
          ...[props.scrimProps?.style].flat(),
        ],
      }}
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
    </SheetPrimitive>
  );
}
