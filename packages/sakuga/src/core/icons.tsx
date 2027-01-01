import { Canvas, type Child, type Path } from "impasto";
import { Path2D } from "impasto/canvas";

// Module-scope pre-built Path2D icons (never constructed inside Canvas draw).
export const ICON_PATHS: Record<string, { vb: number; path: Path; fill?: boolean }> = {
  check: {
    vb: 20,
    path: new Path2D("M4 10.5L8.2 14.5L16.2 5.5"),
  },
  chevronDown: {
    vb: 16,
    path: new Path2D("M3.5 6L8 10.5L12.5 6"),
  },
  star: {
    vb: 24,
    path: new Path2D(
      "M12 2.4L14.95 8.38L21.55 9.34L16.77 14L17.9 20.58L12 17.48L6.1 20.58L7.23 14L2.45 9.34L9.05 8.38Z",
    ),
    fill: true,
  },
  upload: {
    vb: 24,
    path: new Path2D("M12 16V4M7 9L12 4L17 9M4 17V19C4 20.1 4.9 21 6 21H18C19.1 21 20 20.1 20 19V17"),
  },
  menu: {
    vb: 20,
    path: new Path2D("M3 5H17M3 10H17M3 15H17"),
  },
  search: {
    vb: 20,
    path: new Path2D("M9 3.5A5.5 5.5 0 1 0 9 14.5A5.5 5.5 0 1 0 9 3.5ZM13.5 13.5L17 17"),
  },
  user: {
    vb: 20,
    path: new Path2D("M10 3.8A3.2 3.2 0 1 0 10 10.2A3.2 3.2 0 1 0 10 3.8ZM4.5 17C5.3 14 7.3 12.5 10 12.5C12.7 12.5 14.7 14 15.5 17"),
  },
  copy: {
    vb: 20,
    path: new Path2D("M7 7H15.5V16.5H7ZM4.5 13H3.5V3.5H12V4.5"),
  },
  arrowUp: {
    vb: 20,
    path: new Path2D("M10 15.5V4.5M5.5 9L10 4.5L14.5 9"),
  },
  bolt: {
    vb: 20,
    path: new Path2D("M11.5 2L4.5 11H10L8.5 18L15.5 9H10Z"),
    fill: true,
  },
  grip: {
    vb: 16,
    path: new Path2D("M5 4H6M10 4H11M5 8H6M10 8H11M5 12H6M10 12H11"),
  },
  close: {
    vb: 16,
    path: new Path2D("M4 4L12 12M12 4L4 12"),
  },
  lock: {
    vb: 20,
    path: new Path2D("M5 9H15V17H5ZM7 9V6.5C7 4.8 8.3 3.5 10 3.5C11.7 3.5 13 4.8 13 6.5V9"),
  },
};

export type SakugaIconName = keyof typeof ICON_PATHS;

export interface SakugaIconProps {
  name: SakugaIconName;
  size?: number;
  color?: string;
  fillColor?: string;
  strokeWidth?: number;
  trim?: number;
}

export function SakugaIcon(props: SakugaIconProps): Child {
  const size = () => props.size ?? 18;
  return (
    <Canvas
      deferWhenOffscreen={false}
      pointerEvents="none"
      style={{ width: size(), height: size() }}
      draw={(ctx, s) => {
        const spec = ICON_PATHS[props.name];
        if (!spec) return;
        const scale = Math.min(s.width, s.height) / spec.vb;
        ctx.save();
        ctx.scale(scale, scale);
        ctx.lineCap = "round";
        ctx.lineJoin = "round";
        const path =
          props.trim !== undefined && props.trim < 1
            ? spec.path.trim(0, Math.max(0, props.trim))
            : spec.path;
        if (spec.fill && props.fillColor) {
          ctx.fillStyle = props.fillColor;
          ctx.fill(path);
        }
        ctx.strokeStyle = props.color ?? "#1d1a4a";
        ctx.lineWidth = props.strokeWidth ?? 2.4;
        ctx.stroke(path);
        ctx.restore();
      }}
    />
  );
}
