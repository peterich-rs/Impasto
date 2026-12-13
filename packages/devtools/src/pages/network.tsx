import { View, computed, selector, signal, Text } from "impasto";
import { useTheme } from "../ui.tsx";
/** Network page: request list with status, timing, and redacted headers. */

import { network, type NetEntry } from "../store.ts";
function statusColor(
  entry: NetEntry,
  danger: string,
  success: string,
  muted: string,
): string {
  if (entry.error !== null) {
    return danger;
  }
  if (entry.status === null) {
    return muted;
  }
  return entry.status >= 400
    ? danger
    : entry.status >= 200 && entry.status < 300
      ? success
      : muted;
}
export function NetworkPage() {
  const theme = useTheme();
  const selected = signal<number>(-1);
  const isSelectedEntry = selector(selected);
  const onlyFailures = signal(false);
  const onlyStream = signal(false);
  const current = computed(() => network().find((entry) => entry.seq === selected()));
  const visible = computed(() =>
    network().filter((entry) => {
      if (onlyFailures() && entry.error === null && (entry.status ?? 0) < 400) {
        return false;
      }
      if (onlyStream() && entry.kind === "http") {
        return false;
      }
      return true;
    }).slice(-50),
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
      }}
    >
      <View
        style={{
          flexDirection: "row",
          gap: 8,
        }}
      >
        <View onClick={() => onlyFailures.update((prev) => !prev)}>
          <Text
            style={{
              fontSize: 11,
              color: onlyFailures()
                ? theme().color.danger
                : theme().color.textMuted,
            }}
          >
            {onlyFailures() ? "只看失败" : "全部"}
          </Text>
        </View>
        <View onClick={() => onlyStream.update((prev) => !prev)}>
          <Text
            style={{
              fontSize: 11,
              color: onlyStream()
                ? theme().color.primary
                : theme().color.textMuted,
            }}
          >
            {onlyStream() ? "流/套接字" : "含 HTTP"}
          </Text>
        </View>
        <Text
          style={{
            fontSize: 11,
            color: theme().color.textMuted,
          }}
        >
          {network().length} 条
        </Text>
      </View>
      <View
        style={{
          gap: 2,
          flex: 1,
        }}
      >
        <Each of={visible()} key={entry => entry.seq}>
          {(entry) => (
            <View onClick={() => selected.set(entry().seq)}>
              <View
                style={{
                  backgroundColor: isSelectedEntry(entry().seq)
                    ? theme().color.primary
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
                      color: statusColor(
                        entry(),
                        theme().color.danger,
                        theme().color.success,
                        theme().color.textMuted,
                      ),
                      numberOfLines: 1,
                      ellipsis: "…",
                    }}
                  >
                    [{entry().kind}] {entry().method || "GET"} {entry().url}
                    {entry().status !== null ? ` → ${entry().status}` : ""}
                  </Text>
                </View>
              </View>
            </View>
          )}
        </Each>
      </View>
      <If when={current()} >
        {(entry) => (
          <View
            style={{
              gap: 2,
            }}
          >
            <Text
              style={{
                fontSize: 11,
                color: theme().color.text,
              }}
            >
              {entry().method || "GET"} {entry().url}
            </Text>
            <Text
              style={{
                fontSize: 10,
                color: theme().color.textMuted,
              }}
            >
              状态 {entry().status ?? "-"} ·{" "}
              {() => {
                const { doneAt, at } = entry();
                return doneAt === null ? "…" : `${(doneAt - at).toFixed(0)}ms`;
              }}
              {entry().responseBytes !== null ? ` · ${entry().responseBytes}B` : ""}
            </Text>
            <Each of={entry().requestHeaders.slice(0, 8)}>
              {(header) => (
                <Text
                  style={{
                    fontSize: 9,
                    color: theme().color.textMuted,
                  }}
                >
                  {header()[0]}: {header()[1]}
                </Text>
              )}
            </Each>
            <If when={entry().requestBody !== null}>
              <Text
                style={{
                  fontSize: 9,
                  color: theme().color.textMuted,
                  numberOfLines: 3,
                  ellipsis: "…",
                }}
              >
                → {entry().requestBody}
              </Text>
            </If>
            <Each of={entry().responseHeaders.slice(0, 8)}>
              {(header) => (
                <Text
                  style={{
                    fontSize: 9,
                    color: theme().color.textMuted,
                  }}
                >
                  {header()[0]}: {header()[1]}
                </Text>
              )}
            </Each>
            <If when={entry().responsePreview !== null}>
              <Text
                style={{
                  fontSize: 9,
                  color: theme().color.textMuted,
                  numberOfLines: 6,
                  ellipsis: "…",
                }}
              >
                ← {entry().responsePreview}
              </Text>
            </If>
            <If when={entry().error !== null}>
              <Text
                style={{
                  fontSize: 9,
                  color: theme().color.danger,
                }}
              >
                {entry().error}
              </Text>
            </If>
          </View>
        )}
      </If>
    </View>
  );
}
