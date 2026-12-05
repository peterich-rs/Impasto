import { Input, Overlay, Scroll, Text, View, type Child, type Node, type Point, type TextProps, type ViewProps, type ViewStyle } from "impasto";
import type { DetailField } from "@app/devtools-core";
import { useWorkspace } from "../state/workspace";
import { useTokens, mono } from "../theme/tokens";
import { Icon, type Glyph } from "./Icons";

export function Divider(props: { vertical?: boolean }) {
  const c = useTokens();
  return <View class="shrink-0" style={{ width: props.vertical ? 1 : undefined, height: props.vertical ? undefined : 1, backgroundColor: c().border }} />;
}

export function Label(props: { children?: Child; subtle?: boolean; size?: number; mono?: boolean; tone?: string; lines?: number; weight?: number }) {
  const c = useTokens();
  return <Text
    style={{ color: props.tone ?? (props.subtle ? c().secondary : c().primary),
      fontSize: props.size ?? 12, fontWeight: props.weight ?? 400, ...(props.mono ? mono : {}), numberOfLines: props.lines ?? 1, textOverflow: "ellipsis" }}>
    {props.children}
  </Text>;
}

export function Readable(props: { children: string; lines?: number; mono?: boolean; size?: number }) {
  const c = useTokens();
  return <SelectableText style={{ color: c().primary, fontSize: props.size ?? 12,
    ...(props.mono ? mono : {}), numberOfLines: props.lines, textOverflow: "ellipsis" }}>{props.children}</SelectableText>;
}

export function Tool(props: { ref?: (node: Node) => void; label: string; icon?: Glyph; active?: boolean; disabled?: boolean; iconOnly?: boolean; tone?: string; style?: ViewStyle; onClick: () => void }) {
  const c = useTokens();
  return <View class="h-7 min-w-7 shrink-0 flex-row items-center justify-center gap-1 rounded px-1.5"
    ref={props.ref} role="button" focusable={!props.disabled} accessibilityLabel={props.label}
    style={props.style} hoverStyle={{ backgroundColor: c().hover }}
    selectedStyle={{ backgroundColor: c().selected }} disabledStyle={{ opacity: 0.45 }}
    state={{ selected: !!props.active, disabled: !!props.disabled }}
    onClick={() => { if (!props.disabled) props.onClick(); }}>
    <If when={props.icon}>{icon => <Icon name={icon()} color={props.tone ?? (props.active ? c().accent : undefined)} />}</If>
    <If when={!props.iconOnly}><Label tone={props.tone ?? (props.active ? c().accent : c().primary)}>{props.label}</Label></If>
  </View>;
}

export function Tabs<T extends string>(props: { items: readonly { id: T; label: string }[]; selected: T; select: (id: T) => void }) {
  return <Row class="gap-1" role="tablist" focusGroup={{ orientation: "horizontal", loop: true }}>
    <Each of={props.items} key={item => item.id}>{item =>
      <Tool label={item().label} active={item().id === props.selected} onClick={() => props.select(item().id)} />
    }</Each>
  </Row>;
}

export type FieldController = Node;
export function Search(props: { value: string; change: (value: string) => void; placeholder: string; width?: number; controller?: (field: FieldController) => void; submit?: (value: string) => void; onKeyDown?: (key: string) => boolean }) {
  const c = useTokens();
  return <Input class="h-7 min-w-24 rounded border px-2 text-xs"
    style={{ width: props.width ?? 220, color: c().primary, backgroundColor: c().canvas, borderColor: c().border }}
    ref={props.controller} value={props.value} placeholder={props.placeholder} returnKeyType="search"
    onChange={text => props.change(text.slice(0, 200))}
    onSubmit={() => props.submit?.(props.value)}
    onKeyDown={event => { if (props.onKeyDown?.(event.key)) event.preventDefault(); }} />;
}

export function Bar(props: { children?: Child }) {
  return <Row style={{ alignItems: "center", minHeight: 36, paddingLeft: 10, paddingRight: 10, gap: 6, flexWrap: "wrap", flexShrink: 0 }}>{props.children}</Row>;
}

export function Section(props: { title: string; detail?: string; fields?: readonly DetailField[]; children?: Child }) {
  const ws = useWorkspace();
  return <Column style={{ padding: 12, gap: 8, flexShrink: 0 }}>
    <Row style={{ gap: 8, alignItems: "center", justifyContent: "space-between" }}>
      <Label weight={600} size={13}>{props.title}</Label>
      <If when={props.detail}><Label subtle mono size={11}>{props.detail}</Label></If>
      <If when={props.fields?.length}>
        <Tool label="Copy JSON" onClick={() => void ws.copy(JSON.stringify(props.fields, null, 2), props.title)} />
        <Tool label="Copy table" onClick={() => void ws.copy(props.fields?.map(field =>
          [field.name, field.value.replace(/\r?\n/g, " ")].join("\t")).join("\n") ?? "", props.title)} />
      </If>
    </Row>
    {props.children}
  </Column>;
}

export function Empty(props: { title: string; hint?: string; action?: Child }) {
  return <Column style={{ padding: 20, gap: 8, alignItems: "flex-start", justifyContent: "center", minHeight: 88 }}>
    <Label size={14} weight={600}>{props.title}</Label>
    <If when={props.hint}><Label subtle lines={3}>{props.hint}</Label></If>
    {props.action}
  </Column>;
}

export function KeyValues(props: { fields: readonly DetailField[]; empty?: string }) {
  const c = useTokens();
  const ws = useWorkspace();
  return <If when={props.fields.length > 0} else={<Label subtle>{props.empty ?? "No retained details"}</Label>}>
    <Each of={props.fields} key={field => `${field.depth}:${field.name}`}>{field => {
      return <Row group="field" style={{ gap: 8, paddingTop: 3, paddingBottom: 3, minHeight: 34, alignItems: "flex-start", borderRadius: 2 }}>
      <Text style={{ color: c().secondary, fontSize: 11, paddingLeft: Math.min(field().depth, 3) * 5, width: "43%", flexShrink: 0, numberOfLines: 2 }}>{field().name}</Text>
      <View style={{ flex: 1, minWidth: 0 }}><Readable mono size={11}>{field().value}</Readable></View>
      <View style={{ width: 42, flexShrink: 0 }}>
        <View class="hidden group-hover/field:flex">
          <Pressable role="button" accessibilityLabel={`Copy ${field().name}`}
            onClick={() => void ws.copy(field().value, field().name)}
            style={{ height: 22, paddingLeft: 6, paddingRight: 6, borderRadius: 4, alignItems: "center", justifyContent: "center", cursor: "pointer" }} hoverStyle={{ backgroundColor: c().hover }}>
            <Text style={{ fontSize: 11, color: c().primary }}>Copy</Text>
          </Pressable>
        </View>
      </View>
    </Row>; }}</Each>
  </If>;
}

export function Pane(props: { children?: Child }) {
  return <Scroll style={{ flex: 1, minWidth: 0, minHeight: 0 }}>
    <SelectionArea style={{ width: "100%", minHeight: "100%" }}>{props.children}</SelectionArea>
  </Scroll>;
}

export function Spacer() { return <View style={{ flex: 1, minWidth: 0 }} />; }

export const bytes = (value: number) => value >= 1048576 ? `${(value / 1048576).toFixed(2)} MiB`
  : value >= 1024 ? `${(value / 1024).toFixed(1)} KiB` : `${Math.round(value)} B`;
export const ms = (value: number | null | undefined) => value == null ? "—" : `${value.toFixed(2)} ms`;

export function Column(props: ViewProps) { return <View class="flex-col" {...props} />; }
export function Row(props: ViewProps) { return <View class="flex-row" {...props} />; }
export function Pressable(props: ViewProps) { return <View focusable {...props} />; }
export function RepaintBoundary(props: ViewProps) { return <View {...props} repaintBoundary />; }
export function SelectableText(props: TextProps) { return <Text {...props} selectable />; }
export function SelectionArea(props: ViewProps) { return <View {...props} selectionArea />; }

type DismissableProps = { open: boolean; onClose: () => void; children?: Child; style?: ViewProps["style"] };

export function Dialog(props: DismissableProps & { scrimProps?: ViewProps }) {
  return <If when={props.open}><Overlay class="absolute inset-0 items-center justify-center bg-black/50"
    onCancel={props.onClose} style={props.scrimProps?.style}>
    <View class="absolute inset-0" onClick={props.onClose} />
    <View class="max-w-[94%] rounded-lg p-3" style={props.style}>{props.children}</View>
  </Overlay></If>;
}

export function Popover(props: DismissableProps & { anchor: Node | null }) {
  return <If when={props.open && props.anchor}><Overlay anchor={props.anchor} placement="bottom-start"
    onCancel={props.onClose} onPressOutside={props.onClose} style={props.style}>{props.children}</Overlay></If>;
}

export function Menu(props: DismissableProps & { anchor: Point; contentProps?: ViewProps }) {
  return <If when={props.open}><Overlay class="absolute" style={[{ top: props.anchor.y, left: props.anchor.x }, props.contentProps?.style]}
    onCancel={props.onClose} onPressOutside={props.onClose}>{props.children}</Overlay></If>;
}

export const SplitPane = {
  Handle(props: ViewProps & { orientation: "horizontal" | "vertical"; onResizeBy: (delta: number) => void }) {
    return <View class="shrink-0" focusable accessibilityLabel={props.accessibilityLabel}
      style={[{ cursor: props.orientation === "horizontal" ? "col-resize" : "row-resize" }, props.style]}
      dragClaim="free" onDragBy={(dx, dy) => props.onResizeBy(props.orientation === "horizontal" ? dx : dy)}
      onKey={key => {
        const axis = props.orientation === "horizontal" ? ["Left", "Right"] : ["Up", "Down"];
        if (key === axis[0]) props.onResizeBy(-8);
        if (key === axis[1]) props.onResizeBy(8);
      }}>
      {props.children}
    </View>;
  },
};
