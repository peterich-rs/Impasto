import { assert, fire, screen, test } from "impasto:test";
import { View } from "../View.tsx";
import {
  Checkbox,
  ListBox,
  RadioGroup,
  Select,
  Slider,
  Tree,
} from "./index.ts";

test("checkbox, radio and slider report native pointer changes", async () => {
  const checks: boolean[] = [];
  const choices: string[] = [];
  const values: number[] = [];
  await screen.mount(() => (
    <View>
      <Checkbox
        accessibilityLabel="Enabled"
        onChange={(v) => checks.push(v)}
        style={{ width: 100, height: 25 }}
      />
      <RadioGroup.Root defaultValue="a" onChange={(v) => choices.push(v)}>
        <RadioGroup.Item
          value="a"
          accessibilityLabel="First"
          style={{ width: 100, height: 25 }}
        />
        <RadioGroup.Item
          value="b"
          accessibilityLabel="Second"
          style={{ width: 100, height: 25 }}
        />
      </RadioGroup.Root>
      <Slider
        accessibilityLabel="Volume"
        min={0}
        max={10}
        step={2}
        style={{ width: 100, height: 24 }}
        onChange={(v) => values.push(v)}
      />
    </View>
  ));
  await fire.click(await screen.byRole("checkbox", { name: "Enabled" }));
  await fire.click(await screen.byRole("radio", { name: "Second" }));
  await fire.drag(await screen.byRole("slider", { name: "Volume" }), 150, 0);
  assert.deepEqual(checks, [true]);
  assert.deepEqual(choices, ["b"]);
  assert.equal(values.at(-1), 10);
});

test("select choices and nested collection items retain their identity", async () => {
  const chosen: string[] = [];
  const selection: (readonly string[])[] = [];
  await screen.mount(() => (
    <View>
      <Select
        accessibilityLabel="Sort"
        style={{ width: 100, height: 25 }}
        options={[
          { value: "date", label: "Date" },
          { value: "name", label: "Name" },
        ]}
        onChange={(key) => chosen.push(key)}
      >
        Sort
      </Select>
      <ListBox.Root multiple onSelectionChange={(keys) => selection.push(keys)}>
        <ListBox.Option
          value="alpha"
          accessibilityLabel="Alpha"
          style={{ width: 100, height: 25 }}
        />
        <ListBox.Option
          value="beta"
          accessibilityLabel="Beta"
          style={{ width: 100, height: 25 }}
        />
      </ListBox.Root>
      <Tree.Root>
        <Tree.Item defaultExpanded value="root" label="Root">
          <Tree.Item value="leaf" label="Leaf" accessibilityLabel="Leaf" />
        </Tree.Item>
      </Tree.Root>
    </View>
  ));
  assert.ok(await screen.byRole("treeitem", { name: "Leaf" }));
  await fire.click(await screen.byRole("combobox", { name: "Sort" }));
  await screen.advanceFrames();
  await fire.click(await screen.byRole("option", { name: "Name" }));
  assert.deepEqual(chosen, ["name"]);
  for (const name of ["Alpha", "Beta"])
    await fire.click(await screen.byRole("option", { name }));
  assert.deepEqual(selection, [["alpha"], ["alpha", "beta"]]);
});
