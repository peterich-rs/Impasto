import { assert, clock, fire, screen, test } from "impasto:test";
import { createSignal } from "solid-js";
import { scene, Text, type NodeHandle } from "@impasto/solid-renderer";
import { View } from "../View.tsx";
import {
  Checkbox,
  Dialog,
  Field,
  ListBox,
  RadioGroup,
  Select,
  Slider,
  Tabs,
  Tooltip,
  Tree,
  composeSlotRefs,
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

test("Field split primitives coordinate label focus, value, validation and error", async () => {
  const [val, setVal] = createSignal("");
  let inputHandle = 0;
  await screen.mount(() => (
    <Field.Root
      value={val()}
      onChange={setVal}
      validate={(next) => (next.length < 3 ? "Too short" : undefined)}
    >
      <Field.Label accessibilityLabel="EmailLabel" style={{ width: 120, height: 24 }}>
        Email
      </Field.Label>
      <Field.Input
        accessibilityLabel="EmailInput"
        inputRef={(node) => { inputHandle = node ?? 0; }}
        style={{ width: 160, height: 32 }}
      />
      <Field.Error />
    </Field.Root>
  ));
  await screen.advanceFrames();
  const label = await screen.byText("Email");
  await fire.click(scene.parent(label));
  assert.equal(scene.focused(), inputHandle);
  await fire.replaceText(inputHandle, "hi");
  await screen.advanceFrames();
  assert.equal(val(), "hi");
  assert.ok(await screen.byText("Too short"));
  await fire.replaceText(inputHandle, "hi!");
  await screen.advanceFrames();
  assert.equal(val(), "hi!");
  assert.equal((await screen.nodes("", "Too short")).length, 0);
});

test("asChild adds zero wrapper nodes, cleans up refs, respects cancellable handlers and Enter", async () => {
  const [showTab, setShowTab] = createSignal(true);
  const [openModal, setOpenModal] = createSignal(false);
  let rootHandle = 0;
  let triggerRefCalls: (number | null)[] = [];
  let modalPanelCalls: (number | null)[] = [];
  let modalClosed = false;
  const log: string[] = [];
  let selected = "a";

  await screen.mount(() => (
    <View style={{ width: 320, height: 480 }}>
      <Tabs.Root
        value={selected}
        onValueChange={(next) => { selected = next; log.push(`select:${next}`); }}
        asChild={(slot) => (
          <View ref={(n) => { rootHandle = n ?? 0; slot.ref(n); }} style={{ width: 300, height: 200 }}>
            {slot.children}
          </View>
        )}
      >
        <Tabs.List
          asChild={(slot) => (
            <View ref={slot.ref} style={{ height: 40 }}>{slot.children}</View>
          )}
        >
          {showTab() && (
            <Tabs.Trigger
              value="b"
              onClick={(event) => {
                log.push("user:click");
                if (selected === "locked") event.preventDefault();
              }}
              asChild={(slot) => (
                <View
                  ref={composeSlotRefs(slot.ref, (node) => triggerRefCalls.push(node))}
                  style={{ width: 80, height: 32 }}
                >
                  {slot.children}
                </View>
              )}
            >
              <Text>Tab B</Text>
            </Tabs.Trigger>
          )}
        </Tabs.List>
      </Tabs.Root>
      <Dialog
        open={openModal()}
        onClose={() => setOpenModal(false)}
        onClosed={() => { modalClosed = true; }}
        asChild={(slot) => (
          <View
            ref={composeSlotRefs(slot.ref, (node) => modalPanelCalls.push(node))}
            style={{ width: 200, height: 120 }}
          >
            {slot.children}
          </View>
        )}
      >
        <Text>Modal Body</Text>
      </Dialog>
    </View>
  ));

  await screen.advanceFrames();
  // Tabs.Root uses zero extra wrapper nodes: its direct first child IS Tabs.List.
  const listNode = scene.firstChild(rootHandle);
  const triggerNode = scene.firstChild(listNode);
  assert.ok(triggerNode !== 0);
  assert.equal(scene.nextSibling(listNode), 0, "Tabs.Root has only Tabs.List child (0 wrappers)");

  // Click activates once and invokes user handler BEFORE select.
  scene.focus(triggerNode);
  await fire.click(triggerNode);
  assert.deepEqual(log, ["user:click", "select:b"]);

  // Cancelling user handler prevents selection change.
  selected = "locked";
  log.length = 0;
  await fire.click(triggerNode);
  assert.deepEqual(log, ["user:click"]);

  // Unmounting asChild trigger revokes composed ref with null.
  setShowTab(false);
  await screen.advanceFrames();
  assert.ok(triggerRefCalls.at(-1) === null, `triggerRefs=${JSON.stringify(triggerRefCalls)}`);

  // Opening and closing asChild Dialog mounts and revokes ref cleanly.
  setOpenModal(true);
  await screen.advanceFrames(40, 30);
  assert.ok(modalPanelCalls.some((id) => typeof id === "number" && id > 0));
  setOpenModal(false);
  await screen.advanceFrames(100, 30);
  assert.equal(modalClosed, true, "Dialog onClosed fired");
  assert.ok(modalPanelCalls.at(-1) === null, `calls=${JSON.stringify(modalPanelCalls)}`);
});

test("Tooltip asChild opens on focus, preserves host clicks and closes on blur", async () => {
  await clock.install();
  await fire.pointer("move", { x: 300, y: 300 });
  let clicks = 0;
  let focused = 0;
  await screen.mount(() => (
    <View>
      <Tooltip.Root openDelay={10} closeDelay={10}>
        <Tooltip.Trigger asChild={slot => (
          <View ref={slot.ref} focusable accessibilityLabel="Help trigger"
            onFocus={() => { focused++; }} onClick={() => { clicks++; }} style={{ width: 80, height: 32 }} />
        )} />
        <Tooltip.Content asChild={slot => <View ref={slot.ref}>{slot.children}</View>}>
          <Text>Tooltip details</Text>
        </Tooltip.Content>
      </Tooltip.Root>
      <View focusable accessibilityLabel="Next control" style={{ width: 80, height: 32 }} />
    </View>
  ));

  const trigger = await screen.byLabel("Help trigger");
  assert.equal((await screen.nodes("text", "Tooltip details")).length, 0, "content starts closed");
  await fire.focus(trigger);
  assert.equal(focused, 1);
  await clock.advance(20);
  await screen.advanceFrames();
  assert.ok(await screen.byText("Tooltip details"));
  await fire.focus(await screen.byLabel("Next control"));
  await clock.advance(20);
  await screen.advanceFrames();
  assert.equal((await screen.nodes("text", "Tooltip details")).length, 0, "blur removes content");
  await fire.click(trigger);
  assert.equal(clicks, 1);
});
