import { computed, selector, type Ref, type Child, type ViewStyle, type TextStyle, Text, View } from "impasto";
import { Button, Column, Row, useTheme, Tabs } from "../../ui/index.tsx";
import { loc } from "../../copy.ts";
import { marketRunning, toggleMarket } from "../../state/quotes-provider.tsx";
import { colors, tone } from "./theme.ts";
import { Glyph } from "./icons.tsx";

export { change, clock, code, colors, compact, filling, sectorLabel, sign, tone } from "./theme.ts";
export { BackButton, Glyph, Icon, type IconName } from "./icons.tsx";

export function Label(props: {
  ref?: Ref;
  children?: Child;
  color?: string;
  size?: number;
  weight?: number;
  style?: TextStyle;
}) {
  return (
    <Text
      ref={props.ref}
      style={[
        {
          color: props.color ?? colors.ink,
          fontSize: props.size ?? 13,
          fontWeight: props.weight ?? 400,
          numberOfLines: 1,
          textOverflow: "ellipsis",
          minWidth: 0,
        },
        props.style,
      ]}
    >
      {props.children}
    </Text>
  );
}

export function Rule(props: { vertical?: boolean }) {
  return (
    <View
      class="shrink-0"
      style={[{ backgroundColor: colors.line }, props.vertical ? { width: 1 } : { height: 1 }]}
    />
  );
}

export function Section(props: {
  children?: Child;
  title?: string;
  note?: string;
  action?: Child;
  style?: ViewStyle;
}) {
  return (
    <Column style={[{ gap: 12, padding: 16, minWidth: 0 }, props.style]}>
      {() =>
        props.title ? (
          <Row style={{ gap: 8, alignItems: "center", justifyContent: "space-between" }}>
            <Label size={15} weight={600} style={{ flex: 1 }}>
              {props.title}
            </Label>
            {props.action ?? <Label color={colors.faint} size={11}>{props.note ?? ""}</Label>}
          </Row>
        ) : undefined
      }
      {props.children}
    </Column>
  );
}

export function Action(props: {
  label?: string;
  icon?: Child;
  title?: string;
  primary?: boolean;
  onClick: () => void;
  style?: ViewStyle;
}) {
  return (
    <Button
      label={props.label ?? ""}
      accessibilityLabel={props.title ?? props.label}
      icon={props.icon}
      iconOnly={props.label === undefined}
      onClick={props.onClick}
      variant={props.primary ? "primary" : "secondary"}
      style={[
        {
          minHeight: 36,
          minWidth: 36,
          paddingLeft: 12,
          paddingRight: 12,
          paddingTop: 0,
          paddingBottom: 0,
          gap: 6,
          borderRadius: 9,
          borderCurve: "continuous",
          backgroundColor: props.primary ? colors.lime : colors.raised,
        },
        props.style,
      ]}
      labelProps={{
        style: {
          fontSize: 13,
          fontWeight: 600,
          color: props.primary ? colors.bg : colors.ink,
        },
      }}
    />
  );
}

export function ClockButton() {
  return (
    <Glyph
      name={marketRunning() ? "pause" : "play"}
      title={marketRunning() ? loc("暂停行情", "Pause market") : loc("恢复行情", "Resume market")}
      primary={!marketRunning()}
      onClick={toggleMarket}
      style={{ width: 36, height: 36, minWidth: 36, minHeight: 36, borderRadius: 18 }}
    />
  );
}

export function Segments<T extends string | number>(props: {
  options: readonly T[];
  selected: T;
  label: (item: T) => string;
  count?: (item: T) => number | undefined;
  onSelect: (item: T) => void;
}) {
  const isSelected = selector(() => props.selected);
  return (
    <Tabs.Root
      value={String(props.selected)}
      onValueChange={(value) => {
        const item = props.options.find((option) => String(option) === value);
        if (item !== undefined) props.onSelect(item);
      }}
    >
      <Tabs.List
        style={{
          flexDirection: "row",
          gap: 2,
          padding: 2,
          borderRadius: 10,
          borderCurve: "continuous",
          borderWidth: 1,
          borderColor: colors.line,
          alignSelf: "start",
          maxWidth: "100%",
          backgroundColor: colors.surface,
        }}
      >
        <Each of={props.options}>
          {(item) => {
            const count = () => props.count?.(item());
            const active = () => isSelected(item());
            return (
              <Tabs.Trigger
                value={String(item())}
                hoverStyle={{ backgroundColor: `${colors.raised}88` }}
                style={{
                  flexDirection: "row",
                  gap: 4,
                  alignItems: "center",
                  justifyContent: "center",
                  minHeight: 26,
                  paddingLeft: 9,
                  paddingRight: 9,
                  borderRadius: 7,
                  borderCurve: "continuous",
                  backgroundColor: active() ? colors.raised : "transparent",
                  transitionProperty: "background-color",
                  transitionDuration: "140ms",
                }}
              >
                <Label
                  size={12}
                  weight={active() ? 600 : 400}
                  color={active() ? colors.ink : colors.dim}
                >
                  {props.label(item())}
                </Label>
                <If when={count() !== undefined}>
                  <Label size={10} color={colors.faint}>
                    {count()}
                  </Label>
                </If>
              </Tabs.Trigger>
            );
          }}
        </Each>
      </Tabs.List>
    </Tabs.Root>
  );
}

export function useLegendNumberStyle(): () => TextStyle {
  const theme = useTheme();
  return computed(() => ({
    width: Math.ceil(56 * theme().textScale),
    height: Math.ceil(16 * theme().textScale),
    textAlign: "left",
  }));
}

export function Legend(props: {
  color: string;
  label: string;
  value: string;
  valueStyle?: TextStyle;
}) {
  const theme = useTheme();
  const swatch = computed(() => {
    const size = 8 * theme().textScale;
    return { width: size, height: size, borderRadius: size / 4 };
  });
  return (
    <Row style={{ gap: 5, alignItems: "baseline" }}>
      <View style={{ ...swatch(), backgroundColor: props.color }} />
      <Label size={11} color={colors.dim}>
        {props.label}
      </Label>
      <Text
        style={[
          { fontSize: 11, color: colors.ink, numberOfLines: 1, textOverflow: "ellipsis" },
          props.valueStyle,
        ]}
        value={props.value}
      />
    </Row>
  );
}

/** Reserves the width of a signed, grouped six-digit price at the current text scale. */
export function priceSlotWidth(size: number, scale: number): number {
  return Math.ceil(10 * size * scale * 0.61);
}

/**
 * Price in a tone-colored continuous-squircle badge. Width is clamped so digits
 * ticking in and out never relayout the row.
 */
export function PriceTag(props: { value: string; change: number; size?: number; width?: number }) {
  const theme = useTheme();
  const size = () => props.size ?? 15;
  return (
    <View
      style={{
        width: props.width ?? priceSlotWidth(size(), theme().textScale) + 16,
        maxWidth: "42%",
        minHeight: Math.ceil(size() * theme().textScale * 1.2 + 8),
        paddingLeft: 8,
        paddingRight: 8,
        borderRadius: 7,
        borderCurve: "continuous",
        justifyContent: "center",
        backgroundColor: tone(props.change),
      }}
    >
      <Label
        size={size()}
        weight={600}
        color={colors.bg}
        style={{ fontFamily: "Monospace", textAlign: "right" }}
      >
        {props.value}
      </Label>
    </View>
  );
}
