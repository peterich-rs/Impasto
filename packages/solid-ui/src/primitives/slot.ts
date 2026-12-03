import type { NodeHandle, NodeRef, UIChildren, ViewEvents } from "@impasto/solid-renderer";

export const slotEvents = [
  "onClick", "onKey", "onText", "onPress", "onRelease", "onFocus", "onBlur",
  "onHover", "onLeave", "onPointerEnter", "onPointerLeave",
] as const;

export type SlotEventHandlers = Pick<ViewEvents, (typeof slotEvents)[number]>;

export function composeEventHandler<A extends unknown[]>(
  ours: ((...args: A) => boolean | void) | undefined,
  theirs: ((...args: A) => boolean | void) | undefined,
): ((...args: A) => boolean | void) | undefined {
  if (!ours || !theirs) return ours ?? theirs;
  return (...args) => {
    if (theirs(...args) === true) return true;
    const event = args[0];
    if (typeof event === "object" && event !== null && "defaultPrevented" in event && event.defaultPrevented) return;
    return ours(...args);
  };
}

export type SlotHostProps = {
  /** Attach to the single host returned by the factory. Compose with any local ref. */
  ref: NodeRef;
  children?: UIChildren;
  handlers?: SlotEventHandlers;
};

export type SlotHost = (props: SlotHostProps) => NodeHandle;

export function composeSlotRefs(...refs: readonly (NodeRef | undefined)[]): NodeRef {
  return node => {
    for (const ref of refs) ref?.(node);
  };
}
