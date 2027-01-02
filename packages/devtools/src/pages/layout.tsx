import { View, selector, signal, Text } from "impasto";
import { debug } from "impasto/debug";
import { useTheme } from "../ui.tsx";
/** Layout page: overflow list with parent/child highlight. */

import { highlights } from "../store.ts";
type LayoutIssueLine = {
  parent: number;
  axis: string;
  parentSize: number;
  used: number;
  excess: number;
  worstChild: number;
};
function parseIssues(text: string | null): LayoutIssueLine[] {
  if (typeof text !== "string") {
    return [];
  }
  try {
    const parsed = JSON.parse(text) as {
      issues?: LayoutIssueLine[];
    };
    return Array.isArray(parsed.issues) ? parsed.issues : [];
  } catch {
    return [];
  }
}
export function LayoutPage() {
  const theme = useTheme();
  const issues = signal<LayoutIssueLine[]>([]);
  const selected = signal<LayoutIssueLine | null>(null);
  const isSelectedIssue = selector(selected);
  const note = signal("");
  const refresh = () => {
    issues.set(parseIssues(debug.layoutIssues?.() ?? null));
  };
  const focus = (issue: LayoutIssueLine) => {
    selected.set(issue);
    const boxes: {
      x: number;
      y: number;
      w: number;
      h: number;
      color: string;
    }[] = [];
    const notes: string[] = [];
    for (const [label, raw, color] of [
      ["父", issue.parent, "#ff3b30"],
      ["子", issue.worstChild, "#ffcc00"],
    ] as [string, number, string][]) {
      try {
        const rect = debug.sceneRect(raw);
        if (rect) {
          boxes.push({
            x: rect.x,
            y: rect.y,
            w: rect.width,
            h: rect.height,
            color,
          });
          notes.push(
            `${label} (${rect.x.toFixed(0)}, ${rect.y.toFixed(0)}, ${rect.width.toFixed(0)}×${rect.height.toFixed(0)})`,
          );
        }
      } catch {
        /* retired node: skip its box */
      }
    }
    highlights.set(boxes);
    note.set(notes.join("  "));
  };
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
        <View onClick={refresh} focusable>
          <View
            style={{
              backgroundColor: theme().color.primary,
              borderRadius: 6,
            }}
          >
            <View
              style={{
                padding: 6,
              }}
            >
              <Text
                style={{
                  fontSize: 11,
                  color: theme().color.onPrimary,
                }}
              >
                刷新
              </Text>
            </View>
          </View>
        </View>
        <Text
          style={{
            fontSize: 11,
            color: theme().color.textMuted,
          }}
        >
          {issues().length} 处溢出
        </Text>
      </View>
      <View
        style={{
          gap: 2,
          flex: 1,
        }}
      >
        <Each of={issues()}>
          {(issue) => (
            <View onClick={() => focus(issue())}>
              <View
                style={{
                  backgroundColor:
                    isSelectedIssue(issue())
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
                      color: theme().color.text,
                    }}
                  >
                    {issue().axis === "horizontal" ? "row" : "column"} 溢出{" "}
                    {issue().excess.toFixed(1)}pt（内容 {issue().used.toFixed(0)} /
                    容器 {issue().parentSize.toFixed(0)}）
                  </Text>
                </View>
              </View>
            </View>
          )}
        </Each>
      </View>
      <If when={note() !== ""}>
        <Text
          style={{
            fontSize: 9,
            color: theme().color.textMuted,
          }}
        >
          {note()}
        </Text>
      </If>
      <Text
        style={{
          fontSize: 9,
          color: theme().color.textMuted,
        }}
      >
        Scroll 内容、Visible 文本、Clip 子树的溢出按设计跳过。
      </Text>
    </View>
  );
}
