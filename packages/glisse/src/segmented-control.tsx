import { split, type Child, type Ref, type ViewProps } from "impasto";
import { forwardNodeRef } from "./glass";
import { Segments } from "./internal/segments";
import type { ControlSize } from "./internal/tokens";

export interface SegmentedControlItem {
  value: string;
  label: Child;
}

export interface SegmentedControlProps extends Omit<ViewProps, "defaultValue"> {
  items: readonly SegmentedControlItem[];
  /** The selected segment's `value`, or `null` for none. */
  value?: string | null;
  defaultValue?: string | null;
  onValueChange?: (value: string) => void;
  /** Its height: `sm` 28, `md` 32 or `lg` 40 px. With none, its own, or the `size` of the Modal it's in. */
  size?: ControlSize;
  ref?: Ref;
}

/**
 * A choice between a few options, as iOS 26's segmented control: a thumb on a
 * track that, held or dragged, lifts into a lens over the labels.
 */
export function SegmentedControl(props: SegmentedControlProps) {
  const [own, rest] = split(props, ["ref"]);
  return (
    <Segments
      ref={(n) => forwardNodeRef(own.ref, n)}
      kind="segmented"
      {...rest}
      items={props.items}
    />
  );
}
