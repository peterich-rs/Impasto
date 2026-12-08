declare module "impasto:test" {
  import type { Child, Node, Rect } from "impasto";

  type NodeId = number;
  type FocusTarget = NodeId | Node;
  export type TestInsets = {
    safeLeft?: number;
    safeTop?: number;
    safeRight?: number;
    safeBottom?: number;
    keyboardLeft?: number;
    keyboardTop?: number;
    keyboardRight?: number;
    keyboardBottom?: number;
  };
  export type TestImageStatus =
    | { status: "loaded"; width: number; height: number }
    | { status: "missing" }
    | { status: "failed"; code: "missing" | "network" | "decode" | "too-large" | "unsupported" | "unauthorized" | "cancelled" | "provider"; message?: string };
  type Role = "generic" | "text" | "button" | "image" | "scroll" | "switch" | "textbox" | "searchbox" | "textarea" | "tablist" | "tab" | "tabpanel" | "checkbox" | "radio" | "radiogroup" | "slider" | "listbox" | "option" | "tree" | "treeitem" | "table" | "combobox" | "menu" | "menuitem" | "separator";
  type Counters = {
    createdNodes: number;
    ffiBatches: number;
    ffiCalls: number;
    styleResolves: number;
    repaintBoundariesDirtied: number;
    updates: number;
    sets: number;
    layoutPasses: number;
    textShapings: number;
    pointers: number;
    edits: number;
  };
  export function test(name: string, run: () => unknown): void;
  export function describe(name: string, register: () => void): void;
  type ExpectedError = RegExp | (new (...args: any[]) => Error) | ((error: unknown) => boolean);
  export const assert: {
    fail(message?: string): never;
    ok(value: unknown, message?: string): asserts value;
    equal(actual: unknown, expected: unknown, message?: string): void;
    notEqual(actual: unknown, expected: unknown, message?: string): void;
    deepEqual(actual: unknown, expected: unknown, message?: string): void;
    match(actual: string, pattern: RegExp, message?: string): void;
    doesNotMatch(actual: string, pattern: RegExp, message?: string): void;
    throws(work: () => unknown, expected?: ExpectedError): void;
    doesNotThrow(work: () => unknown): void;
    rejects(work: PromiseLike<unknown> | (() => PromiseLike<unknown>), expected?: ExpectedError): Promise<void>;
  };
  export function expect<T>(value: T): {
    toBe(value: T): void;
    toEqual(value: unknown): void;
    toBeTruthy(): void;
    toBeFalsy(): void;
    toBeLessThan(value: number): void;
    toBeGreaterThan(value: number): void;
    toBeVisible(): void;
  };
  export function advanceFrames(count?: number, step?: number): Promise<void>;
  export const clock: {
    install(): Promise<void>;
    advance(milliseconds: number): Promise<void>;
  };
  export const screen: {
    mount(render: () => Child): Promise<void>;
    byRole(role: Role, options?: { name?: string }): Promise<NodeId>;
    byLabel(label: string): Promise<NodeId>;
    byText(text: string): Promise<NodeId>;
    nodes(role?: Role | "", label?: string | null): Promise<{ id: NodeId; label: string }[]>;
    rect(node: FocusTarget): (Rect & { w: number; h: number }) | null;
    viewport(width: number, height: number, scale?: number, insets?: TestInsets): Promise<void>;
    imageObservations(): Promise<readonly { node: NodeId; generation: number; source: string }[]>;
    snapshot(name: string): Promise<void>;
    advanceFrames: typeof advanceFrames;
  };
  export const fire: {
    click(node: NodeId): Promise<void>;
    focus(node: FocusTarget): Promise<void>;
    wheel(node: NodeId, dx: number, dy: number): Promise<void>;
    drag(node: NodeId, dx: number, dy: number): Promise<void>;
    swipe(node: NodeId, dx: number, dy: number, durationMs?: number): Promise<void>;
    rotate(node: NodeId, angleRad: number, steps?: number): Promise<void>;
    selection(command: "copy" | "selectAll"): Promise<void>;
    readClipboard(): Promise<string | null>;
    pointer(phase: "down" | "move" | "up" | "cancel", sample: {
      kind?: "mouse" | "touch" | "pen" | "trackpad"; id?: number; x: number; y: number;
    }): Promise<void>;
    back(phase?: "start" | "progress" | "cancel" | "commit", value?: number): Promise<boolean>;
    imeAction(action: "none" | "done" | "next" | "search" | "go" | "send" | "previous" | "newline", client?: number): Promise<void>;
    imageStatus(target: NodeId | string, status: TestImageStatus): Promise<number>;
    replaceText(node: FocusTarget, text: string): Promise<void>;
    imeCompose(node: FocusTarget, text: string, start: number, end: number): Promise<void>;
  };
  export function trace(work: () => unknown): Promise<Counters>;
}
declare module "impasto:test/fixtures" {
  export function readText(relativePath: string): string;
}
