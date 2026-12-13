import { computed, effect, selector, signal, cleanup, Scroll, Text, View } from "impasto";
import { Button, Row, SelectableText, SelectionArea, useTheme } from "../ui.tsx";
import { Clipboard } from "@impasto/clipboard";

import { errors, unseenErrors } from "../store.ts";
import { SourceMap } from "../source-map.ts";
import * as raw from "@impasto/devtools/native";

/** QuickJS stack frames look like `at fn (file.js:12:34)`. */
const FRAME = /^\s*at\s+(?:\S+\s+)?\(?(.+?):(\d+):(\d+)\)?\s*$/;

export function ErrorsPage() {
  const theme = useTheme();
  const selected = signal<number | undefined>(undefined);
  const isSelectedError = selector(selected);
  const copyState = signal<"idle" | "copied">("idle");
  const sourceText = raw.sourceMap?.();
  const source = typeof sourceText === "string" ? SourceMap.load(sourceText) : null;
  const recentErrors = computed(() => errors().slice(-40));
  const current = computed(() => errors().find(entry => entry.seq === selected()));
  let resetCopied: ReturnType<typeof setTimeout> | undefined;
  cleanup(() => clearTimeout(resetCopied));

  function markCopy(state: "copied") {
    copyState.set(state);
    clearTimeout(resetCopied);
    resetCopied = setTimeout(() => copyState.set("idle"), 1500);
  }

  effect(() => {
    const latest = errors().at(-1);
    if (!current() && latest) selected.set(latest.seq);
    unseenErrors.set(0);
  });

  const lines = computed(() => (current()?.stack?.split("\n") ?? []).map(label => {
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
    } catch {
      copyState.set("idle");
    }
  }

  return (
    <View style={{ width: "100%", flex: 1, minWidth: 0, minHeight: 0, gap: 4 }}>
      <Text style={{ fontSize: 11, color: theme().color.textMuted }}>{errors().length} 条错误</Text>
      <Scroll style={current() ? { maxHeight: 132, flexShrink: 0 } : { flex: 1, minHeight: 0 }}>
        <Each of={recentErrors()} key={error => error.seq}>
          {error => (
            <Button variant="quiet" size="xs"
              active={isSelectedError(error().seq)}
              label={`[${error().source}] ${error().message.split("\n")[0]}`}
              style={{ justifyContent: "flex-start", minWidth: 0 }}
              onClick={() => { copyState.set("idle"); clearTimeout(resetCopied); selected.set(error().seq); }} />
          )}
        </Each>
      </Scroll>
      <If when={current()}>
        <Row style={{ flexShrink: 0, justifyContent: "flex-end" }}>
          <Button size="xs" variant="quiet"
            label={copyState() === "copied" ? "已复制" : "复制堆栈"}
            onClick={copyStack} />
        </Row>
        <Scroll style={{ flex: 1, minHeight: 0, width: "100%" }}>
          <SelectionArea style={{ flex: 1, minHeight: 0, width: "100%", gap: 2 }}>
            <SelectableText style={{ fontSize: 11, color: theme().color.danger }}>{current()?.message}</SelectableText>
            <Each of={lines()}>
              {line => (
                <SelectableText style={{ fontSize: 10, color: theme().color.text, fontFamily: "Monospace" }}>
                  {line().context ? `${line().label}\n${line().context}` : line().label}
                </SelectableText>
              )}
            </Each>
          </SelectionArea>
        </Scroll>
      </If>
    </View>
  );
}
