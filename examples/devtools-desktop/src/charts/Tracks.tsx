import { colorScheme, computed, signal, View } from "impasto";
import { trackReadings, type ProjectedCanvas } from "@app/devtools-core";
import { InteractiveCanvas } from "./InteractiveCanvas";
import { Bar, Divider, Label, Spacer, StatusPill, Tool } from "../components/ui";
import { panWindow, zoomWindow, type TimeWindow } from "./viewport";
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
  overview?: boolean;
  reset?: string;
  onRange?: (start: number, end: number) => void;
  onClick?: (time: number, track: number) => void;
} & (
  { project: (width: number, height: number, window?: TimeWindow) => ProjectedCanvas[]; projectTrack?: never } |
  { project?: never; projectTrack: (track: number, width: number, height: number, window?: TimeWindow) => ProjectedCanvas | undefined }
)) {
  const width = signal(0);
  const cursor = signal<number | undefined>(undefined);
  const hoveredTrack = signal<number | undefined>(undefined);
  const zoom = signal<{ reset?: string; window: TimeWindow } | undefined>(undefined);
  const window = () => zoom()?.reset === props.reset ? zoom()?.window : undefined;
  const setWindow = (range: TimeWindow) => zoom.set({ reset: props.reset, window: range });
  const selection = signal<[number, number] | undefined>(undefined);
  let dragStart: number | undefined;
  let dragged = false;
  let dragWindow: TimeWindow | undefined;
  const height = () => props.height ?? 63;
  const plots = computed(() => width() && props.project ? props.project(width(), height(), window()) : []);
  return <View class="flex-col w-full">
    <If when={window()}>{range => <Bar>
      <StatusPill label={`Zoomed · ${(range()[0] / 1000).toFixed(2)} – ${(range()[1] / 1000).toFixed(2)} s`} tone="accent" mono />
      <Spacer />
      <Tool label="Fit window" variant="outline" onClick={() => zoom.set(undefined)} />
    </Bar>}</If>
    <Each of={props.tracks}>{(track, index) => {
      const plot = computed(() => {
        if (!props.projectTrack) return plots()[index()];
        const w = width();
        return w > 0 ? props.projectTrack(index(), w, height(), window()) : undefined;
      });
      const bounds = (): TimeWindow => [plot()?.minX ?? 0, plot()?.maxX ?? 0];
      const time = (fraction: number, [start, end] = bounds()) => start + fraction * (end - start);
      const readings = computed(() => {
        const hover = cursor();
        const [start, end] = bounds();
        return hover == null || end <= start ? [] : trackReadings(!!props.overview, index(), time(hover), start, end);
      });
      return <View class="flex-col gap-1.5 mb-2">
        <View class="flex-row items-center gap-2.5">
          <Label weight={600}>{track().label}</Label>
          <Legend entries={track().legend} />
          <Spacer />
          <Label subtle mono size={11}>{plot() ? `${plot()!.maxY.toFixed(1)} ${track().unit}` : "—"}</Label>
        </View>
        <View class="flex-row h-[17px] min-w-0">
          <If when={cursor() != null && readings().length}>
            <Label mono subtle size={10}>{[
              `${(time(cursor() ?? 0) / 1000).toFixed(3)} s`,
              ...readings().map(value =>
                `${track().legend.find(([, color]) => color === value.color)?.[0] ?? "Value"} ${value.value.toFixed(2)} ${track().unit} @ ${(value.atMs / 1000).toFixed(3)} s`),
            ].join("  ·  ")}</Label>
          </If>
        </View>
        <InteractiveCanvas label={track().label} height={height()} project={plot}
          onSize={size => { if (index() === 0) width.set(size.width); }}
          cursor={cursor()}
          cursorLabel={hoveredTrack() === index() && cursor() != null && bounds()[1] > bounds()[0] ? `${(time(cursor() ?? 0) / 1000).toFixed(2)}s` : undefined}
          range={selection()}
          interactive
          onZoom={(scale, point) => { if (plot()) setWindow(zoomWindow(bounds(), scale, point.x / point.width, 50, 600_000)); }}
          onWheel={(dx, dy, size) => { if (plot() && Math.abs(dx) > Math.abs(dy)) setWindow(panWindow(bounds(), dx / size.width)); }}
          onReset={() => zoom.set(undefined)}
          onPress={point => {
            dragged = false;
            if (!plot() || point.width <= 0) {
              dragStart = undefined;
              dragWindow = undefined;
              return;
            }
            dragStart = point.x / point.width;
            dragWindow = bounds();
          }}
          onDrag={point => {
            if (dragStart == null || point.width <= 0) return;
            const end = Math.max(0, Math.min(1, point.x / point.width));
            dragged = true;
            selection.set([Math.min(dragStart, end), Math.max(dragStart, end)]);
          }}
          onDragEnd={() => {
            const range = selection();
            const activeWindow = dragWindow;
            selection.set(undefined); dragStart = undefined; dragWindow = undefined;
            if (range && activeWindow && activeWindow[1] > activeWindow[0] && range[1] - range[0] > 0.004) {
              props.onRange?.(time(range[0], activeWindow), time(range[1], activeWindow));
            }
          }}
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
            if (!dragged && data && point.width > 0) props.onClick?.(data.minX + point.x / point.width * (data.maxX - data.minX), index());
          }}
        />
        <Divider />
      </View>;
    }}</Each>
  </View>;
}
