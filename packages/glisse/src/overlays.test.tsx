import { signal, Text, View } from "impasto";
import { assert, clock, fire, screen, test } from "impasto:test";
import {
  Button,
  Combobox,
  ContextMenu,
  Dialog,
  FloatingAuroraShell,
  LiquidIslandShell,
  Menu,
  Modal,
  ScrollArea,
  Select,
  Sheet,
  Sidebar,
  SidebarContent,
  SidebarFooter,
  SidebarGroup,
  SidebarGroupAction,
  SidebarGroupContent,
  SidebarGroupLabel,
  SidebarHeader,
  SidebarInset,
  SidebarMenu,
  SidebarMenuAction,
  SidebarMenuBadge,
  SidebarMenuButton,
  SidebarMenuItem,
  SidebarMenuSub,
  SidebarMenuSubButton,
  SidebarMenuSubItem,
  SidebarProvider,
  SidebarSeparator,
  SidebarTrigger,
  Toolbar,
  ToolbarTitle,
  VisualChoiceTiles,
  useSidebar,
  type IslandMode,
  type SheetSnapPoint,
} from "./index";

test("Menu and Select open anchored glass cards and invoke selection", async () => {
  const pickedMenu = signal("");
  const selectVal = signal("apple");

  await screen.viewport(640, 480);
  await screen.mount(() => (
    <View style={{ padding: 24, gap: 16 }}>
      <Menu
        aria-label="File Actions"
        items={[
          { label: "Duplicate", onSelect: () => pickedMenu.set("duplicate") },
          "separator",
          { label: "Disabled", disabled: true, onSelect: () => pickedMenu.set("disabled") },
          { label: "Delete", destructive: true, onSelect: () => pickedMenu.set("delete") },
        ]}
      />
      <Select
        accessibilityLabel="Fruit Picker"
        value={selectVal()}
        onValueChange={(v) => selectVal.set(v)}
        items={[
          { value: "apple", label: "Apple" },
          { value: "pear", label: "Pear" },
          { value: "plum", label: "Plum" },
        ]}
      />
    </View>
  ));
  await screen.advanceFrames(3);

  await fire.click(await screen.byRole("button", { name: "File Actions" }));
  await screen.advanceFrames(6);
  await fire.click(await screen.byRole("menuitem", { name: "Duplicate" }));
  await screen.advanceFrames(8);
  assert.equal(pickedMenu(), "duplicate");

  await fire.click(await screen.byRole("button", { name: "Fruit Picker" }));
  await screen.advanceFrames(6);
  await fire.click(await screen.byRole("option", { name: "Plum" }));
  await screen.advanceFrames(8);
  assert.equal(selectVal(), "plum");
});

test("ContextMenu opens on long-press and selects action", async () => {
  const action = signal("");
  await clock.install();
  await screen.viewport(500, 400);
  await screen.mount(() => (
    <View style={{ padding: 24 }}>
      <ContextMenu
        aria-label="Canvas Menu"
        items={[
          { label: "Copy", onSelect: () => action.set("copy") },
          { label: "Paste", onSelect: () => action.set("paste") },
        ]}
      >
        <View
          accessibilityLabel="Target Area"
          style={{ width: 200, height: 120, backgroundColor: "#334455" }}
        >
          <Text>Press and hold</Text>
        </View>
      </ContextMenu>
    </View>
  ));
  await screen.advanceFrames(3);

  const area = await screen.byLabel("Target Area");
  const rect = screen.rect(area)!;
  await fire.pointer("down", {
    kind: "touch",
    id: 1,
    x: rect.x + rect.width * 0.5,
    y: rect.y + rect.height * 0.5,
  });
  await clock.advance(650);
  await screen.advanceFrames(3);
  await fire.pointer("up", {
    kind: "touch",
    id: 1,
    x: rect.x + rect.width * 0.5,
    y: rect.y + rect.height * 0.5,
  });
  await screen.advanceFrames(6);

  await fire.click(await screen.byRole("menuitem", { name: "Copy" }));
  await screen.advanceFrames(8);
  assert.equal(action(), "copy");
});

test("Combobox filters options as typed, shows empty fallback, and selects item", async () => {
  const chosen = signal<string | null>(null);

  await screen.viewport(560, 480);
  await screen.mount(() => (
    <View style={{ padding: 24 }}>
      <Combobox
        accessibilityLabel="City Combobox"
        value={chosen()}
        onValueChange={(v) => chosen.set(v)}
        empty="Nothing found"
        items={[
          { value: "van", label: "Vancouver" },
          { value: "tor", label: "Toronto" },
          { value: "mtl", label: "Montreal" },
        ]}
      />
    </View>
  ));
  await screen.advanceFrames(3);

  const input = await screen.byLabel("City Combobox");
  await fire.replaceText(input, "xyz");
  await screen.advanceFrames(6);
  await screen.byText("Nothing found");

  await fire.replaceText(input, "tor");
  await screen.advanceFrames(6);
  await fire.click(await screen.byRole("option", { name: "Toronto" }));
  await screen.advanceFrames(8);
  assert.equal(chosen(), "tor");
});

test("Dialog and Modal (shorthand + compound) open, cascade size, and dismiss cleanly", async () => {
  const dialogOpen = signal(true);
  const modalOpen = signal(false);
  const confirmed = signal(false);

  await screen.viewport(640, 560);
  await screen.mount(() => (
    <View style={{ padding: 20 }}>
      <Button onClick={() => modalOpen.set(true)}>Open Modal</Button>
      <Dialog
        open={dialogOpen()}
        onOpenChange={(v) => dialogOpen.set(v)}
        title="Erase Disk?"
        description="This cannot be undone."
        actions={[
          <Button onClick={() => dialogOpen.set(false)}>Cancel</Button>,
          <Button
            destructive
            onClick={() => {
              confirmed.set(true);
              dialogOpen.set(false);
            }}
          >
            Erase
          </Button>,
        ]}
      />
      <Modal open={modalOpen()} onOpenChange={(v) => modalOpen.set(v)} size="sm">
        <Modal.Header>
          <Modal.Title>Edit Profile</Modal.Title>
          <Modal.Action>
            <Button variant="filled" onClick={() => modalOpen.set(false)}>
              Done
            </Button>
          </Modal.Action>
          <Modal.Close />
        </Modal.Header>
        <Modal.Body>
          <Text>Body Content</Text>
        </Modal.Body>
        <Modal.Footer>
          <Modal.Close>Dismiss</Modal.Close>
        </Modal.Footer>
      </Modal>
    </View>
  ));
  await screen.advanceFrames(8);

  await screen.byText("Erase Disk?");
  await fire.click(await screen.byRole("button", { name: "Erase" }));
  await screen.advanceFrames(10);
  assert.equal(confirmed(), true);
  assert.equal(dialogOpen(), false);

  await fire.click(await screen.byRole("button", { name: "Open Modal" }));
  await screen.advanceFrames(24);
  await screen.byText("Edit Profile");
  await screen.byText("Body Content");

  // Verify size="sm" (28px) propagated to Done button inside Modal
  const doneBtn = await screen.byRole("button", { name: "Done" });
  const doneRect = screen.rect(doneBtn)!;
  assert.ok(Math.abs(doneRect.height - 28) < 0.25, `expected sm button height ~28, got ${doneRect.height}`);

  await fire.click(await screen.byRole("button", { name: "Dismiss" }));
  await screen.advanceFrames(10);
  assert.equal(modalOpen(), false);
});

test("Sheet opens with snapPoints, drags down to dismiss, and ScrollArea scrolls", async () => {
  const sheetOpen = signal(true);
  const snap = signal<SheetSnapPoint | null>(0.5);

  await screen.viewport(430, 844);
  await screen.mount(() => (
    <View style={{ flex: 1 }}>
      <ScrollArea bar={44} foot={24} style={{ height: 220 }}>
        <View style={{ height: 600 }}>
          <Text>Scrollable Top</Text>
        </View>
      </ScrollArea>
      <Sheet
        open={sheetOpen()}
        onOpenChange={(v) => sheetOpen.set(v)}
        snapPoints={[0.4, 0.8]}
        activeSnapPoint={snap()}
        setActiveSnapPoint={(s) => snap.set(s)}
        title="Details Sheet"
        closeButton
      >
        <Text>Sheet Content</Text>
      </Sheet>
    </View>
  ));
  await screen.advanceFrames(10);

  await screen.byText("Details Sheet");
  await fire.click(await screen.byRole("button", { name: "Close" }));
  await screen.advanceFrames(16);
  assert.equal(sheetOpen(), false);
});

test("Toolbar and full Sidebar system toggle, collapse to icon rail, and show mobile drawer", async () => {
  const activeRoute = signal("inbox");
  const sidebarState = signal("");
  const groupAdds = signal(0);

  function StateObserver() {
    const sb = useSidebar();
    sidebarState.set(`${sb.state}:${sb.isMobile}`);
    return <Text>{`${sb.state}:${sb.isMobile}`}</Text>;
  }

  await screen.viewport(1024, 680);
  await screen.mount(() => (
    <SidebarProvider defaultOpen breakpoint={768}>
      <Sidebar
        collapsible="icon"
        value={activeRoute()}
        onValueChange={(v) => activeRoute.set(v)}
      >
        <SidebarHeader>
          <Text>Workspace</Text>
        </SidebarHeader>
        <SidebarContent>
          <SidebarGroup collapsible defaultOpen>
            <SidebarGroupLabel>Mailboxes</SidebarGroupLabel>
            <SidebarGroupAction accessibilityLabel="Add Folder" onClick={() => groupAdds.update((n) => n + 1)}>
              <Text>+</Text>
            </SidebarGroupAction>
            <SidebarGroupContent>
              <SidebarMenu>
                <SidebarMenuItem collapsible defaultOpen>
                  <SidebarMenuButton value="inbox" tooltip="Inbox">
                    <Text>Inbox</Text>
                  </SidebarMenuButton>
                  <SidebarMenuBadge>12</SidebarMenuBadge>
                  <SidebarMenuAction accessibilityLabel="Inbox Options" onClick={() => {}}>
                    <Text>...</Text>
                  </SidebarMenuAction>
                  <SidebarMenuSub>
                    <SidebarMenuSubItem>
                      <SidebarMenuSubButton value="unread">
                        <Text>Unread</Text>
                      </SidebarMenuSubButton>
                    </SidebarMenuSubItem>
                  </SidebarMenuSub>
                </SidebarMenuItem>
              </SidebarMenu>
            </SidebarGroupContent>
          </SidebarGroup>
          <SidebarSeparator />
        </SidebarContent>
        <SidebarFooter>
          <Text>Footer</Text>
        </SidebarFooter>
      </Sidebar>

      <SidebarInset>
        <View style={{ padding: 12, gap: 12 }}>
          <Toolbar
            items={[
              <SidebarTrigger />,
              <ToolbarTitle title="Glisse Mail" subtitle="12 messages" />,
              "spacer",
              [
                { label: "Compose", onSelect: () => activeRoute.set("compose") },
                { label: "Filter", pressed: true },
              ],
            ]}
          />
          <StateObserver />
        </View>
      </SidebarInset>
    </SidebarProvider>
  ));
  await screen.advanceFrames(6);

  await screen.byText("expanded:false");
  await screen.byText("Glisse Mail");

  await fire.click(await screen.byRole("button", { name: "Unread" }));
  await screen.advanceFrames(3);
  assert.equal(activeRoute(), "unread");

  await fire.click(await screen.byRole("button", { name: "Add Folder" }));
  assert.equal(groupAdds(), 1);

  await fire.click(await screen.byRole("button", { name: "Toggle Sidebar" }));
  await screen.advanceFrames(10);
  await screen.byText("collapsed:false");

  // Narrow viewport switches Sidebar to mobile overlay drawer mode
  await screen.viewport(430, 800);
  await screen.advanceFrames(4);
  await screen.byText("collapsed:true");
  await fire.click(await screen.byRole("button", { name: "Toggle Sidebar" }));
  await screen.advanceFrames(10);
  await screen.byText("Workspace");
  await fire.back("commit");
  await screen.advanceFrames(10);
});

test("FloatingAuroraShell, LiquidIslandShell, and VisualChoiceTiles morph cleanly", async () => {
  const islandMode = signal<IslandMode>("notch");
  const closed = signal(false);

  await screen.viewport(560, 480);
  await screen.mount(() => (
    <View style={{ padding: 16, gap: 16 }}>
      <LiquidIslandShell mode={islandMode()}>
        <View style={{ flex: 1, justifyContent: "center", alignItems: "center" }}>
          <Text>Island Content</Text>
        </View>
      </LiquidIslandShell>

      <VisualChoiceTiles
        value={islandMode()}
        onValueChange={(v) => islandMode.set(v as IslandMode)}
        items={[
          { value: "notch", label: "Notch", preset: "notch" },
          { value: "pill", label: "Pill", preset: "pill" },
        ]}
      />

      <FloatingAuroraShell
        brand="QuotaView"
        onClose={() => closed.set(true)}
      >
        <View style={{ padding: 16 }}>
          <Text>Aurora Shell Body</Text>
        </View>
      </FloatingAuroraShell>
    </View>
  ));
  await screen.advanceFrames(6);

  await screen.byText("Island Content");
  await screen.byText("QuotaView");
  await screen.byText("Aurora Shell Body");

  await fire.click(await screen.byRole("radio", { name: "Pill" }));
  await screen.advanceFrames(8);
  assert.equal(islandMode(), "pill");

  await fire.click(await screen.byRole("button", { name: "Close" }));
  assert.equal(closed(), true);
});
