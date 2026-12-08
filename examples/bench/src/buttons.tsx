import { type Component, List, Scroll, signal, Text, untracked, View } from "impasto";

export interface BenchButtonProps {
  title: string;
  variant?: "primary" | "secondary" | "plain";
  onPress?: () => void;
}

const gridRows = Array.from({ length: 200 }, (_, i) => i);

/** 200 Buttons in a scroll view. Tapping Bump updates every button title. */
export function Grid(props: { Button: Component<BenchButtonProps> }) {
  const count = signal(0);
  const Button = untracked(() => props.Button);
  return (
    <Scroll style={{ flex: 1 }}>
      <View style={{ padding: 16, gap: 8 }}>
        <View
          focusable
          role="button"
          accessibilityLabel="Bump"
          onClick={() => count.update((c) => c + 1)}
          style={{ padding: 12, backgroundColor: "#e5e5e5", borderRadius: 10 }}
        >
          <Text>Bump</Text>
        </View>
        <Each of={gridRows}>
          {(i) => (
            <Button
              title={`Row ${i()} · ${count()}`}
              variant={i() % 3 === 0 ? "primary" : i() % 3 === 1 ? "secondary" : "plain"}
            />
          )}
        </Each>
      </View>
    </Scroll>
  );
}

const listItems = Array.from({ length: 1000 }, (_, i) => i);

/** A virtualized list of 1,000 rows with one Button per row. */
export function Rows(props: { Button: Component<BenchButtonProps> }) {
  const Button = untracked(() => props.Button);
  return (
    <List
      items={listItems}
      key={(item) => item}
      estimatedItemHeight={64}
      style={{ flex: 1 }}
      renderItem={(i) => (
        <View
          style={{
            flexDirection: "row",
            alignItems: "center",
            paddingHorizontal: 16,
            paddingVertical: 8,
            gap: 12,
          }}
        >
          <Text style={{ flex: 1 }}>{`Item ${i()}`}</Text>
          <Button
            title={`Open ${i()}`}
            variant={i() % 2 === 0 ? "primary" : "secondary"}
          />
        </View>
      )}
    />
  );
}
