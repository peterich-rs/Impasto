import { Canvas, type Path, type ViewStyle } from "impasto";
import { Path2D } from "impasto/canvas";
import { Pressable, Role } from "../../ui/index.tsx";
import { loc } from "../../copy.ts";
import { colors } from "./theme.ts";

export type IconName =
  | "back"
  | "star"
  | "starFilled"
  | "pause"
  | "play"
  | "close"
  | "more"
  | "chevronDown"
  | "chevronUp"
  | "search"
  | "plus"
  | "minus"
  | "wallet"
  | "gear"
  | "chart"
  | "arrowUp";

export type IconColor = string | (() => string);

type IconGeometry = {
  stroke?: Path;
  heavyStroke?: Path;
  fill?: Path;
};

const iconCache = new Map<IconName, IconGeometry>();

function buildIcon(name: IconName): IconGeometry {
  switch (name) {
    case "back":
      return { stroke: new Path2D("M14.5 5.5 L8 12 L14.5 18.5") };
    case "chevronDown":
      return { stroke: new Path2D("M6 9.5 L12 15.5 L18 9.5") };
    case "chevronUp":
      return { stroke: new Path2D("M6 14.5 L12 8.5 L18 14.5") };
    case "close":
      return { stroke: new Path2D("M7 7 L17 17 M17 7 L7 17") };
    case "plus":
      return { stroke: new Path2D("M12 6 L12 18 M6 12 L18 12") };
    case "minus":
      return { stroke: new Path2D("M6 12 L18 12") };
    case "arrowUp":
      return { stroke: new Path2D("M12 18.5 L12 6 M6.5 11.5 L12 6 L17.5 11.5") };
    case "chart":
      return { stroke: new Path2D("M4 17 L9 12 L13 15 L20 7.5 M15.5 7.5 L20 7.5 L20 12") };
    case "search": {
      const ring = new Path2D();
      ring.arc(10.5, 10.5, 5.5, 0, Math.PI * 2);
      const handle = new Path2D("M15 15 L19.5 19.5");
      return { stroke: ring, heavyStroke: handle };
    }
    case "more": {
      const dots = new Path2D();
      for (const x of [6, 12, 18]) {
        dots.moveTo(x + 1.8, 12);
        dots.arc(x, 12, 1.8, 0, Math.PI * 2);
      }
      return { fill: dots };
    }
    case "pause": {
      const bars = new Path2D();
      bars.roundRect(7, 5.5, 3.5, 13, 1.5);
      bars.roundRect(13.5, 5.5, 3.5, 13, 1.5);
      return { fill: bars };
    }
    case "play":
      return { fill: new Path2D("M8 5.5 L18.5 12 L8 18.5 Z") };
    case "star":
    case "starFilled": {
      const star = new Path2D();
      for (let point = 0; point < 10; point++) {
        const radius = point % 2 === 0 ? 9 : 4.2;
        const angle = -Math.PI / 2 + (point * Math.PI) / 5;
        const x = 12 + radius * Math.cos(angle);
        const y = 12.4 + radius * Math.sin(angle);
        if (point === 0) star.moveTo(x, y);
        else star.lineTo(x, y);
      }
      star.closePath();
      return name === "starFilled" ? { fill: star } : { stroke: star };
    }
    case "wallet": {
      const body = new Path2D();
      body.roundRect(4, 6, 16, 13, 3);
      body.moveTo(4, 9.5);
      body.lineTo(20, 9.5);
      const clasp = new Path2D();
      clasp.arc(15.5, 14.5, 1.4, 0, Math.PI * 2);
      return { stroke: body, fill: clasp };
    }
    case "gear": {
      const wheel = new Path2D();
      wheel.arc(12, 12, 3.2, 0, Math.PI * 2);
      for (let tooth = 0; tooth < 8; tooth++) {
        const angle = (tooth * Math.PI) / 4;
        wheel.moveTo(12 + 7 * Math.cos(angle), 12 + 7 * Math.sin(angle));
        wheel.lineTo(12 + 9.5 * Math.cos(angle), 12 + 9.5 * Math.sin(angle));
      }
      return { stroke: wheel };
    }
  }
}

function geometryFor(name: IconName): IconGeometry {
  let cached = iconCache.get(name);
  if (!cached) {
    cached = buildIcon(name);
    iconCache.set(name, cached);
  }
  return cached;
}

/**
 * Vector glyph on a 24×24 grid, backed by cached immutable `Path2D` instances
 * so Skia draws icons with zero per-frame path allocation.
 */
export function Icon(props: { name: IconName; size?: number; color?: IconColor }) {
  const side = () => props.size ?? 20;
  const tint = () => (typeof props.color === "function" ? props.color() : (props.color ?? colors.ink));
  return (
    <Canvas
      style={{ width: side(), height: side(), flexShrink: 0 }}
      deferWhenOffscreen={false}
      draw={(ctx, { width }) => {
        const color = tint();
        if (color.length === 0) return;
        const geo = geometryFor(props.name);
        const scale = width / 24;
        ctx.save();
        ctx.scale(scale, scale);
        ctx.strokeStyle = color;
        ctx.fillStyle = color;
        ctx.lineWidth = 2;
        ctx.lineCap = "round";
        ctx.lineJoin = "round";
        if (geo.stroke) ctx.stroke(geo.stroke);
        if (geo.heavyStroke) {
          ctx.lineWidth = 2.4;
          ctx.stroke(geo.heavyStroke);
        }
        if (geo.fill) ctx.fill(geo.fill);
        ctx.restore();
      }}
    />
  );
}

/**
 * Icon-only button. The glyph is `size` tall and defaults to a 44×44 hit area.
 */
export function Glyph(props: {
  name: IconName;
  title: string;
  onClick: () => void;
  size?: number;
  color?: IconColor;
  primary?: boolean;
  style?: ViewStyle;
  /** 32×32 target for inline actions inside dense rows. Default is the 44 accessible minimum. */
  compact?: boolean;
}) {
  const buttonStyle = (): ViewStyle => {
    const target = props.compact ? 32 : 44;
    return {
      width: target,
      height: target,
      minWidth: target,
      minHeight: target,
      padding: 0,
      flexShrink: 0,
      alignItems: "center",
      justifyContent: "center",
      borderRadius: target / 2,
      backgroundColor: props.primary ? colors.lime : colors.raised,
      transitionProperty: "opacity",
      transitionDuration: "120ms",
      ...props.style,
    };
  };
  return (
    <Pressable
      role={Role.Button}
      accessibilityLabel={props.title}
      hoverStyle={{ opacity: 0.88 }}
      activeStyle={{ opacity: 0.72 }}
      focusVisibleStyle={{ outlineWidth: 2, outlineColor: colors.lime, outlineOffset: 1 }}
      onClick={(event) => {
        event.stopPropagation();
        props.onClick();
      }}
      style={buttonStyle()}
    >
      <Icon
        name={props.name}
        size={props.size}
        color={props.color ?? (props.primary ? colors.bg : undefined)}
      />
    </Pressable>
  );
}

/** Back control for pushed pages. */
export function BackButton(props: { onClick: () => void }) {
  return <Glyph title={loc("返回", "Back")} name="back" onClick={props.onClick} />;
}
