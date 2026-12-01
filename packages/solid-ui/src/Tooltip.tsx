import { Anchored, Portal, Text } from "@impasto/solid-renderer";
import type { TooltipProps } from "./props.ts";
import { useTheme } from "./use-theme.ts";

export function Tooltip(props: TooltipProps) {
  const theme = useTheme();
  return <Portal when={props.open && !!props.anchor}>
      <Anchored anchor={props.anchor} flip shift class={props.class} classList={props.classList} ref={props.ref}
        style={[{ padding: theme().space.s, borderRadius: theme().radius.s, backgroundColor: theme().color.surface },
          ...[props.style].flat()]}>
        <Text {...props.textProps}>{props.text}</Text>
      </Anchored>
  </Portal>;
}
