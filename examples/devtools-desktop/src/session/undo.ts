import { cleanup, computed, signal, untracked, type Accessor } from "impasto";
import * as core from "@app/devtools-core";
import type { Tone } from "../theme/tokens";

export type ClearScope = "frames" | "network" | "logs";
export type UndoKind = "clear" | "disconnect" | "ui";
export type ClearHandler = () => (() => void) | void;

export type UndoEntry = {
  kind: UndoKind;
  generation: string;
  label: string;
  detail?: string;
  undo: () => void | Promise<void>;
};

export type NotifyFn = (
  text: string,
  options?: {
    detail?: string;
    tone?: Tone;
    actionLabel?: string;
    onAction?: () => void | Promise<void>;
  },
) => void;

export function createUndoController(
  generation: Accessor<string>,
  notify: NotifyFn,
) {
  const undoEntry = signal<UndoEntry | undefined>(undefined);
  const clearHandlers = new Map<ClearScope, Set<ClearHandler>>();

  function onClearScope(scope: ClearScope, handler: ClearHandler) {
    let handlers = clearHandlers.get(scope);
    if (!handlers) {
      handlers = new Set();
      clearHandlers.set(scope, handlers);
    }
    handlers.add(handler);
    cleanup(() => {
      handlers?.delete(handler);
      if (handlers && handlers.size === 0) clearHandlers.delete(scope);
    });
  }

  const canUndo = computed(() => undoEntry() !== undefined);
  const lastUndoLabel = computed(() => undoEntry()?.label ?? "");

  function pushUndo(
    label: string,
    undo: () => void | Promise<void>,
    detail?: string,
    kind: UndoKind = "ui",
  ) {
    undoEntry.set({ kind, generation: generation(), label, detail, undo });
    notify(label, {
      detail,
      tone: "default",
      actionLabel: "Undo",
      onAction: () => void undoLast(),
    });
  }

  async function undoLast() {
    const item = undoEntry();
    if (!item) return;
    if (item.kind !== "disconnect" && item.generation !== generation()) {
      undoEntry.set(undefined);
      return;
    }
    undoEntry.set(undefined);
    try {
      await item.undo();
      notify(`Restored: ${item.label}`, { tone: "ok" });
    } catch (error) {
      notify(String(error), { tone: "danger" });
    }
  }

  function invalidateForGeneration() {
    const current = untracked(undoEntry);
    if (current && current.kind !== "disconnect") {
      undoEntry.set(undefined);
    }
  }

  function clearScope(
    scope: ClearScope,
    label: string,
    onCleared?: () => void,
    onRestored?: () => void,
  ) {
    try {
      core.clearSession(scope);
      const restorers: (() => void)[] = [];
      for (const handler of clearHandlers.get(scope) ?? []) {
        const restore = handler();
        if (restore) restorers.push(restore);
      }
      onCleared?.();
      pushUndo(
        label,
        async () => {
          await core.undoClear();
          for (const restore of restorers) restore();
          onRestored?.();
        },
        undefined,
        "clear",
      );
    } catch (error) {
      notify(String(error), { tone: "danger" });
    }
  }

  return {
    canUndo,
    lastUndoLabel,
    pushUndo,
    undoLast,
    onClearScope,
    clearScope,
    invalidateForGeneration,
  };
}
