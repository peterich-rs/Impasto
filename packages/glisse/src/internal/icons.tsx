import { Canvas, type CanvasRenderingContext2D, type StyleProp, type ViewStyle } from "impasto";

export interface IconProps {
  size?: number;
  color?: string;
  strokeWidth?: number;
  style?: StyleProp<ViewStyle>;
}

function SvgCanvas(props: {
  size?: number;
  style?: StyleProp<ViewStyle>;
  draw: (ctx: CanvasRenderingContext2D, s: number) => void;
}) {
  const s = () => props.size ?? 16;
  return (
    <Canvas
      pointerEvents="none"
      style={[{ width: s(), height: s() }, props.style]}
      draw={(ctx, bounds) => {
        const w = Math.min(bounds.width, bounds.height);
        ctx.clearRect(0, 0, bounds.width, bounds.height);
        props.draw(ctx, w / 16);
      }}
    />
  );
}

/** Checkmark icon (16×16 coordinate box). */
export function CheckIcon(props: IconProps) {
  return (
    <SvgCanvas
      size={props.size}
      style={props.style}
      draw={(ctx, sc) => {
        ctx.strokeStyle = props.color ?? "#ffffff";
        ctx.lineWidth = (props.strokeWidth ?? 2.1) * sc;
        ctx.lineCap = "round";
        ctx.lineJoin = "round";
        ctx.beginPath();
        ctx.moveTo(3.2 * sc, 8.3 * sc);
        ctx.lineTo(6.6 * sc, 11.7 * sc);
        ctx.lineTo(12.8 * sc, 4.4 * sc);
        ctx.stroke();
      }}
    />
  );
}

/** Minus icon (16×16 coordinate box). */
export function MinusIcon(props: IconProps) {
  return (
    <SvgCanvas
      size={props.size}
      style={props.style}
      draw={(ctx, sc) => {
        ctx.strokeStyle = props.color ?? "#ffffff";
        ctx.lineWidth = (props.strokeWidth ?? 1.8) * sc;
        ctx.lineCap = "round";
        ctx.beginPath();
        ctx.moveTo(3.5 * sc, 8 * sc);
        ctx.lineTo(12.5 * sc, 8 * sc);
        ctx.stroke();
      }}
    />
  );
}

/** Plus icon (16×16 coordinate box). */
export function PlusIcon(props: IconProps) {
  return (
    <SvgCanvas
      size={props.size}
      style={props.style}
      draw={(ctx, sc) => {
        ctx.strokeStyle = props.color ?? "#ffffff";
        ctx.lineWidth = (props.strokeWidth ?? 1.8) * sc;
        ctx.lineCap = "round";
        ctx.beginPath();
        ctx.moveTo(3.5 * sc, 8 * sc);
        ctx.lineTo(12.5 * sc, 8 * sc);
        ctx.moveTo(8 * sc, 3.5 * sc);
        ctx.lineTo(8 * sc, 12.5 * sc);
        ctx.stroke();
      }}
    />
  );
}

/** Close cross icon (16×16 coordinate box). */
export function CrossIcon(props: IconProps) {
  return (
    <SvgCanvas
      size={props.size}
      style={props.style}
      draw={(ctx, sc) => {
        ctx.strokeStyle = props.color ?? "#000000";
        ctx.lineWidth = (props.strokeWidth ?? 1.8) * sc;
        ctx.lineCap = "round";
        ctx.beginPath();
        ctx.moveTo(4.2 * sc, 4.2 * sc);
        ctx.lineTo(11.8 * sc, 11.8 * sc);
        ctx.moveTo(11.8 * sc, 4.2 * sc);
        ctx.lineTo(4.2 * sc, 11.8 * sc);
        ctx.stroke();
      }}
    />
  );
}

/** Filled circle with clear cross icon for Input/SearchField clear button. */
export function ClearCircleIcon(props: IconProps & { crossColor?: string }) {
  return (
    <SvgCanvas
      size={props.size ?? 14}
      style={props.style}
      draw={(ctx, sc) => {
        ctx.fillStyle = props.color ?? "rgba(128, 128, 128, 0.55)";
        ctx.beginPath();
        ctx.arc(8 * sc, 8 * sc, 6.5 * sc, 0, Math.PI * 2);
        ctx.fill();
        ctx.strokeStyle = props.crossColor ?? "#ffffff";
        ctx.lineWidth = 1.7 * sc;
        ctx.lineCap = "round";
        ctx.beginPath();
        ctx.moveTo(5.6 * sc, 5.6 * sc);
        ctx.lineTo(10.4 * sc, 10.4 * sc);
        ctx.moveTo(10.4 * sc, 5.6 * sc);
        ctx.lineTo(5.6 * sc, 10.4 * sc);
        ctx.stroke();
      }}
    />
  );
}

/** Magnifying glass search icon (16×16 coordinate box). */
export function SearchIcon(props: IconProps) {
  return (
    <SvgCanvas
      size={props.size ?? 16}
      style={props.style}
      draw={(ctx, sc) => {
        ctx.strokeStyle = props.color ?? "#888888";
        ctx.lineWidth = (props.strokeWidth ?? 1.7) * sc;
        ctx.lineCap = "round";
        ctx.beginPath();
        ctx.arc(7 * sc, 7 * sc, 4.4 * sc, 0, Math.PI * 2);
        ctx.stroke();
        ctx.beginPath();
        ctx.moveTo(10.4 * sc, 10.4 * sc);
        ctx.lineTo(13.6 * sc, 13.6 * sc);
        ctx.stroke();
      }}
    />
  );
}

/** Single downward chevron icon. */
export function ChevronDownIcon(props: IconProps) {
  return (
    <SvgCanvas
      size={props.size ?? 16}
      style={props.style}
      draw={(ctx, sc) => {
        ctx.strokeStyle = props.color ?? "#888888";
        ctx.lineWidth = (props.strokeWidth ?? 1.8) * sc;
        ctx.lineCap = "round";
        ctx.lineJoin = "round";
        ctx.beginPath();
        ctx.moveTo(4.2 * sc, 6.2 * sc);
        ctx.lineTo(8 * sc, 10 * sc);
        ctx.lineTo(11.8 * sc, 6.2 * sc);
        ctx.stroke();
      }}
    />
  );
}

/** Rightward chevron icon for collapsible sidebar groups & submenus. */
export function ChevronRightIcon(props: IconProps) {
  return (
    <SvgCanvas
      size={props.size ?? 14}
      style={props.style}
      draw={(ctx, sc) => {
        ctx.strokeStyle = props.color ?? "#888888";
        ctx.lineWidth = (props.strokeWidth ?? 1.8) * sc;
        ctx.lineCap = "round";
        ctx.lineJoin = "round";
        ctx.beginPath();
        ctx.moveTo(6 * sc, 4 * sc);
        ctx.lineTo(10.2 * sc, 8 * sc);
        ctx.lineTo(6 * sc, 12 * sc);
        ctx.stroke();
      }}
    />
  );
}

/** Double up/down chevron icon for macOS pop-up Select buttons. */
export function ChevronUpDownIcon(props: IconProps) {
  return (
    <SvgCanvas
      size={props.size ?? 16}
      style={props.style}
      draw={(ctx, sc) => {
        ctx.strokeStyle = props.color ?? "#888888";
        ctx.lineWidth = (props.strokeWidth ?? 1.7) * sc;
        ctx.lineCap = "round";
        ctx.lineJoin = "round";
        ctx.beginPath();
        ctx.moveTo(4.8 * sc, 6.2 * sc);
        ctx.lineTo(8 * sc, 3.2 * sc);
        ctx.lineTo(11.2 * sc, 6.2 * sc);
        ctx.moveTo(4.8 * sc, 9.8 * sc);
        ctx.lineTo(8 * sc, 12.8 * sc);
        ctx.lineTo(11.2 * sc, 9.8 * sc);
        ctx.stroke();
      }}
    />
  );
}

/** Three-dot horizontal ellipsis icon for Menu triggers. */
export function EllipsisIcon(props: IconProps) {
  return (
    <SvgCanvas
      size={props.size ?? 18}
      style={props.style}
      draw={(ctx, sc) => {
        ctx.fillStyle = props.color ?? "#000000";
        for (const cx of [3.5, 8, 12.5]) {
          ctx.beginPath();
          ctx.arc(cx * sc, 8 * sc, 1.35 * sc, 0, Math.PI * 2);
          ctx.fill();
        }
      }}
    />
  );
}

/** macOS sidebar toggle icon. */
export function SidebarIcon(props: IconProps) {
  return (
    <SvgCanvas
      size={props.size ?? 18}
      style={props.style}
      draw={(ctx, sc) => {
        ctx.strokeStyle = props.color ?? "#000000";
        ctx.lineWidth = (props.strokeWidth ?? 1.5) * sc;
        ctx.lineJoin = "round";
        ctx.lineCap = "round";
        ctx.beginPath();
        ctx.roundRect(2 * sc, 3 * sc, 12 * sc, 10 * sc, 2 * sc);
        ctx.stroke();
        ctx.beginPath();
        ctx.moveTo(6.2 * sc, 3 * sc);
        ctx.lineTo(6.2 * sc, 13 * sc);
        ctx.moveTo(3.6 * sc, 5.5 * sc);
        ctx.lineTo(4.8 * sc, 5.5 * sc);
        ctx.moveTo(3.6 * sc, 7.6 * sc);
        ctx.lineTo(4.8 * sc, 7.6 * sc);
        ctx.stroke();
      }}
    />
  );
}
