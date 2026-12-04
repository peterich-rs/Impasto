import { createMemo, createRenderEffect, createSignal, For, onCleanup, Show } from "solid-js";
import { scene } from "@impasto/solid-renderer";
import { Clipboard } from "@impasto/clipboard";
import { Button, Row, ScrollArea, SelectableText, SelectionArea, Text, useTheme, View } from "@impasto/solid-ui";
import { errors, setUnseenErrors } from "../store.ts";
import { SourceMap } from "../source-map.ts";
import * as raw from "@impasto/devtools/native";

/** QuickJS stack frames look like `at fn (file.js:12:34)`. */
const FRAME = /^\s*at\s+(?:\S+\s+)?\(?(.+?):(\d+):(\d+)\)?\s*$/;

export function ErrorsPage() {
  const theme = useTheme();
  const [selected, setSelected] = createSignal<number>();
  const [copyState, setCopyState] = createSignal<"idle" | "copied" | "queued">("idle");
  const sourceText = raw.sourceMap?.();
  const source = typeof sourceText === "string" ? SourceMap.load(sourceText) : null;
  const current = createMemo(() => errors().find(entry => entry.seq === selected()));
  let resetCopied: ReturnType<typeof setTimeout> | undefined;
  onCleanup(() => clearTimeout(resetCopied));

  function markCopy(state: "copied" | "queued") {
    setCopyState(state);
    clearTimeout(resetCopied);
    resetCopied = setTimeout(() => setCopyState("idle"), 1500);
  }

  createRenderEffect(
    () => ({ latest: errors().at(-1), current: current() }),
    ({ latest, current }) => {
      if (!current && latest) setSelected(latest.seq);
      setUnseenErrors(0);
    },
  );

  const lines = createMemo(() => (current()?.stack?.split("\n") ?? []).map(label => {
    const match = FRAME.exec(label);
    const position = match ? source?.original(Number(match[2]) - 1, Number(match[3]) - 1) : null;
    if (!position) return { label, context: null };
    return {
      label: `${position.source}:${position.line + 1}:${position.col + 1}`,
      context: source?.context(position.source, position.line) ?? null,
    };
  }));

  function copyStack() {
    const error = current();
    if (!error) return;
    const stack = error.stack ?? "";
    const payload = stack.includes(error.message) ? stack : [error.message, stack].filter(Boolean).join("\n");
    try {
      Clipboard.setString(payload);
      markCopy("copied");
      return;
    } catch {
      // Fall back to the host clipboard bridge when the plugin is unavailable.
    }
    try {
      scene.copyText(payload);
      markCopy("queued");
    } catch {
      setCopyState("idle");
    }
  }

  return (
    <View style={{ width: "100%", flex: 1, minWidth: 0, minHeight: 0, gap: 4 }}>
      <Text style={{ fontSize: 11, color: theme().color.textMuted }}>{errors().length} 条错误</Text>
      <ScrollArea style={current() ? { maxHeight: 132, flexShrink: 0 } : { flex: 1, minHeight: 0 }}>
        <For each={errors().slice(-40)}>
          {error => (
            <Button variant="quiet" size="xs"
              active={current()?.seq === error.seq}
              label={`[${error.source}] ${error.message.split("\n")[0]}`}
              style={{ justifyContent: "flex-start", minWidth: 0 }}
              onClick={() => { setCopyState("idle"); clearTimeout(resetCopied); setSelected(error.seq); }} />
          )}
        </For>
      </ScrollArea>
      <Show when={current()}>
        <Row style={{ flexShrink: 0, justifyContent: "flex-end" }}>
          <Button size="xs" variant="quiet"
            label={copyState() === "copied" ? "已复制" : copyState() === "queued" ? "已请求复制" : "复制堆栈"}
            onClick={copyStack} />
        </Row>
        <ScrollArea style={{ flex: 1, minHeight: 0, width: "100%" }}>
          <SelectionArea style={{ flex: 1, minHeight: 0, width: "100%", gap: 2 }}>
            <SelectableText style={{ fontSize: 11, color: theme().color.danger }}>{current()?.message}</SelectableText>
            <For each={lines()}>
              {line => (
                <SelectableText style={{ fontSize: 10, color: theme().color.text, fontFamily: "Monospace" }}>
                  {line.context ? `${line.label}\n${line.context}` : line.label}
                </SelectableText>
              )}
            </For>
          </SelectionArea>
        </ScrollArea>
      </Show>
    </View>
  );
}
