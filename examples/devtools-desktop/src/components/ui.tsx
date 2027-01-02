import { Canvas, Input, List, Overlay, Scroll, Text, View, colorScheme, computed, selector, signal, windowMetrics, type Child, type Node, type Point, type ViewProps, type ViewStyle } from "impasto";
import type { DetailField } from "@app/devtools-core";
import { useWorkspace, type ToastMessage } from "../state/workspace";
import { canvasPalette, type Tone } from "../theme/tokens";
import { Icon, type Glyph } from "./Icons";

export function Divider(props: { vertical?: boolean }) {
  return (
    <View
      class={props.vertical ? "w-px self-stretch shrink-0 bg-border" : "h-px w-full shrink-0 bg-border"}
    />
  );
}

const TONE_CLASS: Record<Tone, string> = {
  default: "text-foreground",
  muted: "text-muted-foreground",
  accent: "text-primary",
  ok: "text-emerald-700 dark:text-emerald-400",
  warn: "text-amber-700 dark:text-amber-400",
  danger: "text-destructive",
};

const LABEL_SIZE_CLASS: Record<number, string> = {
  9: "text-[9px]",
  10: "text-[10px]",
  11: "text-[11px]",
  12: "text-xs",
  13: "text-[13px]",
  14: "text-sm",
  15: "text-[15px]",
  16: "text-base",
  18: "text-[18px]",
};

const READABLE_SIZE_CLASS: Record<number, string> = {
  11: "text-[11px]",
  12: "text-xs",
};

const WEIGHT_CLASS: Record<number, string> = {
  400: "font-normal",
  500: "font-medium",
  600: "font-semibold",
  700: "font-bold",
};

const LABEL_LINES_CLASS: Record<number, string> = {
  0: "line-clamp-none",
  1: "line-clamp-1",
  2: "line-clamp-2",
  3: "line-clamp-3",
  5: "line-clamp-5",
  8: "line-clamp-8",
};

const READABLE_LINES_CLASS: Record<number, string> = {
  1: "line-clamp-1",
  3: "line-clamp-3",
};

function labelClass(props: {
  subtle?: boolean;
  size?: number;
  mono?: boolean;
  tone?: Tone;
  inverse?: boolean;
  onPrimary?: boolean;
  uppercase?: boolean;
  lines?: number;
  weight?: number;
}): string {
  const toneClass = props.onPrimary
    ? "text-primary-foreground"
    : props.inverse
      ? "text-background"
      : TONE_CLASS[props.tone ?? (props.subtle ? "muted" : "default")];
  const size = LABEL_SIZE_CLASS[props.size ?? 12] ?? "";
  const weight = WEIGHT_CLASS[props.weight ?? 400] ?? "";
  const lines = LABEL_LINES_CLASS[props.lines ?? 1] ?? "";
  const caps = props.uppercase ? "uppercase tracking-wider" : "";
  return `text-ellipsis ${toneClass} ${props.mono ? "font-mono" : ""} ${size} ${weight} ${lines} ${caps}`;
}

function readableClass(props: {
  lines?: number;
  mono?: boolean;
  size?: number;
  tone?: Tone;
}): string {
  const tone: Tone = props.tone ?? "default";
  const size = READABLE_SIZE_CLASS[props.size ?? 12] ?? "";
  const lines = props.lines != null ? (READABLE_LINES_CLASS[props.lines] ?? "") : "";
  return `text-ellipsis ${TONE_CLASS[tone]} ${props.mono ? "font-mono" : ""} ${size} ${lines}`;
}

export function Label(props: {
  children?: Child;
  subtle?: boolean;
  size?: number;
  mono?: boolean;
  tone?: Tone;
  inverse?: boolean;
  onPrimary?: boolean;
  uppercase?: boolean;
  lines?: number;
  weight?: number;
}) {
  const customLines = () =>
    props.lines != null && ![0, 1, 2, 3, 5, 8].includes(props.lines)
      ? { numberOfLines: props.lines }
      : undefined;
  return (
    <Text class={labelClass(props)} style={customLines()}>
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
    <Text selectable class={readableClass(props)}>
      {props.children}
    </Text>
  );
}

export function Badge(props: { label: string; tone?: Tone; mono?: boolean; class?: string }) {
  return (
    <View
      class={`shrink-0 flex-row items-center rounded-md border px-1.5 py-0.5 ${props.class ?? ""}`}
      classList={{
        "bg-secondary/90 border-border": !props.tone || props.tone === "default" || props.tone === "muted",
        "bg-primary/12 border-primary/30": props.tone === "accent",
        "bg-emerald-500/12 border-emerald-500/30": props.tone === "ok",
        "bg-amber-500/12 border-amber-500/30": props.tone === "warn",
        "bg-destructive/12 border-destructive/30": props.tone === "danger",
      }}
    >
      <Label size={10} weight={500} mono={props.mono} tone={props.tone ?? "muted"}>
        {props.label}
      </Label>
    </View>
  );
}

export function StatusPill(props: { label: string; tone?: Tone; icon?: Glyph; dot?: boolean; mono?: boolean }) {
  return (
    <View
      class="shrink-0 flex-row items-center gap-1.5 rounded-full border px-2.5 py-0.5"
      classList={{
        "bg-secondary/90 border-border": !props.tone || props.tone === "default" || props.tone === "muted",
        "bg-primary/12 border-primary/30": props.tone === "accent",
        "bg-emerald-500/12 border-emerald-500/30": props.tone === "ok",
        "bg-amber-500/12 border-amber-500/30": props.tone === "warn",
        "bg-destructive/12 border-destructive/30": props.tone === "danger",
      }}
    >
      <If when={props.dot}>
        <View
          class="w-1.5 h-1.5 rounded-full shrink-0"
          classList={{
            "bg-emerald-500": props.tone === "ok",
            "bg-amber-500": props.tone === "warn",
            "bg-destructive": props.tone === "danger",
            "bg-primary": props.tone === "accent",
            "bg-muted-foreground": !props.tone || props.tone === "default" || props.tone === "muted",
          }}
        />
      </If>
      <If when={props.icon}>
        {icon => <Icon name={icon()} size={11} tone={props.tone ?? "muted"} />}
      </If>
      <Label size={11} weight={500} mono={props.mono} tone={props.tone ?? "muted"}>
        {props.label}
      </Label>
    </View>
  );
}

export function Kbd(props: { children?: Child }) {
  return (
    <View class="shrink-0 rounded-md border border-border/90 bg-muted px-1.5 py-0.5 shadow-2xs items-center justify-center">
      <Label size={10} weight={500} mono subtle>{props.children}</Label>
    </View>
  );
}

export function Card(props: { children?: Child; class?: string }) {
  return (
    <View class={`rounded-xl border border-border/90 bg-card shadow-xs overflow-hidden ${props.class ?? ""}`}>
      {props.children}
    </View>
  );
}

export function Tool(props: {
  ref?: (node: Node) => void;
  label: string;
  icon?: Glyph;
  iconTone?: Tone;
  trailingIcon?: Glyph;
  active?: boolean;
  disabled?: boolean;
  iconOnly?: boolean;
  tone?: Tone;
  variant?: "ghost" | "outline" | "primary" | "danger";
  size?: "sm" | "md";
  shortcut?: string;
  truncate?: boolean;
  style?: ViewStyle;
  onClick: () => void;
}) {
  const isPrimary = () => props.variant === "primary";
  const isDanger = () => props.variant === "danger";
  const isOutline = () => props.variant === "outline";
  const isSmall = () => props.size === "sm";
  const effectiveTone = (): Tone | undefined => {
    if (isPrimary()) return undefined;
    if (props.tone) return props.tone;
    if (isDanger()) return "danger";
    if (props.iconOnly && !isOutline()) return props.active ? "default" : "muted";
    return props.active ? "accent" : undefined;
  };
  return (
    <View
      class="flex-row items-center gap-1.5 rounded-lg border border-transparent disabled:opacity-45 focus-visible:ring-1 focus-visible:ring-ring"
      classList={{
        "h-6 min-w-6": isSmall(),
        "h-7 min-w-7": !isSmall(),
        "w-6 px-0": isSmall() && !!props.iconOnly,
        "w-7 px-0": !isSmall() && !!props.iconOnly,
        "px-2": isSmall() && !props.iconOnly,
        "px-2.5": !isSmall() && !props.iconOnly,
        "shrink-0 justify-center": !props.truncate,
        "shrink min-w-0 max-w-full justify-start": !!props.truncate,
        "cursor-pointer": !props.disabled,
        "bg-primary border-primary/80 hover:opacity-90 shadow-xs": isPrimary(),
        "bg-destructive/15 border-destructive/40 hover:bg-destructive/22": isDanger(),
        "bg-card border-border hover:bg-accent hover:border-input selected:bg-primary/14 selected:border-primary/40 shadow-2xs": isOutline(),
        "hover:bg-accent selected:bg-accent selected:border-border/80": !isPrimary() && !isDanger() && !isOutline() && !!props.iconOnly,
        "hover:bg-accent selected:bg-primary/14": !isPrimary() && !isDanger() && !isOutline() && !props.iconOnly,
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
        {icon => (
          <Icon
            name={icon()}
            size={isSmall() ? 13 : 14}
            color={isPrimary() ? "#FFFFFF" : undefined}
            tone={isPrimary() ? undefined : props.iconTone ?? effectiveTone() ?? "muted"}
          />
        )}
      </If>
      <If when={!props.iconOnly}>
        <Label
          size={isSmall() ? 11 : 12}
          weight={isPrimary() || isDanger() || props.active ? 500 : 400}
          onPrimary={isPrimary()}
          tone={isPrimary() ? undefined : effectiveTone() ?? "default"}
        >
          {props.label}
        </Label>
      </If>
      <If when={!props.iconOnly ? props.trailingIcon : undefined}>
        {icon => (
          <Icon
            name={icon()}
            size={11}
            color={isPrimary() ? "#FFFFFF" : undefined}
            tone={isPrimary() ? undefined : props.iconTone ?? effectiveTone() ?? "muted"}
          />
        )}
      </If>
      <If when={!props.iconOnly ? props.shortcut : undefined}>
        {shortcut => <Kbd>{shortcut()}</Kbd>}
      </If>
    </View>
  );
}

export function Tabs<T extends string>(props: {
  items: readonly { id: T; label: string; icon?: Glyph; badge?: string | number }[];
  selected: T;
  select: (id: T) => void;
  variant?: "segmented" | "underline";
}) {
  const isUnderline = () => props.variant === "underline";
  const isTabSelected = selector(() => props.selected);
  return (
    <View
      class="flex-row items-center shrink-0"
      classList={{
        "gap-1": isUnderline(),
        "gap-0.5 rounded-lg bg-muted border border-border/80 p-0.5": !isUnderline(),
      }}
      role="tablist"
      focusGroup={{ orientation: "horizontal", loop: true }}
    >
      <Each of={props.items} key={item => item.id}>
        {item => {
          const isSelected = () => isTabSelected(item().id);
          return (
            <View
              role="button"
              focusable
              accessibilityLabel={item().label}
              state={{ selected: isSelected() }}
              class="flex-row items-center justify-center gap-1.5 cursor-pointer focus-visible:ring-1 focus-visible:ring-ring"
              classList={{
                "h-9 px-3 relative rounded-t-md hover:bg-accent/40": isUnderline(),
                "h-[26px] rounded-md px-2.5 border border-transparent hover:bg-accent/50 selected:bg-card selected:border-border/80 selected:shadow-xs": !isUnderline(),
              }}
              onClick={() => props.select(item().id)}
            >
              <If when={item().icon}>
                {icon => <Icon name={icon()} size={13} tone={isSelected() ? "accent" : "muted"} />}
              </If>
              <Label
                size={isUnderline() ? 12 : 11}
                weight={isSelected() ? 600 : 500}
                tone={isSelected() ? "default" : "muted"}
              >
                {item().label}
              </Label>
              <If when={item().badge != null}>
                <View class="rounded-full bg-secondary px-1.5 py-0.5">
                  <Label size={9} mono weight={600} tone={isSelected() ? "accent" : "muted"}>
                    {String(item().badge)}
                  </Label>
                </View>
              </If>
              <If when={isUnderline()}>
                <View
                  class="absolute left-2 right-2 bottom-0 h-[2px] rounded-full"
                  classList={{
                    "bg-primary": isSelected(),
                    "bg-transparent": !isSelected(),
                  }}
                />
              </If>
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
  const showDot = () => props.tone === "ok" || props.tone === "warn" || props.tone === "danger" || props.tone === "accent";
  return (
    <View
      repaintBoundary
      role={props.onClick ? "button" : undefined}
      focusable={!!props.onClick}
      accessibilityLabel={props.onClick ? props.title : undefined}
      onClick={props.onClick}
      class="rounded-xl border border-border/90 bg-card shadow-xs flex-col justify-between"
      classList={{
        "min-w-[140px] p-3 gap-1": !props.compact,
        "min-w-[82px] flex-1 p-2.5 gap-0.5": !!props.compact,
        "cursor-pointer hover:bg-accent/55 hover:border-input focus-visible:ring-1 focus-visible:ring-ring": !!props.onClick,
      }}
    >
      <View class="flex-row items-center gap-1.5 min-w-0">
        <View
          class="w-1.5 h-1.5 rounded-full shrink-0"
          classList={{
            "bg-emerald-500": props.tone === "ok",
            "bg-amber-500": props.tone === "warn",
            "bg-destructive": props.tone === "danger",
            "bg-primary": props.tone === "accent",
            "bg-muted-foreground/30": !showDot(),
          }}
        />
        <Label size={11} weight={500} subtle>{props.title}</Label>
      </View>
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
    <View
      class="h-7 min-w-28 flex-row items-center gap-1.5 rounded-lg border border-input/80 bg-background/90 px-2 focus-within:border-primary"
      classList={{ "flex-1": !!props.flex }}
      style={props.flex ? undefined : { width: props.width ?? 220 }}
    >
      <Icon name="search" size={13} tone="muted" />
      <Input
        class="flex-1 min-w-0 h-full bg-transparent text-xs text-foreground placeholder:text-muted-foreground"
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
      <If when={props.value.length > 0}>
        <View
          role="button"
          focusable
          accessibilityLabel="Clear search"
          onClick={() => props.change("")}
          class="w-4 h-4 rounded items-center justify-center cursor-pointer hover:bg-accent"
        >
          <Icon name="close" size={10} tone="muted" />
        </View>
      </If>
    </View>
  );
}

export function Bar(props: { children?: Child }) {
  return (
    <View class="flex-row items-center min-h-[38px] px-3 py-1.5 gap-1.5 flex-wrap shrink-0">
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
    <View class="flex-col p-3.5 gap-2.5 shrink-0">
      <View repaintBoundary class="flex-row gap-2 items-center justify-between">
        <Label weight={600} size={12}>{props.title}</Label>
        <View class="flex-row items-center gap-1 shrink-0">
          <If when={props.detail}><Label subtle mono size={11}>{props.detail}</Label></If>
          {props.actions}
          <If when={props.fields?.length}>
            <Tool size="sm" label="Copy JSON" onClick={() => void ws.copy(JSON.stringify(props.fields, null, 2), props.title)} />
            <Tool
              size="sm"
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

export type ProportionSegment = {
  label: string;
  value: number;
  formatted: string;
  color: string;
};

export function ProportionBar(props: {
  segments: readonly ProportionSegment[];
  height?: number;
}) {
  const height = () => props.height ?? 8;
  return (
    <View class="flex-col gap-2 w-full">
      <View
        class="w-full flex-row rounded-full overflow-hidden bg-secondary"
        style={{ height: height() }}
      >
        <Each of={props.segments} key={seg => seg.label}>{seg => {
          const value = computed(() => seg().value);
          const color = computed(() => seg().color);
          return (
            <View
              class="h-full"
              style={{
                flexGrow: Math.max(0, value()),
                flexBasis: 0,
                minWidth: value() > 0 ? 2 : 0,
                backgroundColor: color(),
              }}
            />
          );
        }}</Each>
      </View>
      <View class="flex-row flex-wrap gap-3 items-center">
        <Each of={props.segments} key={seg => seg.label}>{seg => {
          const label = computed(() => seg().label);
          const formatted = computed(() => seg().formatted);
          const color = computed(() => seg().color);
          return (
            <View class="flex-row items-center gap-1.5">
              <View class="w-2 h-2 rounded-sm shrink-0" style={{ backgroundColor: color() }} />
              <Label size={11} subtle>{label()}</Label>
              <Label size={11} mono>{formatted()}</Label>
            </View>
          );
        }}</Each>
      </View>
    </View>
  );
}

export function TileMatrix(props: {
  title: string;
  summary: string;
  buckets: readonly ProportionSegment[];
  capacity: number;
  thresholdFraction?: number;
  footerHint?: string;
  action?: Child;
  columns?: number;
  rows?: number;
}) {
  const columns = () => props.columns ?? 20;
  const rows = () => props.rows ?? 7;
  const matrixWidth = () => columns() * 11 - 3;
  const matrixHeight = () => rows() * 11 - 3;
  return (
    <Card class="p-3.5 gap-3 flex-col">
      <View class="flex-row items-center justify-between gap-2">
        <Label size={13} weight={600}>{props.title}</Label>
        <Label size={12} mono subtle>{props.summary}</Label>
      </View>
      <View class="flex-row gap-4 items-start flex-wrap">
        <Canvas
          class="shrink-0"
          style={{ width: matrixWidth(), height: matrixHeight() }}
          draw={(ctx) => {
            const cols = columns();
            const rowCount = rows();
            const totalTiles = cols * rowCount;
            const pal = canvasPalette(colorScheme());
            const cap = Math.max(1, props.capacity);
            const tileColors: string[] = [];
            for (const bucket of props.buckets) {
              if (bucket.value <= 0) continue;
              const rawCount = Math.round((bucket.value / cap) * totalTiles);
              const count = Math.max(1, rawCount);
              for (let i = 0; i < count && tileColors.length < totalTiles; i++) {
                tileColors.push(bucket.color);
              }
            }
            const pitch = 11;
            const tileSize = 8;
            for (let i = 0; i < totalTiles; i++) {
              const col = i % cols;
              const row = Math.floor(i / cols);
              const x = col * pitch;
              const y = row * pitch;
              ctx.fillStyle = tileColors[i] ?? pal.elevated;
              ctx.beginPath();
              ctx.roundRect(x, y, tileSize, tileSize, 2);
              ctx.fill();
              if (!tileColors[i]) {
                ctx.strokeStyle = pal.border;
                ctx.lineWidth = 0.75;
                ctx.stroke();
              }
            }
            if (props.thresholdFraction != null && props.thresholdFraction > 0 && props.thresholdFraction < 1) {
              const thresholdRow = Math.max(1, Math.min(rowCount - 1, Math.round(props.thresholdFraction * rowCount)));
              const y = thresholdRow * pitch - 1.5;
              ctx.strokeStyle = pal.warn;
              ctx.lineWidth = 1;
              ctx.setLineDash([3, 3]);
              ctx.beginPath();
              ctx.moveTo(0, y);
              ctx.lineTo(cols * pitch - 3, y);
              ctx.stroke();
              ctx.setLineDash([]);
            }
          }}
        />
        <View class="flex-col gap-1.5 flex-1 min-w-[140px]">
          <Each of={props.buckets} key={bucket => bucket.label}>{bucket => (
            <View class="flex-row items-center justify-between gap-2">
              <View class="flex-row items-center gap-1.5 min-w-0">
                <View class="w-2 h-2 rounded-sm shrink-0" style={{ backgroundColor: bucket().color }} />
                <Label size={11} subtle>{bucket().label}</Label>
              </View>
              <Label size={11} mono>{bucket().formatted}</Label>
            </View>
          )}</Each>
        </View>
      </View>
      <If when={props.footerHint || props.action}>
        <Divider />
        <View class="flex-row items-center justify-between gap-2 flex-wrap">
          <If when={props.footerHint} else={<Spacer />}>
            {hint => (
              <View class="flex-row items-center gap-1.5 min-w-0 flex-1">
                <Icon name="clock" size={12} tone="warn" />
                <Label size={11} subtle>{hint()}</Label>
              </View>
            )}
          </If>
          {props.action}
        </View>
      </If>
    </Card>
  );
}

export function ActionToast(props: {
  toast: ToastMessage | undefined;
  onDismiss: () => void;
}) {
  return (
    <If when={props.toast}>
      {item => (
        <View class="absolute bottom-9 right-3.5 z-50 rounded-xl border border-input/90 bg-popover shadow-2xl px-3.5 py-2.5 flex-row items-center gap-2.5 max-w-[440px]">
          <If when={item().tone === "ok"}>
            <Icon name="check" size={14} tone="ok" />
          </If>
          <If when={item().tone === "danger"}>
            <Icon name="warning" size={14} tone="danger" />
          </If>
          <If when={item().tone === "warn"}>
            <Icon name="warning" size={14} tone="warn" />
          </If>
          <View class="flex-col min-w-0 flex-1 gap-0.5">
            <Label size={12} weight={500}>{item().text}</Label>
            <If when={item().detail}>{detail => <Label size={10} subtle>{detail()}</Label>}</If>
          </View>
          <If when={item().actionLabel && item().onAction}>
            <Tool
              label={item().actionLabel!}
              icon="undo"
              variant="outline"
              size="sm"
              shortcut="⌘Z"
              onClick={() => void item().onAction?.()}
            />
          </If>
          <Tool label="Dismiss notification" icon="close" iconOnly size="sm" onClick={props.onDismiss} />
        </View>
      )}
    </If>
  );
}

export function Empty(props: { title: string; hint?: string; action?: Child; icon?: Glyph; tone?: Tone; framed?: boolean }) {
  return (
    <View
      class="flex-col p-6 gap-2.5 items-start justify-center min-h-[96px]"
      classList={{ "rounded-xl border border-border/90 bg-card shadow-xs": !!props.framed }}
    >
      <View class="flex-row items-center gap-2.5">
        <If when={props.icon}>
          {icon => (
            <View class="w-9 h-9 rounded-xl bg-secondary border border-border/80 items-center justify-center shrink-0">
              <Icon name={icon()} size={17} tone={props.tone ?? "muted"} />
            </View>
          )}
        </If>
        <View class="flex-col gap-0.5">
          <Label size={14} weight={600}>{props.title}</Label>
          <If when={props.hint}><Label subtle lines={3}>{props.hint}</Label></If>
        </View>
      </View>
      {props.action}
    </View>
  );
}

export function KeyValues(props: { fields: readonly DetailField[]; empty?: string }) {
  const ws = useWorkspace();
  const hovered = signal(-1);
  const isHovered = selector(hovered);
  const renderFieldRow = (field: () => DetailField, index: () => number) => {
    const name = computed(() => field().name);
    const value = computed(() => field().value);
    const depth = computed(() => field().depth);
    return (
      <View
        onPointerEnter={() => hovered.set(index())}
        onPointerLeave={() => { if (hovered() === index()) hovered.set(-1); }}
        class="flex-row gap-2 px-2 py-0.5 min-h-[24px] items-start rounded-md hover:bg-accent/50"
      >
        <Text
          class="w-[42%] shrink-0 text-[11px] text-muted-foreground line-clamp-2 text-ellipsis"
          style={depth() ? { paddingLeft: Math.min(depth(), 3) * 6 } : undefined}
        >
          {name()}
        </Text>
        <View class="flex-1 min-w-0">
          <Readable mono size={11}>{value()}</Readable>
        </View>
        <View class="w-12 shrink-0 items-end">
          <If when={isHovered(index())}>
            <View
              role="button"
              focusable
              accessibilityLabel={`Copy ${name()}`}
              onClick={() => void ws.copy(value(), name())}
              class="h-[20px] px-1.5 rounded flex-row items-center gap-1 cursor-pointer bg-secondary border border-border/80 hover:bg-accent"
            >
              <Icon name="copy" size={10} tone="muted" />
              <Text class="text-[10px] font-medium text-foreground">Copy</Text>
            </View>
          </If>
        </View>
      </View>
    );
  };
  return (
    <If when={props.fields.length > 0} else={<Label subtle>{props.empty ?? "No retained details"}</Label>}>
      <If
        when={props.fields.length > 64}
        else={
          <Each of={props.fields} key={(field, index) => `${index}:${field.depth}:${field.name}`}>
            {(field, index) => renderFieldRow(field, index)}
          </Each>
        }
      >
        <List
          physics="clamping"
          style={{ height: 320, minHeight: 0 }}
          items={props.fields}
          key={(field, index) => `${index}:${field.depth}:${field.name}`}
          estimatedItemHeight={24}
          overscan={6}
          renderItem={(field, index) => renderFieldRow(field, index)}
        />
      </If>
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

type DismissableProps = { open: boolean; onClose: () => void; children?: Child; style?: ViewStyle };

export function Dialog(props: DismissableProps & { width?: number; borderless?: boolean }) {
  return (
    <If when={props.open}>
      <Overlay class="absolute inset-0 flex flex-col items-center justify-center bg-black/60" onCancel={props.onClose}>
        <View class="absolute inset-0" onClick={props.onClose} />
        <View
          class="max-w-[94%] rounded-2xl overflow-hidden shadow-2xl"
          classList={{
            "bg-popover border border-input/90 p-4 gap-2.5": !props.borderless,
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
        class="flex flex-col max-h-[380px] rounded-xl border border-input/90 bg-popover shadow-2xl overflow-hidden"
        style={props.width ? [{ width: props.width }, props.style] : props.style}
      >
        {props.children}
      </Overlay>
    </If>
  );
}

export function Menu(props: DismissableProps & { anchor: Point }) {
  const menuSize = signal({ width: 204, height: 180 });
  const clamped = () => {
    const win = windowMetrics();
    const { width, height } = menuSize();
    const maxLeft = Math.max(8, (win.width || 1400) - width - 8);
    const maxTop = Math.max(8, (win.height || 880) - height - 8);
    return {
      left: Math.max(8, Math.min(props.anchor.x, maxLeft)),
      top: Math.max(8, Math.min(props.anchor.y, maxTop)),
    };
  };
  return (
    <If when={props.open}>
      <Overlay
        class="absolute flex flex-col rounded-xl border border-input/90 bg-popover shadow-2xl p-1 min-w-[184px] gap-0.5"
        style={[{ top: clamped().top, left: clamped().left }, props.style]}
        onLayout={rect => {
          if (rect.width > 0 && rect.height > 0) {
            const prev = menuSize();
            if (prev.width !== rect.width || prev.height !== rect.height) {
              menuSize.set({ width: rect.width, height: rect.height });
            }
          }
        }}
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
        group="split"
        hitSlop={3}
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
