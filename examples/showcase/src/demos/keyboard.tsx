import {
  bindKeymap,
  cleanup,
  effect,
  Input,
  signal,
  Text,
  View,
  type Node,
} from "impasto";
import { ActionButton, Card, MonoLabel, PageHeader, Section, usePalette } from "../components/chrome";

interface KeyLogEntry {
  id: number;
  line: string;
}

export function KeyboardDemo() {
  const palette = usePalette();
  const stageNode = signal<Node | null>(null);
  const count = signal(0);
  const policyHits = signal(0);
  const textValue = signal("");
  const lastSubmit = signal("(none)");
  const imeAction = signal("(none)");
  const logs = signal<readonly KeyLogEntry[]>([]);
  let nextId = 1;

  const pushLog = (line: string) => {
    const id = nextId++;
    logs.update((prev) => [{ id, line }, ...prev].slice(0, 10));
  };

  effect(() => {
    const node = stageNode();
    if (!node) return;
    const dispose = bindKeymap(
      node,
      [
        { key: "space", action: "increment" },
        { key: "arrowup", action: "increment" },
        { key: "arrowdown", action: "decrement" },
        { key: "shift+space", action: "policy-block" },
        { key: "escape", action: "reset" },
      ],
      (action) => {
        if (action === "increment") {
          count.update((n) => n + 1);
          pushLog(`keymap -> ${action} (count=${count()})`);
          return true;
        }
        if (action === "decrement") {
          count.update((n) => n - 1);
          pushLog(`keymap -> ${action} (count=${count()})`);
          return true;
        }
        if (action === "policy-block") {
          policyHits.update((n) => n + 1);
          pushLog(`keymap -> ${action} (suppressed)`);
          return true;
        }
        if (action === "reset") {
          count.set(0);
          pushLog("keymap -> reset (count=0)");
          return true;
        }
        return false;
      },
    );
    cleanup(dispose);
  });

  return (
    <View style={{ gap: 18 }}>
      <PageHeader
        title="Keyboard & Keymap"
        subtitle="bindKeymap modifier routing, onKeyDown/onKeyUp tracing, and controlled <Input> IME hooks."
        badge="Basics"
      />

      <Section
        title="Focusable Keymap Stage"
        description="Focus or click the stage, then press Space, ArrowUp, ArrowDown, Shift+Space, or Escape."
      >
        <Card>
          <View
            ref={stageNode}
            focusable
            onKeyDown={(event) => pushLog(`down ${event.key}`)}
            onKeyUp={(event) => pushLog(`up ${event.key}`)}
            focusStyle={{ borderColor: palette().accent, borderWidth: 2 }}
            style={{
              padding: 16,
              borderRadius: 10,
              borderWidth: 1,
              borderColor: palette().border,
              backgroundColor: palette().surfaceAlt,
              gap: 12,
            }}
          >
            <View style={{ flexDirection: "row", alignItems: "center", gap: 12, flexWrap: "wrap" }}>
              <ActionButton
                label={`Keyboard Count: ${count()}`}
                variant="primary"
                onClick={() => {
                  stageNode()?.focus();
                  count.update((n) => n + 1);
                  pushLog(`click -> count=${count()}`);
                }}
              />
              <ActionButton
                label="Focus Stage"
                onClick={() => {
                  stageNode()?.focus();
                  pushLog("stage.focus()");
                }}
              />
              <Text style={{ fontSize: 12, color: palette().muted }}>
                Shift+Space blocks: {policyHits()}
              </Text>
            </View>
            <Text style={{ fontSize: 12, color: palette().muted }}>
              Active bindings: space, arrowup, arrowdown, shift+space (blocked), escape (reset)
            </Text>
          </View>
        </Card>
      </Section>

      <Section title="Controlled Input & IME Actions" description="Type, submit, or trigger returnKeyType=search.">
        <Card>
          <Input
            accessibilityLabel="Keyboard Demo Input"
            value={textValue()}
            placeholder="Type here and press Return..."
            returnKeyType="search"
            onChange={(value) => textValue.set(value)}
            onSubmit={() => {
              lastSubmit.set(textValue() || "(empty)");
              pushLog(`input submit "${textValue()}"`);
            }}
            onImeAction={(action) => {
              imeAction.set(action);
              pushLog(`ime action ${action}`);
              return false;
            }}
            style={{
              paddingHorizontal: 12,
              paddingVertical: 10,
              borderRadius: 8,
              borderWidth: 1,
              borderColor: palette().border,
              backgroundColor: palette().surfaceAlt,
              color: palette().text,
              fontSize: 14,
            }}
          />
          <View style={{ flexDirection: "row", gap: 16, flexWrap: "wrap" }}>
            <Text style={{ fontSize: 12, color: palette().muted }}>
              Current value: {textValue() || "(empty)"}
            </Text>
            <Text style={{ fontSize: 12, color: palette().muted }}>
              Last submit: {lastSubmit()}
            </Text>
            <Text style={{ fontSize: 12, color: palette().muted }}>
              IME action: {imeAction()}
            </Text>
          </View>
        </Card>
      </Section>

      <Section title="Event Log">
        <Card>
          <If
            when={logs().length > 0}
            else={<Text style={{ fontSize: 12, color: palette().muted }}>No key events yet.</Text>}
          >
            <Each of={logs()} key={(item) => item.id}>
              {(entry) => <MonoLabel>{entry().line}</MonoLabel>}
            </Each>
          </If>
        </Card>
      </Section>
    </View>
  );
}
