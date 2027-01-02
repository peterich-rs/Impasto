import { View, computed, createAnimationLoop, selector, signal, Scroll, Text, cleanup } from "impasto";
import { debug } from "impasto/debug";
import { Button, Row, useTheme } from "../ui.tsx";
/** Inspector page: tree snapshot plus pointer probe with breadcrumbs. */

import { highlights } from "../store.ts";
import { openSource } from "@impasto/devtools/native";
type SnapshotNode = {
  id: number;
  kind: string;
  x: number;
  y: number;
  w: number;
  h: number;
  focusable: boolean;
  text?: string;
  source?: { path: string; line: number; column: number; component: string };
  debugOwned: boolean;
  children: (SnapshotNode | null)[];
};
type FlatRow = {
  depth: number;
  node: SnapshotNode;
};
function flatten(
  node: SnapshotNode | null,
  depth: number,
  out: FlatRow[],
  limit: number,
): void {
  if (node === null || out.length >= limit) {
    return;
  }
  out.push({
    depth,
    node,
  });
  for (const child of node.children) {
    flatten(child, depth + 1, out, limit);
  }
}
export function InspectorPage() {
  const theme = useTheme();
  const rows = signal<FlatRow[]>([]);
  const selected = signal<number | null>(null);
  const isSelectedNode = selector(selected);
  const probing = signal(false);
  const chain = signal<string>("");
  const stopProbe = () => {
    probeLoop.stop();
    if (probing()) {
      debug.setPointerTrace?.(false, false);
      probing.set(false);
    }
  };
  cleanup(stopProbe);
  const refresh = () => {
    const text = debug.snapshot?.(300) ?? "null";
    try {
      const parsed = JSON.parse(text) as {
        root: SnapshotNode | null;
      };
      const out: FlatRow[] = [];
      flatten(parsed.root ?? null, 0, out, 300);
      rows.set(out);
    } catch {
      rows.set([]);
    }
  };
  refresh();
  const boxOf = (id: number, color: string) => {
    try {
      const rect = debug.sceneRect(id);
      if (!rect) {
        return;
      }
      highlights.set([
        {
          x: rect.x,
          y: rect.y,
          w: rect.width,
          h: rect.height,
          color,
        },
      ]);
    } catch {
      highlights.set([]);
    }
  };
  const probeLoop = createAnimationLoop(
    () => {
      const last = debug.lastPointer?.() ?? "null";
      if (typeof last !== "string") {
        return true;
      }
      try {
        const parsed = JSON.parse(last) as {
          x: number;
          y: number;
          phase: string;
        };
        if (parsed.phase === "up") {
          const probe = debug.probe?.(parsed.x, parsed.y) ?? "{}";
          const walked = JSON.parse(probe) as {
            chain?: {
              id: number;
              kind: string;
            }[];
          };
          const chainNodes = walked.chain ?? [];
          chain.set(chainNodes.map((item) => item.kind).join(" → "));
          const leaf = chainNodes[chainNodes.length - 1];
          if (leaf) {
            boxOf(leaf.id, "#ff3b30");
          }
          stopProbe();
          return false;
        }
      } catch {
        /* keep probing until a clean tap */
      }
      return true;
    },
    { frameRate: false, respectReduceMotion: false },
  );
  const startProbe = () => {
    debug.setPointerTrace?.(true, true);
    probing.set(true);
    chain.set("");
    probeLoop.start();
  };
  const current = computed(() =>
    rows().find((row) => row.node.id === selected()) ?? null,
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
      <Row style={{ gap: 8, flexShrink: 0 }}>
        <Button size="xs" label="树" onClick={refresh} />
        <Button size="xs" label={probing() ? "点屏幕…" : "选点"}
          active={probing()} onClick={() => probing() ? stopProbe() : startProbe()} />
      </Row>
      <If when={chain() !== ""}>
        <Text
          style={{
            fontSize: 10,
            color: theme().color.text,
          }}
        >
          {chain()}
        </Text>
      </If>
      <Scroll style={{ flex: 1, minHeight: 0 }}><View class="gap-[1px]">
        <Each of={rows().slice(0, 200)} key={row => row.node.id}>
          {(row) => (
            <View
              onClick={() => {
                selected.set(row().node.id);
                boxOf(row().node.id, "#ff3b30");
              }}
            >
              <View
                style={{
                  backgroundColor:
                    isSelectedNode(row().node.id)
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
                      numberOfLines: 1,
                      ellipsis: "…",
                    }}
                  >
                    {"  ".repeat(row().depth)}
                    {row().node.kind} {row().node.w.toFixed(0)}×
                    {row().node.h.toFixed(0)}
                    {row().node.text !== undefined ? ` "${row().node.text}"` : ""}
                  </Text>
                </View>
              </View>
            </View>
          )}
        </Each>
      </View></Scroll>
      <If when={current() !== null}>
        <Text
          style={{
            fontSize: 9,
            color: theme().color.textMuted,
          }}
        >
          id {current()!.node.id} · ({current()!.node.x.toFixed(0)},{" "}
          {current()!.node.y.toFixed(0)}) ·{" "}
          {current()!.node.focusable ? "focusable" : "not focusable"}
        </Text>
      </If>
      <If when={current()?.node.source}>
        <View focusable onClick={() => {
          const source = current()?.node.source;
          if (source) openSource(source.path, source.line, source.column);
        }}>
          <Text style={{ fontSize: 10, color: theme().color.primary }}>
            {current()!.node.source!.path}:{current()!.node.source!.line}:{current()!.node.source!.column}
          </Text>
        </View>
      </If>
    </View>
  );
}
