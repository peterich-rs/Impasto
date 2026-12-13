import { colorScheme, computed, selector, signal, View } from "impasto";
import { trackReadings, type ProjectedCanvas } from "@app/devtools-core";
import { InteractiveCanvas } from "./InteractiveCanvas";
import { Bar, Label, Spacer, StatusPill, Tool } from "../components/ui";
import { panWindow, sameWindow, zoomWindow, type TimeWindow } from "./viewport";
import { canvasPalette } from "../theme/tokens";

export type Track = { label: string; legend: readonly [string, number][]; unit: string };

export function Legend(props: { entries: readonly [string, number][] }) {
  return <View class="flex-row gap-3 flex-wrap">
    <Each of={props.entries}>{(item) => <View class="flex-row gap-1.5 items-center">
      <View class="w-2 h-2 rounded-sm shrink-0" style={{ backgroundColor: canvasPalette(colorScheme()).buckets[item()[1]] }} />
      <Label size={11} subtle>{item()[0]}</Label>
    </View>}</Each>
  </View>;
}

export function Tracks(props: {
  tracks: readonly Track[];
  height?: number;
  columns?: 1 | 2;
  overview?: boolean;
  reset?: string;
  domain?: TimeWindow;
  live?: boolean;
  defaultSpan?: number;
  onRange?: (start: number, end: number) => void;
  onClick?: (time: number, track: number) => void;
} & (
  { project: (width: number, height: number, window?: TimeWindow) => ProjectedCanvas[]; projectTrack?: never } |
  { project?: never; projectTrack: (track: number, width: number, height: number, window?: TimeWindow) => ProjectedCanvas | undefined }
)) {
  const width = signal(0);
  const containerWidth = signal(0);
  const cursor = signal<number | undefined>(undefined);
  const hoveredTrack = signal<number | undefined>(undefined);
  const isHoveredTrack = selector(hoveredTrack);
  const zoom = signal<{ reset?: string; window: TimeWindow } | undefined>(undefined);
  const fullBounds = signal<{ reset?: string; window: TimeWindow } | undefined>(undefined);
  const window = () => zoom()?.reset === props.reset ? zoom()?.window : undefined;
  const setWindow = (range: TimeWindow) => zoom.set({ reset: props.reset, window: range });
  const sharedBrush = signal<[number, number] | undefined>(undefined);
  const height = () => props.height ?? 72;
  const twoCol = () => props.columns === 2;
  const useTwoColGrid = () => twoCol() && (containerWidth() === 0 || containerWidth() >= 560);
  const plots = computed(() => width() && props.project ? props.project(width(), height(), window()) : []);
  const limits = (): TimeWindow | undefined => {
    if (props.domain && props.domain[1] > props.domain[0]) return props.domain;
    const saved = fullBounds();
    return saved && saved.reset === props.reset && saved.window[1] > saved.window[0] ? saved.window : undefined;
  };
  const rememberUnzoomed = (minX: number, maxX: number) => {
    if (window() || maxX <= minX) return;
    const prev = fullBounds();
    if (prev && prev.reset === props.reset && sameWindow(prev.window, [minX, maxX])) return;
    fullBounds.set({ reset: props.reset, window: [minX, maxX] });
  };
  const shouldResumeLive = (next: TimeWindow, lim?: TimeWindow) => {
    if (!props.live || !lim || !props.defaultSpan) return false;
    const span = next[1] - next[0];
    return next[1] >= lim[1] - 1 && Math.abs(span - props.defaultSpan) <= Math.max(1, props.defaultSpan * 0.01);
  };
  return <View class="flex-col w-full gap-3" onLayout={rect => {
    if (rect.width > 0 && rect.width !== containerWidth()) containerWidth.set(rect.width);
  }}>
    <If when={window()}>{range => <Bar>
      <StatusPill label={`Zoomed · ${(range()[0] / 1000).toFixed(2)} – ${(range()[1] / 1000).toFixed(2)} s`} tone="accent" mono />
      <Spacer />
      <Tool label="Fit window" variant="outline" size="sm" onClick={() => zoom.set(undefined)} />
    </Bar>}</If>
    <View class={useTwoColGrid() ? "grid grid-cols-2 gap-3.5 w-full" : "flex-col w-full gap-3.5"}>
      <Each of={props.tracks}>{(track, index) => {
        const cellWidth = signal(0);
        const plot = computed(() => {
          if (!props.projectTrack) return plots()[index()];
          const w = cellWidth() || width();
          return w > 0 ? props.projectTrack(index(), w, height(), window()) : undefined;
        });
        const bounds = (): TimeWindow => {
          const active = window();
          if (active && active[1] > active[0]) return active;
          const p = plot();
          if (p && p.maxX > p.minX) return [p.minX, p.maxX];
          return limits() ?? [0, 0];
        };
        const time = (fraction: number, [start, end] = bounds()) => start + fraction * (end - start);
        const readings = computed(() => {
          const hover = cursor();
          const [start, end] = bounds();
          return hover == null || end <= start ? [] : trackReadings(!!props.overview, index(), time(hover), start, end);
        });
        const peakText = computed(() => {
          const p = plot();
          return p ? `${p.maxY.toFixed(1)} ${track().unit}` : "—";
        });
        const readoutText = computed(() => {
          if (cursor() == null || !readings().length) return "";
          return [
            `${(time(cursor() ?? 0) / 1000).toFixed(3)}s`,
            ...readings().map(value =>
              `${track().legend.find(([, color]) => color === value.color)?.[0] ?? "Value"} ${value.value.toFixed(2)}${track().unit ? ` ${track().unit}` : ""}`),
          ].join(" · ");
        });
        return <View
          class="flex-col gap-1.5 min-w-0"
          onLayout={rect => {
            if (rect.width > 0) {
              if (rect.width !== cellWidth()) cellWidth.set(rect.width);
              if (index() === 0 && rect.width !== width()) width.set(rect.width);
            }
          }}
        >
          <View class="flex-row items-center gap-2 min-w-0">
            <Label size={12} weight={600}>{track().label}</Label>
            <Legend entries={track().legend} />
            <Spacer />
            <Label subtle mono size={10}>
              {readoutText() || peakText()}
            </Label>
          </View>
          <InteractiveCanvas
            label={track().label}
            height={height()}
            project={plot}
            framed
            inertia
            emptyMessage="No activity in this window"
            cursor={cursor()}
            cursorLabel={isHoveredTrack(index()) && cursor() != null && bounds()[1] > bounds()[0] ? `${(time(cursor() ?? 0) / 1000).toFixed(2)}s` : undefined}
            range={sharedBrush()}
            interactive={bounds()[1] > bounds()[0]}
            onViewport={(minX, maxX) => rememberUnzoomed(minX, maxX)}
            onZoom={(scale, point) => {
              const current = bounds();
              if (current[1] <= current[0]) return;
              const lim = limits();
              const next = zoomWindow(current, scale, point.x / Math.max(1, point.width), 50, 600_000, lim);
              if (sameWindow(current, next)) return;
              if (shouldResumeLive(next, lim)) {
                zoom.set(undefined);
              } else {
                setWindow(next);
              }
            }}
            onPan={(dx, _dy, size) => {
              const current = bounds();
              if (current[1] <= current[0] || size.width <= 0) return false;
              const lim = limits();
              const next = panWindow(current, -dx / size.width, lim);
              if (sameWindow(current, next)) return false;
              if (shouldResumeLive(next, lim)) {
                zoom.set(undefined);
                return false;
              }
              setWindow(next);
              return true;
            }}
            onBrush={(startFrac, endFrac, done) => {
              if (!done) {
                sharedBrush.set([startFrac, endFrac]);
                return;
              }
              sharedBrush.set(undefined);
              const [start, end] = bounds();
              if (end > start) {
                props.onRange?.(time(startFrac, [start, end]), time(endFrac, [start, end]));
              }
            }}
            onReset={() => zoom.set(undefined)}
            onHover={point => {
              hoveredTrack.set(index());
              cursor.set(Math.max(0, Math.min(1, point.x / Math.max(1, point.width))));
            }}
            onLeave={() => {
              hoveredTrack.set(undefined);
              cursor.set(undefined);
            }}
            onClick={point => {
              const data = plot();
              if (data && point.width > 0) props.onClick?.(data.minX + point.x / point.width * (data.maxX - data.minX), index());
            }}
          />
        </View>;
      }}</Each>
    </View>
  </View>;
}
