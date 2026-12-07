import { Input, Overlay, Scroll, Text, View, type Child, type Node, type Point, type ViewProps, type ViewStyle } from "impasto";
import type { DetailField } from "@app/devtools-core";
import { useWorkspace } from "../state/workspace";
import { type Tone } from "../theme/tokens";
import { Icon, type Glyph } from "./Icons";

export function Divider(props: { vertical?: boolean }) {
  return (
    <View
      class={props.vertical ? "w-px self-stretch shrink-0 bg-border" : "h-px w-full shrink-0 bg-border"}
    />
  );
}

export function Label(props: {
  children?: Child;
  subtle?: boolean;
  size?: number;
  mono?: boolean;
  tone?: Tone;
  lines?: number;
  weight?: number;
}) {
  const customLines = () =>
    props.lines != null && ![0, 1, 2, 3, 5, 8].includes(props.lines)
      ? { numberOfLines: props.lines }
      : undefined;
  return (
    <Text
      class="text-ellipsis"
      classList={{
        "text-foreground": !props.tone && !props.subtle || props.tone === "default",
        "text-muted-foreground": props.tone === "muted" || (!props.tone && !!props.subtle),
        "text-primary": props.tone === "accent",
        "text-emerald-700": props.tone === "ok",
        "dark:text-emerald-400": props.tone === "ok",
        "text-amber-700": props.tone === "warn",
        "dark:text-amber-400": props.tone === "warn",
        "text-destructive": props.tone === "danger",
        "font-mono": !!props.mono,
        "text-[9px]": props.size === 9,
        "text-[10px]": props.size === 10,
        "text-[11px]": props.size === 11,
        "text-xs": !props.size || props.size === 12,
        "text-[13px]": props.size === 13,
        "text-sm": props.size === 14,
        "text-base": props.size === 16,
        "font-normal": !props.weight || props.weight === 400,
        "font-medium": props.weight === 500,
        "font-semibold": props.weight === 600,
        "line-clamp-none": props.lines === 0,
        "line-clamp-1": props.lines == null || props.lines === 1,
        "line-clamp-2": props.lines === 2,
        "line-clamp-3": props.lines === 3,
        "line-clamp-5": props.lines === 5,
        "line-clamp-8": props.lines === 8,
      }}
      style={customLines()}
    >
      {props.children}
    </Text>
  );
}

export function Readable(props: {
  children: string;
  lines?: number;
  mono?: boolean;
  size?: number;
  tone?: Tone;
}) {
  return (
    <Text
      selectable
      class="text-ellipsis"
      classList={{
        "text-foreground": !props.tone || props.tone === "default",
        "text-muted-foreground": props.tone === "muted",
        "text-primary": props.tone === "accent",
        "text-emerald-700": props.tone === "ok",
        "dark:text-emerald-400": props.tone === "ok",
        "text-amber-700": props.tone === "warn",
        "dark:text-amber-400": props.tone === "warn",
        "text-destructive": props.tone === "danger",
        "font-mono": !!props.mono,
        "text-[11px]": props.size === 11,
        "text-xs": !props.size || props.size === 12,
        "line-clamp-1": props.lines === 1,
        "line-clamp-3": props.lines === 3,
      }}
    >
      {props.children}
    </Text>
  );
}

export function Badge(props: { label: string; tone?: Tone; mono?: boolean }) {
  return (
    <View
      class="shrink-0 flex-row items-center rounded border px-1.5 py-0.5"
      classList={{
        "bg-secondary border-border": !props.tone || props.tone === "default" || props.tone === "muted",
        "bg-primary/15 border-primary/35": props.tone === "accent",
        "bg-emerald-500/15 border-emerald-500/35": props.tone === "ok",
        "bg-amber-500/15 border-amber-500/35": props.tone === "warn",
        "bg-destructive/15 border-destructive/35": props.tone === "danger",
      }}
    >
      <Label size={10} weight={500} mono={props.mono} tone={props.tone ?? "muted"}>
        {props.label}
      </Label>
    </View>
  );
}

export function Tool(props: {
  ref?: (node: Node) => void;
  label: string;
  icon?: Glyph;
  active?: boolean;
  disabled?: boolean;
  iconOnly?: boolean;
  tone?: Tone;
  truncate?: boolean;
  style?: ViewStyle;
  onClick: () => void;
}) {
  return (
    <View
      class="h-7 min-w-7 flex-row items-center gap-1.5 rounded-md px-2 hover:bg-accent selected:bg-primary/15 disabled:opacity-45 focus-visible:ring-1 focus-visible:ring-ring"
      classList={{
        "shrink-0 justify-center": !props.truncate,
        "shrink min-w-0 max-w-full justify-start": !!props.truncate,
        "cursor-pointer": !props.disabled,
      }}
      ref={props.ref}
      role="button"
      focusable={!props.disabled}
      accessibilityLabel={props.label}
      style={props.style}
      state={{ selected: !!props.active, disabled: !!props.disabled }}
      onClick={() => {
        if (!props.disabled) props.onClick();
      }}
    >
      <If when={props.icon}>
        {icon => <Icon name={icon()} size={15} tone={props.tone ?? (props.active ? "accent" : "muted")} />}
      </If>
      <If when={!props.iconOnly}>
        <Label weight={props.active ? 500 : 400} tone={props.tone ?? (props.active ? "accent" : "default")}>
          {props.label}
        </Label>
      </If>
    </View>
  );
}

export function Tabs<T extends string>(props: {
  items: readonly { id: T; label: string }[];
  selected: T;
  select: (id: T) => void;
}) {
  return (
    <View
      class="flex-row items-center gap-0.5 rounded-md bg-secondary/80 border border-border p-0.5 shrink-0"
      role="tablist"
      focusGroup={{ orientation: "horizontal", loop: true }}
    >
      <Each of={props.items} key={item => item.id}>
        {item => {
          const isSelected = () => item().id === props.selected;
          return (
            <View
              role="button"
              focusable
              accessibilityLabel={item().label}
              state={{ selected: isSelected() }}
              class="h-6 flex-row items-center justify-center rounded px-2.5 cursor-pointer hover:bg-accent/70 selected:bg-card focus-visible:ring-1 focus-visible:ring-ring"
              onClick={() => props.select(item().id)}
            >
              <Label
                size={11}
                weight={isSelected() ? 600 : 400}
                tone={isSelected() ? "accent" : "muted"}
              >
                {item().label}
              </Label>
            </View>
          );
        }}
      </Each>
    </View>
  );
}

export function MetricCard(props: {
  title: string;
  value: string;
  note?: string;
  tone?: Tone;
  compact?: boolean;
  onClick?: () => void;
}) {
  return (
    <View
      repaintBoundary
      role={props.onClick ? "button" : undefined}
      focusable={!!props.onClick}
      accessibilityLabel={props.onClick ? props.title : undefined}
      onClick={props.onClick}
      class="rounded-md border border-border bg-card flex-col justify-between"
      classList={{
        "min-w-[138px] p-3 gap-1": !props.compact,
        "min-w-[82px] flex-1 p-2 gap-0.5": !!props.compact,
        "cursor-pointer hover:bg-accent/60 focus-visible:ring-1 focus-visible:ring-ring": !!props.onClick,
      }}
    >
      <Label size={10} weight={500} subtle>{props.title}</Label>
      <Label size={props.compact ? 14 : 16} weight={600} mono tone={props.tone ?? "default"}>
        {props.value}
      </Label>
      <If when={props.note}>
        {note => <Label size={10} subtle lines={props.compact ? 1 : 2}>{note()}</Label>}
      </If>
    </View>
  );
}

export type FieldController = Node;
export function Search(props: {
  value: string;
  change: (value: string) => void;
  placeholder: string;
  width?: number;
  flex?: boolean;
  controller?: (field: FieldController) => void;
  submit?: (value: string) => void;
  onKeyDown?: (key: string) => boolean;
}) {
  return (
    <Input
      class="h-7 min-w-24 rounded-md border border-input bg-background px-2 text-xs text-foreground placeholder:text-muted-foreground focus-visible:ring-1 focus-visible:ring-ring"
      classList={{ "flex-1": !!props.flex }}
      style={props.flex ? undefined : { width: props.width ?? 220 }}
      ref={props.controller}
      value={props.value}
      placeholder={props.placeholder}
      returnKeyType="search"
      onChange={text => props.change(text.slice(0, 200))}
      onSubmit={() => props.submit?.(props.value)}
      onKeyDown={event => {
        if (props.onKeyDown?.(event.key)) event.preventDefault();
      }}
    />
  );
}

export function Bar(props: { children?: Child }) {
  return (
    <View class="flex-row items-center min-h-9 px-2.5 py-1 gap-1.5 flex-wrap shrink-0">
      {props.children}
    </View>
  );
}

export function Section(props: {
  title: string;
  detail?: string;
  fields?: readonly DetailField[];
  actions?: Child;
  children?: Child;
}) {
  const ws = useWorkspace();
  return (
    <View class="flex-col p-3 gap-2 shrink-0">
      <View repaintBoundary class="flex-row gap-2 items-center justify-between">
        <Label weight={600} size={13}>{props.title}</Label>
        <View class="flex-row items-center gap-1.5 shrink-0">
          <If when={props.detail}><Label subtle mono size={11}>{props.detail}</Label></If>
          {props.actions}
          <If when={props.fields?.length}>
            <Tool label="Copy JSON" onClick={() => void ws.copy(JSON.stringify(props.fields, null, 2), props.title)} />
            <Tool
              label="Copy table"
              onClick={() =>
                void ws.copy(
                  props.fields?.map(field => [field.name, field.value.replace(/\r?\n/g, " ")].join("\t")).join("\n") ?? "",
                  props.title,
                )
              }
            />
          </If>
        </View>
      </View>
      {props.children}
    </View>
  );
}

export function Empty(props: { title: string; hint?: string; action?: Child }) {
  return (
    <View class="flex-col p-5 gap-2 items-start justify-center min-h-[88px]">
      <Label size={14} weight={600}>{props.title}</Label>
      <If when={props.hint}><Label subtle lines={3}>{props.hint}</Label></If>
      {props.action}
    </View>
  );
}

export function KeyValues(props: { fields: readonly DetailField[]; empty?: string }) {
  const ws = useWorkspace();
  return (
    <If when={props.fields.length > 0} else={<Label subtle>{props.empty ?? "No retained details"}</Label>}>
      <Each of={props.fields} key={field => `${field.depth}:${field.name}`}>
        {field => (
          <View group="field" class="flex-row gap-2 py-0.5 min-h-[26px] items-start rounded hover:bg-accent/35">
            <Text
              class="w-[43%] shrink-0 text-[11px] text-muted-foreground line-clamp-2 text-ellipsis"
              style={field().depth ? { paddingLeft: Math.min(field().depth, 3) * 6 } : undefined}
            >
              {field().name}
            </Text>
            <View class="flex-1 min-w-0">
              <Readable mono size={11}>{field().value}</Readable>
            </View>
            <View class="w-11 shrink-0 items-end">
              <View class="hidden group-hover/field:flex">
                <View
                  role="button"
                  focusable
                  accessibilityLabel={`Copy ${field().name}`}
                  onClick={() => void ws.copy(field().value, field().name)}
                  class="h-[22px] px-1.5 rounded items-center justify-center cursor-pointer hover:bg-accent"
                >
                  <Text class="text-[11px] text-foreground">Copy</Text>
                </View>
              </View>
            </View>
          </View>
        )}
      </Each>
    </If>
  );
}

export function Pane(props: { children?: Child }) {
  return (
    <Scroll class="flex-1 min-w-0 min-h-0">
      <View selectionArea class="w-full min-h-full">
        {props.children}
      </View>
    </Scroll>
  );
}

export function Spacer() {
  return <View class="flex-1 min-w-0" />;
}

export const bytes = (value: number) =>
  value >= 1048576
    ? `${(value / 1048576).toFixed(2)} MiB`
    : value >= 1024
      ? `${(value / 1024).toFixed(1)} KiB`
      : `${Math.round(value)} B`;

export const ms = (value: number | null | undefined) => (value == null ? "—" : `${value.toFixed(2)} ms`);

type DismissableProps = { open: boolean; onClose: () => void; children?: Child; style?: ViewProps["style"] };

export function Dialog(props: DismissableProps & { width?: number; borderless?: boolean }) {
  return (
    <If when={props.open}>
      <Overlay class="absolute inset-0 items-center justify-center bg-black/55" onCancel={props.onClose}>
        <View class="absolute inset-0" onClick={props.onClose} />
        <View
          class="max-w-[94%] rounded-lg overflow-hidden"
          classList={{
            "bg-popover border border-input p-3 gap-1.5": !props.borderless,
          }}
          style={props.width ? [{ width: props.width }, props.style] : props.style}
        >
          {props.children}
        </View>
      </Overlay>
    </If>
  );
}

export function Popover(props: DismissableProps & { anchor: Node | null; width?: number }) {
  return (
    <If when={props.open && props.anchor}>
      <Overlay
        anchor={props.anchor}
        placement="bottom-start"
        onCancel={props.onClose}
        onPressOutside={props.onClose}
        class="max-h-[340px] rounded-md border border-input bg-popover overflow-hidden"
        style={props.width ? [{ width: props.width }, props.style] : props.style}
      >
        {props.children}
      </Overlay>
    </If>
  );
}

export function Menu(props: DismissableProps & { anchor: Point }) {
  return (
    <If when={props.open}>
      <Overlay
        class="absolute rounded-md border border-input bg-popover p-1 min-w-[160px]"
        style={[{ top: props.anchor.y, left: props.anchor.x }, props.style]}
        onCancel={props.onClose}
        onPressOutside={props.onClose}
      >
        {props.children}
      </Overlay>
    </If>
  );
}

export const SplitPane = {
  Handle(props: { orientation: "horizontal" | "vertical"; accessibilityLabel?: string; onResizeBy: (delta: number) => void; children?: Child }) {
    return (
      <View
        class="shrink-0 items-center justify-center"
        classList={{
          "w-[5px] h-full cursor-col-resize": props.orientation === "horizontal",
          "h-[5px] w-full cursor-row-resize": props.orientation === "vertical",
        }}
        focusable
        accessibilityLabel={props.accessibilityLabel}
        dragClaim="free"
        onDragBy={(dx, dy) => props.onResizeBy(props.orientation === "horizontal" ? dx : dy)}
        onKey={key => {
          const axis = props.orientation === "horizontal" ? ["Left", "Right"] : ["Up", "Down"];
          if (key === axis[0]) props.onResizeBy(-8);
          if (key === axis[1]) props.onResizeBy(8);
        }}
      >
        {props.children}
      </View>
    );
  },
};
