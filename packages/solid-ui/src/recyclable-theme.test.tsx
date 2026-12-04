import { assert, fire, screen, test } from "impasto:test";
import { createSignal, onCleanup } from "solid-js";
import { scene, Text, type NodeHandle } from "@impasto/solid-renderer";
import { View } from "./View.tsx";
import { Recycler } from "./Recycler.tsx";
import { ThemeProvider } from "./ThemeProvider.tsx";
import { VirtualList } from "./VirtualList.tsx";
import { useTheme } from "./use-theme.ts";

test("recyclable list rows inherit local ThemeContext, switch across themes, and keep independent disposal counts", async () => {
  type Row = { id: string; label: string };
  const items: Row[] = [
    { id: "1", label: "Row 1" },
    { id: "2", label: "Row 2" },
  ];

  const [showLight, setShowLight] = createSignal(true);
  const [showDark, setShowDark] = createSignal(true);
  const [lightBrightness, setLightBrightness] = createSignal<"light" | "dark">("light");
  const lightColors: string[] = [];
  const darkColors: string[] = [];
  const lightClicks: string[] = [];
  const darkClicks: string[] = [];
  const lightRefs: (NodeHandle | null)[] = [];
  const darkRefs: (NodeHandle | null)[] = [];
  let lightDisposes = 0;
  let darkDisposes = 0;

  function themedRow(
    colors: string[],
    clicks: string[],
    refs: (NodeHandle | null)[],
    onDispose: () => void,
  ) {
    return (item: () => Row) => {
      const theme = useTheme();
      onCleanup(onDispose);
      colors.push(`${item().id}:${theme().color.surface}`);
      return (
        <View
          ref={(node) => refs.push(node)}
          onClick={() => clicks.push(`${item().id}:${theme().brightness}`)}
          style={{ width: 200, height: 48, backgroundColor: theme().color.surface }}
        >
          <Text>{item().label}</Text>
        </View>
      );
    };
  }

  await screen.mount(() => (
    <View style={{ width: 400, height: 400 }}>
      {showLight() && (
        <ThemeProvider brightness={lightBrightness()} tokens={{ color: { surface: lightBrightness() === "light" ? "#f1f2f3" : "#111213" } }}>
          <VirtualList
            items={items}
            itemKey={(item) => item.id}
            estimatedItemSize={48}
            recycle={{
              typeOf: () => "row",
              render: (item) => themedRow(lightColors, lightClicks, lightRefs, () => { lightDisposes += 1; })(item),
            }}
            style={{ width: 200, height: 120 }}
          />
        </ThemeProvider>
      )}
      {showDark() && (
        <ThemeProvider brightness="dark" tokens={{ color: { surface: "#222324" } }}>
          <VirtualList
            items={items}
            itemKey={(item) => item.id}
            estimatedItemSize={48}
            recycle={{
              typeOf: () => "row",
              render: (item) => themedRow(darkColors, darkClicks, darkRefs, () => { darkDisposes += 1; })(item),
            }}
            style={{ width: 200, height: 120 }}
          />
        </ThemeProvider>
      )}
    </View>
  ));

  await screen.advanceFrames();
  assert.ok(lightColors.some((c) => c.endsWith(":#f1f2f3")), "light list receives light ThemeProvider token");
  assert.ok(darkColors.some((c) => c.endsWith(":#222324")), "dark list receives dark ThemeProvider token");

  const firstLightNode = lightRefs.find((n): n is NodeHandle => typeof n === "number" && n > 0)!;
  const firstDarkNode = darkRefs.find((n): n is NodeHandle => typeof n === "number" && n > 0)!;
  assert.ok(firstLightNode !== firstDarkNode);

  await fire.click(firstLightNode);
  await fire.click(firstDarkNode);
  assert.deepEqual(lightClicks, ["1:light"]);
  assert.deepEqual(darkClicks, ["1:dark"]);

  // Flipping enclosing ThemeProvider reactively updates active slot without losing ownership.
  setLightBrightness("dark");
  await screen.advanceFrames();
  await fire.click(firstLightNode);
  assert.deepEqual(lightClicks, ["1:light", "1:dark"]);
  assert.equal(lightDisposes, 0, "theme update must not dispose recycled slots");

  // Unmounting each list disposes only its own slots cleanly and revokes refs.
  setShowLight(false);
  await screen.advanceFrames();
  assert.equal(lightDisposes, 2);
  assert.equal(darkDisposes, 0);
  assert.equal(lightRefs.at(-1), null);
  assert.ok(scene.hasNode(firstDarkNode));

  setShowDark(false);
  await screen.advanceFrames();
  assert.equal(darkDisposes, 2);
  assert.equal(darkRefs.at(-1), null);
});


test("Recycler rows inherit their enclosing ThemeProvider when reused", async () => {
  const [items, setItems] = createSignal(["Before"]);
  await screen.mount(() => <ThemeProvider tokens={{ color: { surface: "#151617" } }}>
    <Recycler each={items()} keyOf={String} typeOf={() => "row"} render={item => {
      const theme = useTheme();
      return <Text>{item()}:{theme().color.surface}</Text>;
    }} />
  </ThemeProvider>);
  const text = await screen.byText("Before:#151617");
  setItems(["After"]);
  await screen.advanceFrames();
  assert.equal(await screen.byText("After:#151617"), text);
});
