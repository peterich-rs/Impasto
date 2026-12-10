import {
  Scroll,
  signal,
  split,
  View,
  type Child,
  type Ref,
  type ScrollController,
  type StyleProp,
  type ViewProps,
  type ViewStyle,
} from "impasto";
import { forwardNodeRef } from "./glass";
import { useGlisseTheme } from "./internal/tokens";

export interface ScrollAreaProps extends ViewProps {
  /** Depth of an overlying top bar in px (`8pt` minimum progressive fade when scrolled). */
  bar?: number | string;
  /** Depth of an overlying bottom bar/footer in px (`14pt` edge fade when present). */
  foot?: number | string;
  scrollController?: ScrollController;
  children?: Child;
  ref?: Ref;
  style?: StyleProp<ViewStyle>;
}

function parseLengthPx(value: number | string | undefined): number {
  if (value === undefined) return 0;
  if (typeof value === "number") return Number.isFinite(value) ? Math.max(0, value) : 0;
  const trimmed = value.trim();
  const num = parseFloat(trimmed);
  if (!Number.isFinite(num)) return 0;
  if (trimmed.endsWith("rem")) return Math.max(0, num * 16);
  return Math.max(0, num);
}

const SCROLL_AREA_KEYS = [
  "bar",
  "foot",
  "scrollController",
  "children",
  "style",
  "ref",
  "observeScrollOffset",
] as const;

/**
 * Scrollable container with subtle edge fading (`8pt` top / `14pt` bottom, `components.md §4`)
 * without heavy opaque overlay bars.
 */
export function ScrollArea(props: ScrollAreaProps) {
  const [own, rest] = split(props, [...SCROLL_AREA_KEYS]);
  const { scheme } = useGlisseTheme();
  const scrollY = signal(0);

  const barPx = () => parseLengthPx(own.bar);
  const footPx = () => parseLengthPx(own.foot);
  const scrolledTop = () => scrollY() > 2;

  const topVeil = () =>
    scheme() === "dark"
      ? "linear-gradient(to bottom, rgba(16, 16, 20, 0.56), rgba(16, 16, 20, 0))"
      : "linear-gradient(to bottom, rgba(244, 246, 250, 0.64), rgba(244, 246, 250, 0))";

  const bottomVeil = () =>
    scheme() === "dark"
      ? "linear-gradient(to top, rgba(16, 16, 20, 0.58), rgba(16, 16, 20, 0))"
      : "linear-gradient(to top, rgba(244, 246, 250, 0.64), rgba(244, 246, 250, 0))";

  return (
    <View style={[{ position: "relative", overflow: "hidden" }, own.style]}>
      <Scroll
        axis="vertical"
        scrollController={own.scrollController}
        {...rest}
        ref={(node) => forwardNodeRef(own.ref, node)}
        observeScrollOffset={(x, y) => {
          scrollY.set(y);
          own.observeScrollOffset?.(x, y);
        }}
        style={{ flexGrow: 1, flexShrink: 1, minHeight: 0 }}
      >
        <View
          style={{
            paddingTop: barPx(),
            paddingBottom: footPx(),
          }}
        >
          {own.children}
        </View>
      </Scroll>

      <If when={scrolledTop()}>
        <View
          pointerEvents="none"
          style={{
            position: "absolute",
            top: 0,
            left: 0,
            right: 0,
            height: Math.max(8, barPx() || 10),
            backgroundImage: topVeil(),
          }}
        />
      </If>

      <If when={footPx() > 0}>
        <View
          pointerEvents="none"
          style={{
            position: "absolute",
            bottom: 0,
            left: 0,
            right: 0,
            height: Math.max(14, footPx()),
            backgroundImage: bottomVeil(),
          }}
        />
      </If>
    </View>
  );
}
