import { createSignal } from "solid-js";
import {
  Column, InlineBox, ScrollArea, SelectableText, SelectionArea, Text,
} from "@impasto/solid-ui";
import { loc } from "../copy.ts";
import { Action, colors, filling, Label, Rule } from "../widgets/stocks/ui.tsx";

export function TextSelectionPage(props: { back: () => void }) {
  const [expanded, setExpanded] = createSignal(false);
  const body = { fontSize: 16, color: colors.ink };
  return <Column style={[filling, { backgroundColor: colors.bg }]}>
    <Column style={{ padding: 16, gap: 8 }}>
      <Action label={loc("返回", "Back")} onClick={props.back} style={{ alignSelf: "flex-start" }} />
      <Label size={22}>{loc("富文本选区", "Rich text selection")}</Label>
      <Label size={13} color={colors.dim}>
        {loc("拖选或长按正文。点击内联标签可改变行宽。", "Drag or long-press a paragraph. Tap the inline badge to reflow the line.")}
      </Label>
    </Column>
    <Rule />
    <ScrollArea style={[filling, { maxHeight: 340 }]}>
      <SelectionArea style={{ padding: 16, gap: 24 }}>
        <SelectableText style={body}>
          {loc("报价更新后会显示 ", "Updated quotes carry a ")}
          <InlineBox align="middle" alt=" [Live quote] ">
            <Action label={expanded() ? loc("盘中实时报价", "Live market quote") : loc("实时", "Live")}
              onClick={() => setExpanded(value => !value)} />
          </InlineBox>
          {loc(" 标签。改变标签宽度时，正文会重新换行。", " badge. The surrounding text reflows when the badge changes size.")}
        </SelectableText>
        <SelectableText style={body}>
          {loc("选区可以跨过标签和段落。复制时会包含标签的替代文字。", "Selection crosses the inline control and paragraph boundaries. Copy includes the badge’s alternative text.")}
        </SelectableText>
        <SelectableText style={body}>أسعار السوق · Market quotes · 123.45</SelectableText>
        <SelectableText style={[body, { marginBottom: 168 }]}>
          {loc("拖动选区手柄到视口边缘可继续滚动。", "Drag a selection handle to the viewport edge to scroll through the brief.")}
        </SelectableText>
        <Text style={{ fontSize: 12, color: colors.dim }}>Impasto Quotes</Text>
      </SelectionArea>
    </ScrollArea>
  </Column>;
}
