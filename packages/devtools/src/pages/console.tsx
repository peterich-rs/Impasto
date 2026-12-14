import { View, computed, signal, Text } from "impasto";
import { Field, useTheme } from "../ui.tsx";
/** Console page: filterable log list. */

import { logs, store, type LogLine } from "../store.ts";
const SOURCES = ["", "script", "layout", "scene", "net"];
const LEVELS = ["", "ERROR", "WARN", "INFO", "DEBUG", "TRACE"] as const;
export function ConsolePage() {
  const theme = useTheme();
  const level = signal("");
  const query = signal("");
  const source = signal("");
  const target = signal("");
  const visible = computed(() =>
    logs().filter(
      line =>
        (level() === "" || line.level === level()) &&
        (source() === "" || line.source === source()) &&
        (target() === "" || line.target.startsWith(target())) &&
        (query() === "" || line.text.includes(query())),
    ).slice(-60),
  );
  return (
    <View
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
      <View
        style={{
          flexDirection: "row",
          gap: 6,
        }}
      >
        <View
          onClick={() => {
            const index = LEVELS.indexOf(level() as (typeof LEVELS)[number]);
            level.set(LEVELS[(index + 1) % LEVELS.length] ?? "");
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
        </View>
        <View
          onClick={() => {
            const index = SOURCES.indexOf(source());
            source.set(SOURCES[(index + 1) % SOURCES.length] ?? "");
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
        </View>
        <View onClick={() => store.clear()}>
          <Text
            style={{
              fontSize: 11,
              color: theme().color.textMuted,
            }}
          >
            清空
          </Text>
        </View>
      </View>
      <Field value={target()} placeholder="target" onChange={target.set}
        controlProps={{ style: { minHeight: 32, height: 32, paddingTop: 0, paddingBottom: 0 } }}
        textProps={{ style: { fontSize: 12 } }} />
      <Field value={query()} placeholder="搜索" onChange={query.set}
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
      <View
        style={{
          gap: 2,
          flex: 1,
        }}
      >
        <Each of={visible()} key={line => line.seq}>
          {line => (
            <View
              style={{
                backgroundColor:
                  line().level === "ERROR"
                    ? theme().color.danger
                    : line().level === "WARN"
                      ? theme().color.warning
                      : theme().color.surface,
                borderRadius: 4,
              }}
            >
              <View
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
                  [{line().level}] {line().target} {line().text}
                </Text>
              </View>
            </View>
          )}
        </Each>
      </View>
    </View>
  );
}
