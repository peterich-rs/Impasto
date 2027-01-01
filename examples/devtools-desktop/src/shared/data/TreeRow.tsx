import { View, type Child } from "impasto";
import type { Row as Entry } from "@app/devtools-core";
import { Icon } from "../../components/Icons";
import { Badge, Label } from "../../components/ui";
import { useWorkspace, type MenuAction } from "../../state/workspace";
import type { Tone } from "../../theme/tokens";

const INDENT_STEP = 14;
const ROW_HEIGHT = 28;
const MAX_GUIDES = 12;

/**
 * Virtualized row with optional vertical indent guides for hierarchical trees
 * (Views DOM tree, JSON payload tree) and crisp high-density layout.
 */
export function TreeRow(props: {
  row: Entry;
  multiline?: boolean;
  selected?: boolean;
  onClick?: () => void;
  onExpand?: () => void;
  expanded?: boolean;
  onPointerEnter?: () => void;
  onPointerLeave?: () => void;
  kindTone?: Tone;
  showGuides?: boolean;
  children?: Child;
  actions?: () => MenuAction[];
}) {
  const ws = useWorkspace();
  const depth = () => Math.min(props.row.depth, MAX_GUIDES);
  const guides = () => {
    if (!props.showGuides || depth() <= 0) return [];
    return Array.from({ length: depth() }, (_, idx) => idx);
  };
  return (
    <View
      focusable
      state={{ selected: !!props.selected, expanded: !!props.expanded }}
      accessibilityLabel={props.row.name}
      role={props.onClick ? "button" : undefined}
      onSecondaryClick={props.actions ? () => ws.showMenu(props.actions?.() ?? []) : undefined}
      onClick={props.onClick}
      onPointerEnter={props.onPointerEnter}
      onPointerLeave={props.onPointerLeave}
      class="relative w-full min-w-0 flex-row items-center gap-2 pr-3 bg-transparent hover:bg-accent/60 selected:bg-accent/90 focus-visible:ring-1 focus-visible:ring-ring"
      classList={{ "cursor-pointer": !!props.onClick }}
      style={{
        minHeight: ROW_HEIGHT,
        height: props.multiline ? undefined : ROW_HEIGHT,
        paddingLeft: 10 + depth() * INDENT_STEP,
      }}
    >
      <If when={props.showGuides && depth() > 0}>
        <Each of={guides()}>
          {level => (
            <View
              pointerEvents="none"
              class="absolute top-0 bottom-0 w-px"
              classList={{
                "bg-primary/35": !!props.selected && level() === depth() - 1,
                "bg-border/65": !props.selected || level() !== depth() - 1,
              }}
              style={{ left: 16 + level() * INDENT_STEP }}
            />
          )}
        </Each>
      </If>
      <If when={props.row.expandable && props.onExpand}>
        <View
          focusable
          hitSlop={3}
          onClick={event => {
            event.stopPropagation();
            props.onExpand?.();
          }}
          role="button"
          accessibilityLabel={props.expanded ? "Collapse" : "Expand"}
          class="w-4 h-[22px] items-center justify-center shrink-0 rounded hover:bg-accent/80 cursor-pointer"
        >
          <Icon
            name={props.expanded ? "chevronDown" : "chevron"}
            size={11}
            tone={props.expanded ? "accent" : "muted"}
          />
        </View>
      </If>
      <View class="flex-1 min-w-0 flex-row gap-2.5 items-center">
        <View class="min-w-0 flex-1" classList={{ "py-1": !!props.multiline }}>
          <Label lines={props.multiline ? 3 : 1}>{props.row.name}</Label>
        </View>
        <If when={props.row.kind}>
          <If when={props.kindTone} else={<Label mono subtle size={11}>{props.row.kind}</Label>}>
            {tone => <Badge label={props.row.kind} tone={tone()} mono />}
          </If>
        </If>
        <If when={props.row.detail}>
          <View class="min-w-0" classList={{ "flex-1": !props.multiline, "max-w-[22%] shrink": !!props.multiline }}>
            <Label subtle size={11}>{props.row.detail}</Label>
          </View>
        </If>
      </View>
      {props.children}
    </View>
  );
}
