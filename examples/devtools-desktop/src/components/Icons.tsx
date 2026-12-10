import { Canvas, Path2D, colorScheme, type Path } from "impasto";
import { toneColor, type Tone } from "../theme/tokens";

type IconSpec = {
  stroke?: string;
  fill?: string;
  strokeWidth?: number;
};

const icons = {
  brand: {
    stroke: "M12 3.5 L20 8 L12 12.5 L4 8 Z M4 12.5 L12 17 L20 12.5 M4 16.5 L12 20.5 L20 16.5",
    strokeWidth: 1.85,
  },
  overview: {
    stroke: "M3 12 H7 L9.8 5.5 L14.2 18.5 L17 12 H21",
  },
  frame: {
    stroke: "M4 6.5 H14 M4 12 H20 M8 17.5 H18",
    strokeWidth: 2,
  },
  view: {
    stroke: "M5 3.5 H19 A1.5 1.5 0 0 1 20.5 5 V19 A1.5 1.5 0 0 1 19 20.5 H5 A1.5 1.5 0 0 1 3.5 19 V5 A1.5 1.5 0 0 1 5 3.5 Z M3.5 9.5 H20.5 M10 9.5 V20.5",
  },
  js: {
    stroke: "M8 7 L3.5 12 L8 17 M16 7 L20.5 12 L16 17 M13.5 5 L10.5 19",
  },
  network: {
    stroke: "M4 8 H19 M15.5 4.5 L19.5 8 L15.5 11.5 M20 16 H5 M8.5 12.5 L4.5 16 L8.5 19.5",
  },
  resources: {
    stroke: "M12 3.5 L20.5 8 L12 12.5 L3.5 8 Z M3.5 12.5 L12 17 L20.5 12.5 M3.5 16.5 L12 21 L20.5 16.5",
  },
  terminal: {
    stroke: "M5 4 H19 A2 2 0 0 1 21 6 V18 A2 2 0 0 1 19 20 H5 A2 2 0 0 1 3 18 V6 A2 2 0 0 1 5 4 Z M7 9.5 L10 12.2 L7 15 M12.5 15 H16.5",
  },
  target: {
    stroke: "M5 4 H19 A2 2 0 0 1 21 6 V15 A2 2 0 0 1 19 17 H5 A2 2 0 0 1 3 15 V6 A2 2 0 0 1 5 4 Z M8 20 H16 M12 17 V20",
  },
  panel: {
    stroke: "M5 4 H19 A2 2 0 0 1 21 6 V18 A2 2 0 0 1 19 20 H5 A2 2 0 0 1 3 18 V6 A2 2 0 0 1 5 4 Z M14.5 4 V20",
  },
  chevron: {
    stroke: "M9 6 L15 12 L9 18",
  },
  chevronDown: {
    stroke: "M6 9 L12 15 L18 9",
  },
  left: {
    stroke: "M15 6 L9 12 L15 18",
  },
  close: {
    stroke: "M6.5 6.5 L17.5 17.5 M17.5 6.5 L6.5 17.5",
  },
  record: {
    fill: "M12 7 A5 5 0 1 0 12 17 A5 5 0 1 0 12 7 Z",
  },
  stop: {
    fill: "M7.5 6 H16.5 A1.5 1.5 0 0 1 18 7.5 V16.5 A1.5 1.5 0 0 1 16.5 18 H7.5 A1.5 1.5 0 0 1 6 16.5 V7.5 A1.5 1.5 0 0 1 7.5 6 Z",
  },
  pause: {
    fill: "M7 5 H10 A0.75 0.75 0 0 1 10.75 5.75 V18.25 A0.75 0.75 0 0 1 10 19 H7 A0.75 0.75 0 0 1 6.25 18.25 V5.75 A0.75 0.75 0 0 1 7 5 Z M14 5 H17 A0.75 0.75 0 0 1 17.75 5.75 V18.25 A0.75 0.75 0 0 1 17 19 H14 A0.75 0.75 0 0 1 13.25 18.25 V5.75 A0.75 0.75 0 0 1 14 5 Z",
  },
  play: {
    fill: "M7 5.2 L18.5 12 L7 18.8 Z",
    stroke: "M7 5.2 L18.5 12 L7 18.8 Z",
    strokeWidth: 1.5,
  },
  search: {
    stroke: "M10.5 4 A6.5 6.5 0 1 0 10.5 17 A6.5 6.5 0 1 0 10.5 4 Z M15.3 15.3 L20.2 20.2",
  },
  open: {
    stroke: "M3.5 7 A2 2 0 0 1 5.5 5 H9.5 L11.5 7.5 H18.5 A2 2 0 0 1 20.5 9.5 V17 A2 2 0 0 1 18.5 19 H5.5 A2 2 0 0 1 3.5 17 Z",
  },
  export: {
    stroke: "M12 4 V14.5 M8 10.5 L12 14.5 L16 10.5 M4.5 15.5 V17.5 A2 2 0 0 0 6.5 19.5 H17.5 A2 2 0 0 0 19.5 17.5 V15.5",
  },
  pick: {
    stroke: "M12 2.5 V6 M12 18 V21.5 M2.5 12 H6 M18 12 H21.5 M12 7 A5 5 0 1 0 12 17 A5 5 0 1 0 12 7 Z",
    fill: "M12 10.6 A1.4 1.4 0 1 0 12 13.4 A1.4 1.4 0 1 0 12 10.6 Z",
  },
  warning: {
    stroke: "M10.6 4.4 L3.2 17.6 A1.6 1.6 0 0 0 4.6 20 H19.4 A1.6 1.6 0 0 0 20.8 17.6 L13.4 4.4 A1.6 1.6 0 0 0 10.6 4.4 Z M12 9.5 V13.5",
    fill: "M12 16.2 A1 1 0 1 0 12 18.2 A1 1 0 1 0 12 16.2 Z",
  },
  refresh: {
    stroke: "M20 11 A8 8 0 0 0 6.3 6.3 L4 8.5 M4 4 V8.5 H8.5 M4 13 A8 8 0 0 0 17.7 17.7 L20 15.5 M20 20 V15.5 H15.5",
  },
  check: {
    stroke: "M5 12.5 L9.5 17 L19 7",
  },
  undo: {
    stroke: "M9 14 L4 9 L9 4 M4 9 H14.5 A5.5 5.5 0 0 1 14.5 20 H11",
  },
  bolt: {
    stroke: "M13 2.5 L4.5 13.5 H11.5 L10.5 21.5 L19.5 10.5 H12.5 Z",
    fill: "M13 2.5 L4.5 13.5 H11.5 L10.5 21.5 L19.5 10.5 H12.5 Z",
    strokeWidth: 1.4,
  },
  filter: {
    stroke: "M3.5 5.5 H20.5 L14 13 V18.5 L10 20.5 V13 Z",
  },
  keyboard: {
    stroke: "M12 3 A9 9 0 1 0 12 21 A9 9 0 1 0 12 3 Z M9.5 9.5 A2.5 2.5 0 1 1 12 12 V13.5",
    fill: "M12 16.3 A1 1 0 1 0 12 18.3 A1 1 0 1 0 12 16.3 Z",
  },
  clock: {
    stroke: "M12 3.5 A8.5 8.5 0 1 0 12 20.5 A8.5 8.5 0 1 0 12 3.5 Z M12 7.5 V12 L15.2 13.8",
  },
  trash: {
    stroke: "M4 6.5 H20 M9.5 6.5 V4.5 A1 1 0 0 1 10.5 3.5 H13.5 A1 1 0 0 1 14.5 4.5 V6.5 M6.5 6.5 L7.5 19 A1.5 1.5 0 0 0 9 20.5 H15 A1.5 1.5 0 0 0 16.5 19 L17.5 6.5 M10 10.5 V16.5 M14 10.5 V16.5",
  },
  arrowRight: {
    stroke: "M5 12 H19 M13.5 6.5 L19 12 L13.5 17.5",
  },
  sun: {
    stroke: "M12 8 A4 4 0 1 0 12 16 A4 4 0 1 0 12 8 Z M12 3 V4.8 M12 19.2 V21 M5.6 5.6 L6.9 6.9 M17.1 17.1 L18.4 18.4 M3 12 H4.8 M19.2 12 H21 M5.6 18.4 L6.9 17.1 M17.1 6.9 L18.4 5.6",
  },
  moon: {
    stroke: "M20.2 14.8 A8.5 8.5 0 0 1 9.2 3.8 A8.5 8.5 0 1 0 20.2 14.8 Z",
  },
  monitor: {
    stroke: "M4 4.5 H20 A1.5 1.5 0 0 1 21.5 6 V15 A1.5 1.5 0 0 1 20 16.5 H4 A1.5 1.5 0 0 1 2.5 15 V6 A1.5 1.5 0 0 1 4 4.5 Z M8 20 H16 M12 16.5 V20",
  },
  layers: {
    stroke: "M12 3.5 L20.5 8 L12 12.5 L3.5 8 Z M3.5 12.5 L12 17 L20.5 12.5 M3.5 16.5 L12 21 L20.5 16.5",
  },
  scan: {
    stroke: "M4 8 V5.5 A1.5 1.5 0 0 1 5.5 4 H8 M16 4 H18.5 A1.5 1.5 0 0 1 20 5.5 V8 M20 16 V18.5 A1.5 1.5 0 0 1 18.5 20 H16 M8 20 H5.5 A1.5 1.5 0 0 1 4 18.5 V16 M7 12 H17",
  },
  copy: {
    stroke: "M9 9 H18 A1.5 1.5 0 0 1 19.5 10.5 V19 A1.5 1.5 0 0 1 18 20.5 H9 A1.5 1.5 0 0 1 7.5 19 V10.5 A1.5 1.5 0 0 1 9 9 Z M5.5 15 H5 A1.5 1.5 0 0 1 3.5 13.5 V5 A1.5 1.5 0 0 1 5 3.5 H13.5 A1.5 1.5 0 0 1 15 5 V5.5",
  },
} satisfies Record<string, IconSpec>;

export type Glyph = keyof typeof icons;
export const GLYPH_NAMES = Object.keys(icons) as Glyph[];

const strokePaths = new Map<Glyph, Path>();
const fillPaths = new Map<Glyph, Path>();

function compiledPath(cache: Map<Glyph, Path>, name: Glyph, data: string): Path {
  let path = cache.get(name);
  if (!path) {
    path = new Path2D(data);
    cache.set(name, path);
  }
  return path;
}

export function Icon(props: { name: Glyph; size?: number; tone?: Tone; color?: string }) {
  const size = () => props.size ?? 16;
  return (
    <Canvas
      class="shrink-0"
      style={{ width: size(), height: size() }}
      draw={(ctx, dimensions) => {
        const spec: IconSpec = icons[props.name];
        const color = props.color ?? toneColor(colorScheme(), props.tone ?? "muted");
        const sw = spec.strokeWidth ?? (size() <= 12 ? 2.1 : size() <= 15 ? 1.85 : 1.75);
        ctx.scale(dimensions.width / 24, dimensions.height / 24);
        if (spec.fill) {
          ctx.fillStyle = color;
          ctx.fill(compiledPath(fillPaths, props.name, spec.fill));
        }
        if (spec.stroke) {
          ctx.strokeStyle = color;
          ctx.lineWidth = sw;
          ctx.lineCap = "round";
          ctx.lineJoin = "round";
          ctx.stroke(compiledPath(strokePaths, props.name, spec.stroke));
        }
      }}
    />
  );
}
