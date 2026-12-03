import { For, createContext, createSignal, untrack, useContext, type Accessor } from "solid-js";
import type { NodeHandle, UIChildren } from "@impasto/solid-renderer";
import { Toast } from "./Toast.tsx";
import { useTheme } from "./use-theme.ts";

export type ToastId = number;
export type ToastMessage = {
  text: string;
  durationMs?: number;
  tone?: "neutral" | "danger" | "success";
};
type ToastEntry = { readonly id: ToastId; message: ToastMessage; open: Accessor<boolean>; close(): void };

export function createToastManager(options: { maxVisible?: number; position?: "start" | "end" } = {}) {
  const [entries, setEntries] = createSignal<readonly ToastEntry[]>([]);
  const limit = () => Math.max(1, Math.floor(options.maxVisible ?? 1));
  let nextId = 1;
  return {
    visible: () => entries().slice(0, limit()),
    position: () => options.position ?? "end",
    show(message: ToastMessage): ToastId {
      const id = nextId++;
      const [open, setOpen] = createSignal(true);
      setEntries((list) => [...list, { id, message, open, close: () => setOpen(false) }]);
      return id;
    },
    dismiss(id: ToastId): void {
      const list = entries();
      const index = list.findIndex((entry) => entry.id === id);
      if (index < 0) return;
      if (index < limit()) list[index]?.close();
      else setEntries(list.filter((entry) => entry.id !== id));
    },
    remove(id: ToastId): void {
      setEntries((list) => list.filter((entry) => entry.id !== id));
    },
  };
}

type ToastManager = ReturnType<typeof createToastManager>;
const ToastContext = createContext<ToastManager>();

export function useToast(): Pick<ToastManager, "show" | "dismiss"> {
  const manager = useContext(ToastContext);
  if (!manager) throw new Error("useToast requires a ToastProvider");
  return manager;
}

export function ToastProvider(props: { manager?: ToastManager; children?: UIChildren }): NodeHandle {
  const manager = untrack(() => props.manager ?? createToastManager());
  const theme = useTheme();
  return (
    <ToastContext value={manager}>
      {props.children}
      <For each={manager.visible()}>
        {(entry, index) => (
          <Toast open={entry.open()} text={entry.message.text} durationMs={entry.message.durationMs}
            onClose={() => manager.dismiss(entry.id)}
            onClosed={() => manager.remove(entry.id)}
            style={{
              bottom: theme().space.l + index() * 56,
              left: manager.position() === "start" ? theme().space.l : undefined,
              right: manager.position() === "start" ? "auto" : undefined,
            }}
            textProps={{ style: {
              color: entry.message.tone === "danger" ? theme().color.danger
                : entry.message.tone === "success" ? theme().color.success : undefined,
            } }}
          />
        )}
      </For>
    </ToastContext>
  );
}
