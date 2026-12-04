import { bindStyleTo } from "./style.ts";
import { bindNodeRef } from "./ref.ts";
import type { NodeRef, UIChildren } from "../src/jsx.ts";
import type { InlineAlign, InlineAnchor, SpanGradient, TextSpanData } from "../src/scene.ts";
import type { StyleProps } from "../src/style.ts";
import { insert } from "scene";
import { children, createRenderEffect } from "solid-js";

import type { Node, SceneOptions } from "../src/tree.ts";
import { scene } from "./scene.ts";

export type TextGradient = SpanGradient;
export type TextRun = TextSpanData;

export function textContent(value: unknown): string {
  if (typeof value === "function") {
    return textContent((value as () => unknown)());
  }
  if (Array.isArray(value)) {
    return value.map((item) => textContent(item)).join("");
  }
  if (typeof value === "string") {
    return value;
  }
  if (typeof value === "number") {
    return String(value);
  }
  return "";
}

let options: SceneOptions;

export function bindText(next: SceneOptions): void {
  options = next;
}

export type TextProps = StyleProps & {
  ref?: NodeRef;
  runs?: TextRun[];
  children?: unknown;
};

const inlineBox = Symbol("InlineBox");

export interface InlineBoxProps extends StyleProps {
  align?: InlineAlign;
  alt?: string;
  children?: UIChildren;
}

type InlineChild = {
  [inlineBox]: true;
  node: Node;
  readonly align: InlineAlign | undefined;
  readonly alt: string | undefined;
};

/** Wraps one inline layout subtree. Use as a direct child of Text. */
export function InlineBox(props: InlineBoxProps): InlineChild {
  const node = options.createElement("view");
  bindStyleTo(options.styles, node, props);
  insert(node, () => props.children);
  return {
    [inlineBox]: true,
    node,
    get align() { return props.align; },
    get alt() { return props.alt; },
  };
}

function isInlineBox(value: unknown): value is InlineChild {
  return typeof value === "object" && value !== null && inlineBox in value;
}

function isRun(value: unknown): value is TextRun {
  return typeof value === "object" && value !== null && "text" in value
    && typeof value.text === "string";
}

function paragraph(value: unknown, runs: readonly TextRun[] | undefined) {
  const anchors: InlineAnchor[] = [];
  const spans: TextRun[] = [];
  let text = "";
  let styled = false;
  function append(value: unknown): void {
    if (typeof value === "function") {
      append((value as () => unknown)());
    } else if (Array.isArray(value)) {
      for (const item of value) append(item);
    } else if (isInlineBox(value)) {
      anchors.push({ node: value.node, utf16Index: text.length, align: value.align, alt: value.alt });
      text += "\uFFFC";
      spans.push({ text: "\uFFFC" });
    } else if (isRun(value)) {
      text += value.text;
      spans.push(value);
      styled = true;
    } else {
      const plain = textContent(value);
      if (plain) {
        text += plain;
        spans.push({ text: plain });
      }
    }
  }
  if (runs !== undefined) append(runs);
  else append(value);
  return { text, anchors, spans: styled || runs !== undefined ? spans : undefined };
}

export function bindTextChildren(node: Node, read: () => unknown, runs?: () => readonly TextRun[] | undefined): void {
  let attached: Node[] = [];
  let hadSpans = false;
  createRenderEffect(
    () => {
      const value = read();
      const currentRuns = runs?.();
      if (currentRuns === undefined && attached.length === 0 && !hadSpans
        && (typeof value === "string" || typeof value === "number")) return String(value);
      return paragraph(value, currentRuns);
    },
    (value) => {
      if (typeof value === "string") {
        options.replaceText(node, value);
        return;
      }
      const { text, spans, anchors } = value;
      if (!spans && !anchors.length && !attached.length && !hadSpans) {
        options.replaceText(node, text);
        return;
      }
      const next = anchors.map(anchor => anchor.node);
      for (const old of attached) {
        if (!next.includes(old) && options.getParentNode(old) === node) options.removeNode(node, old);
      }
      for (let index = next.length - 1; index >= 0; index--) {
        const child = next[index]!;
        const after = next[index + 1];
        if (options.getParentNode(child) !== node || options.getNextSibling(child) !== after) {
          options.insertNode(node, child, after);
        }
      }
      attached = next;
      if (spans) scene.setTextRuns(node, spans);
      else scene.setText(node, text);
      scene.setTextInlineBoxes(node, anchors);
      hadSpans = spans !== undefined;
    },
  );
}

export function Text(props: TextProps): Node {
  const resolved = children(() => props.runs === undefined ? props.children as never : undefined);
  const node = options.createTextNode("");
  bindNodeRef(node, () => props.ref);
  bindTextChildren(node, resolved, () => props.runs);
  bindStyleTo(options.styles, node, props);
  return node;
}
