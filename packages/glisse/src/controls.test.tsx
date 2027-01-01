import { signal, Text, View } from "impasto";
import { assert, fire, screen, test } from "impasto:test";
import {
  Button,
  Checkbox,
  DisclosureCard,
  Glass,
  GlassBadge,
  GlassGroup,
  GlisseProvider,
  HairlineDivider,
  Input,
  InsetCard,
  Progress,
  RadioGroup,
  SearchField,
  SegmentedControl,
  Slider,
  Spinner,
  StatusPill,
  Stepper,
  Switch,
  TabBar,
  UnderlinedFooterStrip,
} from "./index";

test("Glass renders regular, clear, tinted, interactive, and nested surfaces", async () => {
  const pressedCount = signal(0);
  await screen.viewport(480, 400);
  await screen.mount(() => (
    <GlisseProvider theme="dark" cornerShape="squircle">
      <View style={{ padding: 20, gap: 12, backgroundColor: "#1a2030" }}>
        <Glass variant="regular" style={{ padding: 16 }}>
          <Text>Regular Glass</Text>
          <Button onClick={() => pressedCount.update((n) => n + 1)}>Nested Button</Button>
        </Glass>
        <Glass variant="clear" interactive tint="#0088ff">
          <Text>Clear Interactive Glass</Text>
        </Glass>
      </View>
    </GlisseProvider>
  ));
  await screen.advanceFrames(4);

  await screen.byText("Regular Glass");
  await screen.byText("Clear Interactive Glass");
  const nestedBtn = await screen.byRole("button", { name: "Nested Button" });
  await fire.click(nestedBtn);
  await screen.advanceFrames(4);
  assert.equal(pressedCount(), 1);
});

test("Button handles glass, filled, destructive, icon-only, and loading state", async () => {
  const clicks = signal(0);
  const busy = signal(true);

  await screen.viewport(500, 360);
  await screen.mount(() => (
    <View style={{ padding: 20, gap: 12 }}>
      <Button variant="filled" onClick={() => clicks.update((n) => n + 1)}>
        Continue
      </Button>
      <Button destructive onClick={() => clicks.update((n) => n + 10)}>
        Delete
      </Button>
      <Button
        loading={busy()}
        accessibilityLabel="Save Action"
        onClick={() => clicks.update((n) => n + 100)}
      >
        Save
      </Button>
      <Button
        size="sm"
        icon={<Text>*</Text>}
        accessibilityLabel="Icon Only"
        onClick={() => clicks.update((n) => n + 1000)}
      />
    </View>
  ));
  await screen.advanceFrames(3);

  await fire.click(await screen.byRole("button", { name: "Continue" }));
  await fire.click(await screen.byRole("button", { name: "Delete" }));
  // Loading button suppresses presses while busy
  await fire.click(await screen.byRole("button", { name: "Save Action" }));
  await screen.advanceFrames(3);
  assert.equal(clicks(), 11);

  busy.set(false);
  await screen.advanceFrames(3);
  await fire.click(await screen.byRole("button", { name: "Save Action" }));
  await fire.click(await screen.byRole("button", { name: "Icon Only" }));
  await screen.advanceFrames(3);
  assert.equal(clicks(), 1111);
});

test("Checkbox, RadioGroup, and Stepper update state and respect bounds/disabled", async () => {
  const checked = signal(false);
  const radioVal = signal<string | null>("a");
  const count = signal(2);

  await screen.viewport(480, 420);
  await screen.mount(() => (
    <View style={{ padding: 20, gap: 16 }}>
      <Checkbox
        accessibilityLabel="Accept Terms"
        checked={checked()}
        onCheckedChange={(v) => checked.set(v)}
      />
      <Checkbox accessibilityLabel="Mixed Box" indeterminate disabled />
      <RadioGroup
        orientation="horizontal"
        value={radioVal()}
        onValueChange={(v) => radioVal.set(v)}
        items={[
          { value: "a", label: "Alpha" },
          { value: "b", label: "Beta" },
          { value: "c", label: "Gamma", disabled: true },
        ]}
      />
      <Stepper
        value={count()}
        onValueChange={(v) => count.set(v)}
        min={0}
        max={3}
        step={1}
        size="md"
      />
    </View>
  ));
  await screen.advanceFrames(3);

  const cb = await screen.byRole("checkbox", { name: "Accept Terms" });
  await fire.click(cb);
  await screen.advanceFrames(2);
  assert.equal(checked(), true);

  await fire.click(await screen.byRole("radio", { name: "Beta" }));
  await screen.advanceFrames(2);
  assert.equal(radioVal(), "b");

  await fire.click(await screen.byRole("radio", { name: "Gamma" }));
  await screen.advanceFrames(2);
  assert.equal(radioVal(), "b");

  const inc = await screen.byRole("button", { name: "Increase" });
  const dec = await screen.byRole("button", { name: "Decrease" });
  await fire.click(inc);
  await fire.click(inc); // clamped at max=3
  await screen.advanceFrames(2);
  assert.equal(count(), 3);
  await fire.click(dec);
  await screen.advanceFrames(2);
  assert.equal(count(), 2);
});

test("Switch and Slider respond to clicks and horizontal drags", async () => {
  const enabled = signal(false);
  const level = signal(50);

  await screen.viewport(480, 320);
  await screen.mount(() => (
    <View style={{ padding: 24, gap: 20, width: 320 }}>
      <Switch
        accessibilityLabel="Wi-Fi"
        checked={enabled()}
        onCheckedChange={(v) => enabled.set(v)}
      />
      <Slider
        accessibilityLabel="Brightness"
        value={level()}
        onValueChange={(v) => level.set(v)}
        min={0}
        max={100}
        step={5}
      />
    </View>
  ));
  await screen.advanceFrames(4);

  const sw = await screen.byRole("switch", { name: "Wi-Fi" });
  await fire.click(sw);
  await screen.advanceFrames(6);
  assert.equal(enabled(), true);

  await fire.drag(sw, -40, 0);
  await screen.advanceFrames(6);
  assert.equal(enabled(), false);

  const sl = await screen.byRole("slider", { name: "Brightness" });
  await fire.drag(sl, 70, 0);
  await screen.advanceFrames(4);
  assert.ok(level() > 50, `expected slider level > 50 after drag right, got ${level()}`);
});

test("Input, SearchField, Progress, and Spinner work interactively", async () => {
  const query = signal("");
  const nameText = signal("hello");

  await screen.viewport(480, 400);
  await screen.mount(() => (
    <View style={{ padding: 20, gap: 14, width: 340 }}>
      <Input
        accessibilityLabel="Name Field"
        value={nameText()}
        onValueChange={(v) => nameText.set(v)}
        clearable
      />
      <SearchField
        accessibilityLabel="Search Field"
        value={query()}
        onValueChange={(v) => query.set(v)}
      />
      <Progress accessibilityLabel="Upload Progress" value={45} max={100} />
      <Progress accessibilityLabel="Busy Progress" />
      <Spinner size="sm" accessibilityLabel="Small Spinner" />
      <Spinner size="lg" accessibilityLabel="Large Spinner" />
    </View>
  ));
  await screen.advanceFrames(4);

  const search = await screen.byLabel("Search Field");
  await fire.replaceText(search, "liquid glass");
  await screen.advanceFrames(3);
  assert.equal(query(), "liquid glass");

  const clearButtons = await screen.nodes("button", "Clear");
  assert.equal(clearButtons.length, 2);
  await fire.click(clearButtons[1]!.id);
  await screen.advanceFrames(3);
  assert.equal(query(), "");

  // Advance frames while indeterminate Progress and Spinner animate
  await screen.advanceFrames(8);
  await screen.byLabel("Busy Progress");
  await screen.byLabel("Large Spinner");
});

test("SegmentedControl and TabBar switch selections cleanly", async () => {
  const seg = signal("day");
  const tab = signal("photos");

  await screen.viewport(560, 360);
  await screen.mount(() => (
    <View style={{ padding: 20, gap: 20 }}>
      <SegmentedControl
        value={seg()}
        onValueChange={(v) => seg.set(v)}
        items={[
          { value: "day", label: "Day" },
          { value: "week", label: "Week" },
          { value: "month", label: "Month" },
        ]}
      />
      <TabBar
        value={tab()}
        onValueChange={(v) => tab.set(v)}
        items={[
          { value: "photos", label: "Photos", icon: <Text>P</Text> },
          { value: "albums", label: "Albums", icon: <Text>A</Text> },
          { value: "search", label: "Search", icon: <Text>S</Text> },
        ]}
      />
    </View>
  ));
  await screen.advanceFrames(4);

  await fire.click(await screen.byRole("radio", { name: "Month" }));
  await screen.advanceFrames(6);
  assert.equal(seg(), "month");

  await fire.click(await screen.byRole("tab", { name: "Search" }));
  await screen.advanceFrames(6);
  assert.equal(tab(), "search");

  const tablist = await screen.byRole("tablist");
  await fire.drag(tablist, -120, 0);
  await screen.advanceFrames(6);
  assert.notEqual(tab(), "search");
});

test("Liquid Glass spec primitives (InsetCard, DisclosureCard, StatusPill, GlassBadge, 4-state tiers) behave cleanly", async () => {
  const yielded = signal(false);
  const footerClicked = signal("");

  await screen.viewport(560, 560);
  await screen.mount(() => (
    <GlisseProvider theme="dark" materialTier="solid" highContrast reduceMotion>
      <View style={{ padding: 16, gap: 12 }}>
        <GlassGroup spacing={10}>
          <StatusPill label="Trial · 14d" tone="amber" />
          <GlassBadge label="Primary" tone="emerald" yielded={yielded()} />
          <Button variant="primary" onClick={() => yielded.update((v) => !v)}>
            Toggle Yield
          </Button>
        </GlassGroup>

        <InsetCard style={{ padding: 12, gap: 8 }}>
          <Text>Non-Glass Reading Area</Text>
          <HairlineDivider />
          <Input
            accessibilityLabel="License Key"
            monospace
            value="QV-1234-5678-ABCD"
            feedback={{ tone: "emerald", message: "Valid license" }}
          />
          <UnderlinedFooterStrip
            leftLabel="Redeem"
            onLeftClick={() => footerClicked.set("redeem")}
            statusText="2 rewards"
            rightLabel="Copy"
            onRightClick={() => footerClicked.set("copy")}
          />
        </InsetCard>

        <DisclosureCard
          title="What is New"
          defaultOpen={false}
          items={[{ title: "Clear Optics", description: "Zero glass-on-glass haze." }]}
        />
      </View>
    </GlisseProvider>
  ));
  await screen.advanceFrames(4);

  await screen.byText("Trial · 14d");
  await screen.byText("Primary");
  await screen.byText("Valid license");

  await fire.click(await screen.byRole("button", { name: "Redeem" }));
  assert.equal(footerClicked(), "redeem");

  await fire.click(await screen.byRole("button", { name: "What is New" }));
  await screen.advanceFrames(4);
  await screen.byText("Clear Optics");

  // Button height matches converged lg=44pt
  const primaryBtn = await screen.byRole("button", { name: "Toggle Yield" });
  const btnRect = screen.rect(primaryBtn)!;
  assert.ok(Math.abs(btnRect.height - 44) < 0.25, `expected lg button height ~44, got ${btnRect.height}`);
});
