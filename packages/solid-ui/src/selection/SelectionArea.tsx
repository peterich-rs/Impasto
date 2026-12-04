import { Portal, onBack, onFrame, onLayout, requestFrame, scene, type NodeHandle, type NodeRef, type StyleProps, type UIChildren } from "@impasto/solid-renderer";
import { Show, createMemo, createRenderEffect, createSignal, untrack } from "solid-js";
import { View } from "../View.tsx";
import { useOverlay } from "../overlay/OverlayRoot.tsx";
import { SelectionHandle, selectionControlHeight, type HandlePoint } from "./Handles.tsx";
import { SelectionToolbar } from "./Toolbar.tsx";
import { SelectionAreaContext, type SelectionAction, type SelectionAreaController, type SelectionEndpoint } from "./context.ts";

export interface SelectionAreaProps extends StyleProps {
  children: UIChildren;
  autoFocus?: boolean;
  ref?: NodeRef;
  selectionColor?: string;
  showHandles?: "auto" | "always" | "never";
  actions?: readonly SelectionAction[];
  onSelectionChange?: (text: string) => void;
}

type Range = { base: SelectionEndpoint; extent: SelectionEndpoint };
type End = keyof Range;
type Geometry = { base: HandlePoint | null; extent: HandlePoint | null };
const emptyGeometry: Geometry = { base: null, extent: null };
const equalPoint = (a: HandlePoint | null, b: HandlePoint | null) =>
  a === b || (a !== null && b !== null && a.x === b.x && a.y === b.y);
const clamp = (x: number, min: number, max: number) => Math.min(max, Math.max(min, x));

export function SelectionArea(props: SelectionAreaProps): NodeHandle {
  const overlay = useOverlay();
  const participants = new Set<NodeHandle>();
  const [participantVersion, setParticipantVersion] = createSignal(0);
  const [layoutVersion, setLayoutVersion] = createSignal(0);
  const [range, setRange] = createSignal<Range>();
  const [touch, setTouch] = createSignal(false);
  const [dragging, setDragging] = createSignal<End>();
  const [geometry, setGeometry] = createSignal(emptyGeometry);
  function updateGeometry(next: Geometry) {
    const old = geometry();
    if (!equalPoint(old.base, next.base) || !equalPoint(old.extent, next.extent)) setGeometry(next);
  }
  let root: NodeHandle | null = null;
  let bodyPointer: string | undefined;
  let handlePointer: string | undefined;
  let finger: HandlePoint | undefined;
  let handleOffset: HandlePoint = { x: 0, y: 0 };
  let handlePress: { end: End; pointer: string; offset: HandlePoint } | undefined;
  let previousTap: { node: NodeHandle; point: HandlePoint; at: number; count: number } | undefined;
  let toolbarPress = false;

  function ordered() {
    return [...participants].filter(node => scene.hasNode(node)).map((node, index) => ({ node, index, rect: scene.sceneRect(node) }))
      .sort((a, b) => a.rect.y - b.rect.y || a.rect.x - b.rect.x || a.index - b.index);
  }

  const normalized = createMemo(() => {
    const active = range();
    if (!active) return;
    participantVersion();
    layoutVersion();
    const nodes = ordered();
    const indexByNode = new Map(nodes.map(({ node }, index) => [node, index]));
    const a = indexByNode.get(active.base.node) ?? -1;
    const b = indexByNode.get(active.extent.node) ?? -1;
    if (a < 0 || b < 0) return;
    const forward = a < b || (a === b && active.base.unit <= active.extent.unit);
    return {
      nodes, indexByNode, forward,
      start: forward ? active.base : active.extent,
      end: forward ? active.extent : active.base,
      first: Math.min(a, b), last: Math.max(a, b),
    };
  });

  function interval(state: NonNullable<ReturnType<typeof normalized>>, node: NodeHandle, index: number) {
    const length = scene.textLength(node);
    return [
      index === state.first ? clamp(state.start.unit, 0, length) : 0,
      index === state.last ? clamp(state.end.unit, 0, length) : length,
    ] as const;
  }

  function getSelectedText(): string {
    const state = normalized();
    if (!state) return "";
    return state.nodes.slice(state.first, state.last + 1).map(({node}, index) => {
      const [a, b] = interval(state, node, state.first + index);
      return scene.copyTextRange(node, a, b);
    }).join("\n");
  }

  function pointEndpoint(point: HandlePoint, preferred?: NodeHandle): SelectionEndpoint | undefined {
    let target = preferred;
    let distance = Infinity;
    if (target === undefined) {
      for (const { node } of ordered()) {
        const box = scene.visibleSceneRect(node);
        if (box.w <= 0 || box.h <= 0) continue;
        const dx = Math.max(box.x - point.x, 0, point.x - box.x - box.w);
        const dy = Math.max(box.y - point.y, 0, point.y - box.y - box.h);
        const next = dx * dx + dy * dy;
        if (next < distance) {
          target = node;
          distance = next;
        }
      }
    }
    if (target !== undefined) return { node: target, unit: scene.caretAt(target, point.x, point.y).unit };
  }

  function clear() {
    bodyPointer = handlePointer = undefined;
    finger = handlePress = undefined;
    setDragging(undefined);
    setRange(undefined);
  }

  function selectAll() {
    const nodes = ordered();
    const first = nodes[0]?.node;
    const last = nodes.at(-1)?.node;
    if (first && last) setRange({ base: { node: first, unit: 0 }, extent: { node: last, unit: scene.textLength(last) } });
  }

  function update(end: End, point: HandlePoint) {
    const selected = range();
    const next = pointEndpoint(point);
    if (!selected || !next) return;
    const old = selected[end];
    if (next.node !== old.node || next.unit !== old.unit) setRange({ ...selected, [end]: next });
  }

  const context: SelectionAreaController = {
    register({ node }) {
      participants.add(node);
      if (untrack(range)) setParticipantVersion(version => version + 1);
      return () => {
        if (!participants.delete(node)) return;
        const current = untrack(range);
        if (!current) return;
        if (current.base.node === node || current.extent.node === node) clear();
        else setParticipantVersion(version => version + 1);
      };
    },
    range(node) {
      const state = normalized();
      if (!state) return;
      const index = state.indexByNode.get(node);
      if (index !== undefined && index >= state.first && index <= state.last) return interval(state, node, index);
    },
    begin(point, node, pointer) {
      if (handlePointer || bodyPointer) return;
      const start = pointEndpoint(point, node);
      if (!start) return;
      bodyPointer = pointer;
      setTouch(false);
      const now = performance.now();
      const last = previousTap;
      const count = last?.node === node && now - last.at < 450
        && Math.hypot(last.point.x - point.x, last.point.y - point.y) < 5 ? last.count + 1 : 1;
      previousTap = { node, point, at: now, count };
      if (count === 2) {
        const word = scene.wordRange(node, start.unit);
        setRange({ base: { node, unit: word.start }, extent: { node, unit: word.end } });
      } else if (count >= 3) {
        setRange({ base: { node, unit: 0 }, extent: { node, unit: scene.textLength(node) } });
      } else {
        setRange({ base: start, extent: start });
      }
      if (root) scene.focus(root);
    },
    longPress(node) {
      if (handlePointer || bodyPointer) return;
      const endpoint = pointEndpoint(scene.pointerPosition(), node);
      if (!endpoint) return;
      const word = scene.wordRange(node, endpoint.unit);
      setTouch(true);
      setRange({ base: { node, unit: word.start }, extent: { node, unit: word.end } });
      if (root) scene.focus(root);
    },
    dragBody() {
      if (bodyPointer === scene.pointerId()) update("extent", scene.pointerPosition());
    },
    endBody(pointer) { if (bodyPointer === pointer) bodyPointer = undefined; },
    clear,
    selectionColor: () => props.selectionColor ?? "#3a78e64d",
  };

  const selected = createMemo(() => {
    const value = range();
    return value !== undefined && (value.base.node !== value.extent.node || value.base.unit !== value.extent.unit);
  });
  const touchControls = () => (selected() || dragging() !== undefined) && props.showHandles !== "never"
    && (props.showHandles === "always" || touch());
  const [published, publish] = createSignal("");

  function refresh() {
    const state = normalized();
    const value = getSelectedText();
    if (value !== published()) {
      publish(value);
      props.onSelectionChange?.(value);
    }
    if (!state || !touchControls()) {
      updateGeometry(emptyGeometry);
      return;
    }
    const point = (edge: SelectionEndpoint, upstream: boolean) => {
      const caret = scene.caretSceneRect(edge.node, edge.unit, upstream);
      const visible = scene.visibleSceneRect(edge.node);
      const x = caret.x;
      const y = upstream ? caret.y + caret.h : caret.y;
      if (visible.h <= 0 || x < visible.x - 1 || x > visible.x + visible.w + 1
        || y < visible.y - 1 || y > visible.y + visible.h + 1) return null;
      return { x, y };
    };
    const start = point(state.start, false);
    const end = point(state.end, true);
    const next = state.forward ? { base: start, extent: end } : { base: end, extent: start };
    const active = dragging();
    if (active && !next[active]) next[active] = geometry()[active];
    updateGeometry(next);
  }

  createRenderEffect(() => [range(), participantVersion(), layoutVersion()], refresh);
  createRenderEffect(
    () => {
      if (!range()) return null;
      participantVersion();
      return [...participants];
    },
    nodes => (nodes && nodes.length > 0 ? onLayout(() => setLayoutVersion(version => version + 1), nodes) : undefined),
  );
  createRenderEffect(() => selected() || dragging() !== undefined, active => {
    if (!active) return;
    const release = overlay.register({ modal: false, close: clear });
    const stopBack = onBack(250, () => { clear(); return true; });
    const stopFrame = onFrame(() => {
      const current = range();
      const endpoint = dragging();
      if (current && endpoint && finger) {
        const scroller = scene.scrollAncestor(current[endpoint].node);
        if (scroller) {
          const box = scene.visibleSceneRect(scroller);
          const old = scene.scrollOffset(scroller);
          const limits = scene.scrollLimits(scroller);
          const speed = (at: number, lo: number, hi: number) =>
            at < lo + 24 ? Math.max(-12, (at - lo - 24) * 0.25)
              : at > hi - 24 ? Math.min(12, (at - hi + 24) * 0.25) : 0;
          const x = clamp(old.x + speed(finger.x, box.x, box.x + box.w), 0, limits.x);
          const y = clamp(old.y + speed(finger.y, box.y, box.y + box.h), 0, limits.y);
          if (x !== old.x || y !== old.y) {
            scene.setScrollOffset(scroller, x, y);
            moveHandle(endpoint);
            requestFrame();
          }
        }
      }
      refresh();
    });
    return () => { stopFrame(); stopBack(); release(); };
  });

  function pressHandle(end: End, down: HandlePoint, pointer: string) {
    const point = geometry()[end];
    if (!point || handlePointer) return;
    handlePress = { end, pointer, offset: { x: point.x - down.x, y: point.y - down.y } };
  }

  function startHandle(end: End) {
    const press = handlePress;
    const pointer = scene.pointerId();
    if (handlePointer || !pointer) return;
    handlePointer = pointer;
    finger = scene.pointerPosition();
    handleOffset = press?.end === end && press.pointer === pointer ? press.offset : { x: 0, y: 0 };
    setDragging(end);
  }

  function moveHandle(end: End) {
    if (dragging() !== end) return;
    if (scene.pointerId() === handlePointer) finger = scene.pointerPosition();
    if (finger) update(end, { x: finger.x + handleOffset.x, y: finger.y + handleOffset.y });
  }

  function endHandle(end: End) {
    if (dragging() !== end || scene.pointerId() !== handlePointer) return;
    handlePointer = undefined;
    finger = handlePress = undefined;
    setDragging(undefined);
    refresh();
  }

  const actions = createMemo(() => {
    const builtins: SelectionAction[] = [
      { id: "copy", label: "Copy", onSelect: (text, done) => { scene.copyText(text); done(); } },
      { id: "selectAll", label: "Select All", onSelect: () => selectAll() },
    ];
    const actions = new Map(builtins.map(action => [action.id, action]));
    for (const action of props.actions ?? []) actions.set(action.id, action);
    return [...actions.values()];
  });

  function key(name: string) {
    if (name === "Copy" && selected()) { scene.copyText(getSelectedText()); return true; }
    if (name === "SelectAll") { selectAll(); return true; }
    if (name === "Escape" && range()) { clear(); return true; }
    const state = range();
    if (!state) return false;
    const shift = name.startsWith("Shift+");
    const direction = shift ? name.slice(6) : name;
    const { node, unit } = state.extent;
    let next: SelectionEndpoint;
    if (direction === "Left" || direction === "Right") {
      const forward = direction === "Right";
      const step = scene.textGraphemeStep(node, unit, forward);
      next = { node, unit: step };
      if (step === unit) {
        const nodes = ordered();
        const index = nodes.findIndex(item => item.node === node) + (forward ? 1 : -1);
        const neighbor = nodes[index];
        if (neighbor) next = { node: neighbor.node, unit: forward ? 0 : scene.textLength(neighbor.node) };
      }
    } else if (direction === "Up" || direction === "Down") {
      const caret = scene.caretSceneRect(node, unit, false);
      next = pointEndpoint({
        x: caret.x, y: caret.y + (direction === "Up" ? -caret.h / 2 : caret.h * 1.5),
      }) ?? state.extent;
    } else return false;
    setRange({ base: shift ? state.base : next, extent: next });
    return true;
  }

  const toolbarAnchor = () => {
    if (!touchControls() || dragging() || !selected()) return null;
    const { base, extent } = geometry();
    const first = base ?? extent;
    if (!first) return null;
    const second = extent ?? first;
    const x = (first.x + second.x) / 2;
    const clearance = selectionControlHeight + 8;
    const above = Math.min(first.y, second.y) - clearance;
    const below = Math.max(first.y, second.y) + clearance;
    const { padding, height, viewInsets } = scene.windowMetrics();
    const top = above - padding.top;
    const bottom = height - Math.max(padding.bottom, viewInsets.bottom) - below;
    if (top >= selectionControlHeight || top >= bottom) {
      return { point: { x, y: above }, placement: "top" as const };
    }
    return { point: { x, y: below }, placement: "bottom" as const };
  };

  return <SelectionAreaContext value={context}>
    <View ref={node => {
      root = node;
      props.ref?.(node);
      if (node && props.autoFocus) {
        queueMicrotask(() => {
          if (root === node && scene.hasNode(node)) scene.focus(node);
        });
      }
    }} focusable onKey={key}
      onPointerDown={event => {
        const inText = ordered().some(({ rect }) => event.sceneX >= rect.x && event.sceneX <= rect.x + rect.w
          && event.sceneY >= rect.y && event.sceneY <= rect.y + rect.h);
        if (!inText) clear();
      }}
      onBlur={() => { if (!toolbarPress) clear(); }}
      style={props.style} class={props.class} classList={props.classList}
    >
      {props.children}
      <Show when={touchControls()}>
        <Portal>
          {(["base", "extent"] as const).map(end =>
            <SelectionHandle point={geometry()[end]} leading={normalized()?.forward === (end === "base")}
              android={scene.platformName() === "android"} color="#2870d9"
              down={(point, pointer) => pressHandle(end, point, pointer)}
              begin={() => startHandle(end)} move={() => moveHandle(end)} end={() => endHandle(end)}
            />
          )}
          <SelectionToolbar point={toolbarAnchor()?.point ?? { x: 0, y: 0 }}
            placement={toolbarAnchor()?.placement ?? "top"} visible={!!toolbarAnchor()} actions={actions()}
            press={() => { toolbarPress = true; }}
            release={() => { toolbarPress = false; }}
            choose={action => {
              action.onSelect(getSelectedText(), clear);
              if (range() && root) scene.focus(root);
            }} />
        </Portal>
      </Show>
    </View>
  </SelectionAreaContext> as NodeHandle;
}
