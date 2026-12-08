import { mount, signal, Text, View } from "impasto";
import { Grid, Rows } from "./buttons";
import { JankBench } from "./jank-view";
import { PositionalClasses } from "./positional-view";
import { TsButton } from "./ts-button";

type SuiteId = "grid" | "rows" | "positional" | "jank";

const SUITES: readonly { id: SuiteId; label: string }[] = [
  { id: "grid", label: "Grid (200 Buttons)" },
  { id: "rows", label: "Rows (1k List)" },
  { id: "positional", label: "Positional (1k odd:)" },
  { id: "jank", label: "Jank (10k + Spinners)" },
];

export function BenchHub() {
  const active = signal<SuiteId>("grid");

  return (
    <View style={{ flex: 1, backgroundColor: "#ffffff" }}>
      <View
        style={{
          flexDirection: "row",
          alignItems: "center",
          gap: 8,
          padding: 12,
          borderBottomWidth: 1,
          borderColor: "#e5e7eb",
        }}
      >
        <Each of={SUITES}>
          {(item) => {
            const selected = () => active() === item().id;
            return (
              <View
                focusable
                role="tab"
                accessibilityLabel={item().label}
                state={{ selected: selected() }}
                onClick={() => active.set(item().id)}
                style={{
                  paddingHorizontal: 12,
                  paddingVertical: 8,
                  borderRadius: 8,
                  backgroundColor: selected() ? "#111827" : "#f3f4f6",
                }}
              >
                <Text
                  style={{
                    fontSize: 13,
                    fontWeight: "600",
                    color: selected() ? "#ffffff" : "#111827",
                  }}
                >
                  {item().label}
                </Text>
              </View>
            );
          }}
        </Each>
      </View>
      <View style={{ flex: 1 }}>
        <If when={active() === "grid"}>
          <Grid Button={TsButton} />
        </If>
        <If when={active() === "rows"}>
          <Rows Button={TsButton} />
        </If>
        <If when={active() === "positional"}>
          <PositionalClasses />
        </If>
        <If when={active() === "jank"}>
          <JankBench />
        </If>
      </View>
    </View>
  );
}

mount(() => <BenchHub />);
