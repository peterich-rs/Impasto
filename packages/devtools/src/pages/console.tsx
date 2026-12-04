import { View as HostView } from "@impasto/solid-renderer/host";
/** Console page: filterable log list. */
import { createSignal, For } from "solid-js";
import { Field, Text, useTheme } from "@impasto/solid-ui";
import { logs, store, type LogLine } from "../store.ts";
const SOURCES = ["", "script", "layout", "scene", "net"];
const LEVELS = ["", "ERROR", "WARN", "INFO", "DEBUG", "TRACE"] as const;
export function ConsolePage() {
  const theme = useTheme();
  const [level, setLevel] = createSignal("");
  const [query, setQuery] = createSignal("");
  const [source, setSource] = createSignal("");
  const [target, setTarget] = createSignal("");
  const visible = () =>
    logs().filter(
      (line: LogLine) =>
        (level() === "" || line.level === level()) &&
        (source() === "" || line.source === source()) &&
        (target() === "" || line.target.startsWith(target())) &&
        (query() === "" || line.text.includes(query())),
    );
  return (
    <HostView
      style={{
        width: "100%",
        height: "100%",
        flex: 1,
        flexShrink: 1,
        minWidth: 0,
        minHeight: 0,
        gap: 6,
      }}
    >
      <HostView
        style={{
          flexDirection: "row",
          gap: 6,
        }}
      >
        <HostView
          onClick={() => {
            const index = LEVELS.indexOf(level() as (typeof LEVELS)[number]);
            setLevel(LEVELS[(index + 1) % LEVELS.length] ?? "");
          }}
        >
          <Text
            style={{
              fontSize: 11,
              color: theme().color.textMuted,
            }}
          >
            {level() === "" ? "级别" : level()}
          </Text>
        </HostView>
        <HostView
          onClick={() => {
            const index = SOURCES.indexOf(source());
            setSource(SOURCES[(index + 1) % SOURCES.length] ?? "");
          }}
        >
          <Text
            style={{
              fontSize: 11,
              color: theme().color.textMuted,
            }}
          >
            {source() === "" ? "来源" : source()}
          </Text>
        </HostView>
        <HostView onClick={() => store.clear()}>
          <Text
            style={{
              fontSize: 11,
              color: theme().color.textMuted,
            }}
          >
            清空
          </Text>
        </HostView>
      </HostView>
      <Field value={target()} placeholder="target" onChange={setTarget}
        controlProps={{ style: { minHeight: 32, height: 32, paddingTop: 0, paddingBottom: 0 } }}
        textProps={{ style: { fontSize: 12 } }} />
      <Field value={query()} placeholder="搜索" onChange={setQuery}
        controlProps={{ style: { minHeight: 32, height: 32, paddingTop: 0, paddingBottom: 0 } }}
        textProps={{ style: { fontSize: 12 } }} />
      <Text
        style={{
          fontSize: 11,
          color: theme().color.textMuted,
        }}
      >
        {logs().length} 行
      </Text>
      <HostView
        style={{
          gap: 2,
          flex: 1,
        }}
      >
        <For each={visible().slice(-60)}>
          {(line: LogLine) => (
            <HostView
              style={{
                backgroundColor:
                  line.level === "ERROR"
                    ? theme().color.danger
                    : line.level === "WARN"
                      ? theme().color.warning
                      : theme().color.surface,
                borderRadius: 4,
              }}
            >
              <HostView
                style={{
                  padding: 4,
                }}
              >
                <Text
                  style={{
                    fontSize: 10,
                    color: theme().color.text,
                  }}
                >
                  [{line.level}] {line.target} {line.text}
                </Text>
              </HostView>
            </HostView>
          )}
        </For>
      </HostView>
    </HostView>
  );
}
