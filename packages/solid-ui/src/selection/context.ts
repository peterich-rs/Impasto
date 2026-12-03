import { createContext, type Accessor } from "solid-js";
import type { NodeHandle } from "@impasto/solid-renderer";

export interface SelectionEndpoint {
  node: NodeHandle;
  unit: number;
}

export interface SelectionParticipant {
  node: NodeHandle;
}

export interface SelectionAction {
  id: string;
  label: string;
  onSelect: (selectedText: string, clear: () => void) => void;
}

export interface SelectionAreaController {
  register(participant: SelectionParticipant): () => void;
  range(node: NodeHandle): readonly [number, number] | undefined;
  begin(point: { x: number; y: number }, node: NodeHandle, pointer: string): void;
  longPress(node: NodeHandle): void;
  dragBody(): void;
  endBody(pointer: string): void;
  clear(): void;
  selectionColor: Accessor<string>;
}

export const SelectionAreaContext = createContext<SelectionAreaController>();
