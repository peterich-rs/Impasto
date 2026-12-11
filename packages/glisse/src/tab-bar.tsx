import { split, type Child, type Ref, type ViewProps } from "impasto";
import { forwardNodeRef } from "./glass";
import { Segments } from "./internal/segments";

export interface TabBarItem {
  value: string;
  label: Child;
  /** An icon drawn above the label, as in an iOS tab bar. */
  icon?: Child;
  /** Optional route/href associated with the tab. */
  href?: string;
}

export interface TabBarProps extends Omit<ViewProps, "defaultValue"> {
  items: readonly TabBarItem[];
  /** The selected tab's `value`, or `null` for none. */
  value?: string | null;
  defaultValue?: string | null;
  onValueChange?: (value: string) => void;
  /** Optional navigation handler called when a tab with `href` is selected. */
  onNavigate?: (href: string, item: TabBarItem) => void;
  /** Compatibility slot accepted by Glisse Web API. */
  link?: unknown;
  ref?: Ref;
}

/**
 * A row of tabs on glass, as iOS 26's tab bar: the selection springs between
 * them, follows a drag, and lifts into a lens while held.
 */
export function TabBar(props: TabBarProps) {
  const [own, rest] = split(props, ["ref", "link"]);
  return (
    <Segments
      ref={(n) => forwardNodeRef(own.ref, n)}
      kind="tabs"
      {...rest}
      items={props.items}
    />
  );
}
