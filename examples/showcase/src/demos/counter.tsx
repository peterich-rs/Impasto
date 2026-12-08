import { computed, signal, Text, View } from "impasto";
import { ActionButton, Card, Chip, PageHeader, Section, StatTile, usePalette } from "../components/chrome";

interface HistoryEntry {
  id: number;
  delta: number;
  value: number;
}

export function CounterDemo() {
  const palette = usePalette();
  const count = signal(0);
  const step = signal<1 | 5 | 10>(1);
  const totalOps = signal(0);
  const history = signal<readonly HistoryEntry[]>([]);
  let nextId = 1;

  const polarity = computed(() => {
    const v = count();
    if (v > 0) return "Positive";
    if (v < 0) return "Negative";
    return "Zero";
  });

  const applyDelta = (delta: number) => {
    const next = count() + delta;
    count.set(next);
    totalOps.update((n) => n + 1);
    const id = nextId++;
    history.update((items) => [{ id, delta, value: next }, ...items].slice(0, 8));
  };

  const reset = () => {
    count.set(0);
    totalOps.set(0);
    history.set([]);
  };

  return (
    <View style={{ gap: 18 }}>
      <PageHeader
        title="Counter & Reactivity"
        subtitle="Fine-grained signals, computed derivations, and keyed <Each> history updates."
        badge="Basics"
      />

      <Card style={{ alignItems: "center", padding: 24, gap: 16 }}>
        <Text style={{ fontSize: 12, fontWeight: "600", color: palette().muted }}>
          CURRENT VALUE ({polarity()})
        </Text>
        <Text
          style={{
            fontSize: 56,
            fontWeight: "700",
            color: count() < 0 ? palette().danger : palette().text,
          }}
        >
          {count()}
        </Text>

        <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 10, justifyContent: "center" }}>
          <ActionButton
            label={`-${step()}`}
            variant="danger"
            onClick={() => applyDelta(-step())}
          />
          <ActionButton
            label={`+${step()}`}
            variant="primary"
            onClick={() => applyDelta(step())}
          />
          <ActionButton label="Reset" onClick={reset} />
        </View>

        <View style={{ flexDirection: "row", alignItems: "center", gap: 8 }}>
          <Text style={{ fontSize: 12, color: palette().muted }}>Step:</Text>
          <Each of={[1, 5, 10] as const}>
            {(size) => (
              <Chip
                label={`Step ${size()}`}
                selected={step() === size()}
                onClick={() => step.set(size())}
              />
            )}
          </Each>
        </View>
      </Card>

      <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 12 }}>
        <StatTile label="Parity" value={count() % 2 === 0 ? "Even" : "Odd"} />
        <StatTile label="Operations" value={`${totalOps()}`} />
        <StatTile label="History Rows" value={`${history().length}`} />
      </View>

      <Section title="Recent Mutations" description="Latest 8 state transitions retained in a keyed list.">
        <Card>
          <If
            when={history().length > 0}
            else={
              <Text style={{ fontSize: 13, color: palette().muted }}>
                No mutations yet. Trigger + or - controls above.
              </Text>
            }
          >
            <Each of={history()} key={(item) => item.id}>
              {(entry) => (
                <View
                  style={{
                    flexDirection: "row",
                    justifyContent: "space-between",
                    alignItems: "center",
                    paddingVertical: 4,
                    borderBottomWidth: 1,
                    borderColor: palette().border,
                  }}
                >
                  <Text
                    style={{
                      fontFamily: "monospace",
                      fontSize: 13,
                      color: entry().delta >= 0 ? palette().success : palette().danger,
                    }}
                  >
                    {entry().delta >= 0 ? `+${entry().delta}` : `${entry().delta}`}
                  </Text>
                  <Text style={{ fontFamily: "monospace", fontSize: 13, color: palette().text }}>
                    = {entry().value}
                  </Text>
                </View>
              )}
            </Each>
          </If>
        </Card>
      </Section>
    </View>
  );
}
