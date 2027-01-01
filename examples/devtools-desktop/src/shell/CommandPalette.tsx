import { computed, effect, selector, signal, createScrollController, List, View } from "impasto";
import { useWorkspace } from "../state/workspace";
import { Badge, Divider, Empty, Kbd, Label, Search, Spacer, Tool } from "../components/ui";
import { buildWorkspaceCommands, matchesCommand, type CommandItem } from "../workbench/commands";

type PaletteRow =
  | { kind: "header"; id: string; group: string }
  | { kind: "command"; id: string; item: CommandItem; cmdIndex: number };

export function CommandPalette() {
  const ws = useWorkspace();
  const query = signal("");
  const selected = signal(0);
  const isSelectedCmd = selector(selected);
  const scroll = createScrollController();

  const commands = computed<CommandItem[]>(() =>
    buildWorkspaceCommands(ws)
      .filter(item => matchesCommand(item, query()))
      .slice(0, 40),
  );

  const rows = computed<{ items: PaletteRow[]; stickyIndices: number[]; cmdToRow: number[] }>(() => {
    const list = commands();
    const items: PaletteRow[] = [];
    const stickyIndices: number[] = [];
    const cmdToRow: number[] = [];
    let lastGroup = "";
    for (let i = 0; i < list.length; i++) {
      const cmd = list[i]!;
      if (cmd.group !== lastGroup) {
        stickyIndices.push(items.length);
        items.push({ kind: "header", id: `hdr:${cmd.group}`, group: cmd.group });
        lastGroup = cmd.group;
      }
      cmdToRow.push(items.length);
      items.push({ kind: "command", id: cmd.id, item: cmd, cmdIndex: i });
    }
    return { items, stickyIndices, cmdToRow };
  });

  effect(() => {
    const idx = selected();
    const rowIdx = rows().cmdToRow[idx];
    if (rowIdx != null) {
      scroll.scrollToIndex(rowIdx, { align: "center", animated: false });
    }
  });

  function execute(index = selected()) {
    const target = commands()[index];
    if (!target) return;
    ws.setCommand(false);
    target.act();
  }

  function move(key: string): boolean {
    const total = commands().length;
    if (key === "Escape") {
      ws.setCommand(false);
      return true;
    }
    if ((key !== "Up" && key !== "Down") || total === 0) return false;
    const delta = key === "Up" ? -1 : 1;
    selected.update(previous => (previous + delta + total) % total);
    return true;
  }

  return (
    <View class="w-full max-h-[440px] bg-popover border border-input/90 rounded-2xl shadow-2xl overflow-hidden flex-col">
      <View class="px-3 py-2 flex-row items-center gap-2 shrink-0">
        <Search
          flex
          value={query()}
          change={text => { query.set(text); selected.set(0); }}
          placeholder="Search commands, panels, or targets…"
          controller={field => queueMicrotask(() => field.focus())}
          submit={() => execute()}
          onKeyDown={move}
        />
        <Kbd>Esc</Kbd>
        <Tool size="sm" label="Close commands" icon="close" iconOnly onClick={() => ws.setCommand(false)} />
      </View>
      <Divider />
      <If when={commands().length > 0} else={<Empty icon="search" title="No matching commands" hint="Try searching for a panel, target name, or action like 'undo', 'record', or 'dark'." />}>
        <List
          controller={scroll}
          physics="clamping"
          style={{ height: Math.min(340, rows().items.length * 32 + 8), minHeight: 0 }}
          items={rows().items}
          key={row => row.id}
          itemType={row => row.kind}
          stickyIndices={rows().stickyIndices}
          estimatedItemHeight={34}
          overscan={6}
          renderItem={(rowAccessor, _index, type) => {
            if (type === "header") {
              return (
                <View class="h-[24px] px-3 bg-popover/95 border-b border-border/50 flex-row items-center">
                  <Label size={10} weight={600} subtle uppercase>
                    {(rowAccessor() as Extract<PaletteRow, { kind: "header" }>).group}
                  </Label>
                </View>
              );
            }
            const entry = () => rowAccessor() as Extract<PaletteRow, { kind: "command" }>;
            const isSelected = () => isSelectedCmd(entry().cmdIndex);
            return (
              <View
                role="button"
                focusable
                accessibilityLabel={entry().item.label}
                state={{ selected: isSelected() }}
                onClick={() => execute(entry().cmdIndex)}
                onPointerEnter={() => selected.set(entry().cmdIndex)}
                class="h-[36px] px-3 cursor-pointer flex-row items-center gap-2.5 bg-popover hover:bg-accent/60 selected:bg-accent"
              >
                <Badge
                  label={entry().item.group}
                  tone={entry().item.group === "Undo" ? "warn" : entry().item.group === "Suggested" ? "accent" : "muted"}
                />
                <View class="min-w-0 shrink">
                  <Label weight={isSelected() ? 600 : 400}>{entry().item.label}</Label>
                </View>
                <If when={entry().item.detail}>{detail => <Label size={11} subtle>{detail()}</Label>}</If>
                <Spacer />
                <If when={entry().item.hint}>{hint => <Kbd>{hint()}</Kbd>}</If>
              </View>
            );
          }}
        />
      </If>
      <Divider />
      <View class="px-3 py-1.5 bg-sidebar/60 flex-row items-center justify-between shrink-0">
        <Label size={10} subtle>↑↓ Navigate · ↵ Run · Esc Close</Label>
        <Label size={10} mono subtle>{`${commands().length} commands`}</Label>
      </View>
    </View>
  );
}
