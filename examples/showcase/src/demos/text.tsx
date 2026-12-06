import { getString, setString } from "@impasto/clipboard";
import { signal, Text, View } from "impasto";
import { ActionButton, Card, Chip, PageHeader, Section, usePalette } from "../components/chrome";

export function TextDemo() {
  const palette = usePalette();
  const linkHits = signal(0);
  const lastLink = signal("none");
  const copiedStatus = signal("");
  const maxLines = signal<0 | 1 | 2>(2);
  const overflowMode = signal<"ellipsis" | "clip">("ellipsis");
  const align = signal<"left" | "center" | "right" | "start" | "end">("left");

  const copySample = "Impasto renders Parley shaped paragraphs onto GPU glyph atlases.";

  return (
    <View style={{ gap: 18 }}>
      <PageHeader
        title="Text & Selection"
        subtitle="Rich inline spans, inline custom views, selectionArea clipboard copy, truncation, CJK, and bidirectional alignment."
        badge="Text"
      />

      <Section title="Type Scale, Weights & Decorations">
        <Card>
          <Text style={{ fontSize: 22, fontWeight: "700", color: palette().text }}>
            Heading 22px Bold
          </Text>
          <Text style={{ fontSize: 15, fontWeight: "500", color: palette().text }}>
            Body 15px Medium with{" "}
            <Text style={{ fontStyle: "italic", color: palette().accent }}>italic emphasis</Text>
            {" "}and{" "}
            <Text style={{ textDecorationLine: "underline" }}>underline</Text>
            {" "}or{" "}
            <Text style={{ textDecorationLine: "line-through", color: palette().muted }}>
              strikethrough
            </Text>
            .
          </Text>
          <Text style={{ fontFamily: "monospace", fontSize: 13, color: palette().muted }}>
            Monospace: const frameBudgetMs = 8.33; // 120Hz target
          </Text>
        </Card>
      </Section>

      <Section title="Nested Interactive Links & Inline Views">
        <Card>
          <Text style={{ fontSize: 14, lineHeight: 22, color: palette().text }}>
            Tap inline links like{" "}
            <Text
              role="button"
              accessibilityLabel="Parley Shaping"
              onClick={() => {
                linkHits.update((n) => n + 1);
                lastLink.set("Parley Shaping");
              }}
              style={{ color: palette().accent, textDecorationLine: "underline", fontWeight: "600" }}
            >
              Parley Shaping
            </Text>{" "}
            or embed a{" "}
            <View
              inlineAlign="middle"
              inlineAlt="Active Badge"
              style={{
                paddingHorizontal: 8,
                paddingVertical: 2,
                borderRadius: 999,
                backgroundColor: palette().accentSoft,
              }}
            >
              <Text style={{ fontSize: 11, fontWeight: "600", color: palette().accent }}>
                Inline Pill
              </Text>
            </View>{" "}
            directly inside wrapping prose without breaking line flow.
          </Text>
          <Text style={{ fontSize: 12, color: palette().muted }}>
            Inline link presses: {linkHits()} (last: {lastLink()})
          </Text>
        </Card>
      </Section>

      <Section title="Selectable Text & @impasto/clipboard">
        <Card selectionArea>
          <Text selectable style={{ fontSize: 14, lineHeight: 20, color: palette().text }}>
            {copySample}
          </Text>
          <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 8, alignItems: "center" }}>
            <ActionButton
              label="Copy Sample to Clipboard"
              variant="primary"
              onClick={() => {
                setString(copySample);
                copiedStatus.set(`Clipboard: "${getString()}"`);
              }}
            />
            <If when={copiedStatus()}>
              {(msg) => <Text style={{ fontSize: 12, color: palette().success }}>{msg()}</Text>}
            </If>
          </View>
        </Card>
      </Section>

      <Section title="Line Clamping & Overflow">
        <Card>
          <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 8 }}>
            <Each of={[1, 2, 0] as const}>
              {(n) => (
                <Chip
                  label={n() === 0 ? "Unlimited" : `${n()} lines`}
                  selected={maxLines() === n()}
                  onClick={() => maxLines.set(n())}
                />
              )}
            </Each>
            <Each of={["ellipsis", "clip"] as const}>
              {(mode) => (
                <Chip
                  label={mode()}
                  selected={overflowMode() === mode()}
                  onClick={() => overflowMode.set(mode())}
                />
              )}
            </Each>
          </View>
          <Text
            style={{
              fontSize: 14,
              lineHeight: 20,
              color: palette().text,
              numberOfLines: maxLines(),
              textOverflow: overflowMode(),
            }}
          >
            This long paragraph demonstrates native line clamping and overflow behavior across CJK and Latin text: 跨平台渲染引擎在有限视口内按行宽折行，并在达到最大行数限制时决定截断或省略号显示。
          </Text>
        </Card>
      </Section>

      <Section title="CJK, Bidirectional & Alignment">
        <Card>
          <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 8 }}>
            <Each of={["left", "center", "right", "start", "end"] as const}>
              {(mode) => (
                <Chip
                  label={mode()}
                  selected={align() === mode()}
                  onClick={() => align.set(mode())}
                />
              )}
            </Each>
          </View>
          <Text style={{ fontSize: 14, color: palette().text, textAlign: align() }}>
            日本語・中文标点不断行测试，混合 English 123 与 العربية النص المزدوج الاتجاه。
          </Text>
        </Card>
      </Section>
    </View>
  );
}
