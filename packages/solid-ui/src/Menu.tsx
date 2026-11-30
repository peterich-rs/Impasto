import {
  Menu as HeadlessMenu,
  Popover as HeadlessPopover,
} from "./primitives/overlay.tsx";
import type { MenuProps } from "./props.ts";
import { useTheme } from "./use-theme.ts";

function panel(props: MenuProps, Component: typeof HeadlessPopover) {
  const theme = useTheme();
  return (
    <Component
      {...props}
      style={[
        {
          backgroundColor: theme().color.surface,
          borderRadius: theme().radius.s,
        },
        ...[props.style].flat(),
      ]}
    >
      {props.children}
    </Component>
  );
}

export function Menu(props: MenuProps) {
  return panel(props, HeadlessMenu);
}
export function Popover(props: MenuProps) {
  return panel(props, HeadlessPopover);
}
