import { colorScheme, computed, signal, View } from "impasto";
import { trackReadings, type ProjectedCanvas } from "@app/devtools-core";
import { InteractiveCanvas } from "./InteractiveCanvas";
import { Bar, Label, Spacer, StatusPill, Tool } from "../components/ui";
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
  columns?: 1 | 2;
  overview?: boolean;
  reset?: string;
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
  const zoom = signal<{ reset?: string; window: TimeWindow } | undefined>(undefined);
  const window = () => zoom()?.reset === props.reset ? zoom()?.window : undefined;
  const setWindow = (range: TimeWindow) => zoom.set({ reset: props.reset, window: range });
  const selection = signal<[number, number] | undefined>(undefined);
  let dragStart: number | undefined;
  let dragged = false;
  let dragWindow: TimeWindow | undefined;
  const height = () => props.height ?? 63;
  const twoCol = () => props.columns === 2;
  const useTwoColGrid = () => twoCol() && (containerWidth() === 0 || containerWidth() >= 560);
  const plots = computed(() => width() && props.project ? props.project(width(), height(), window()) : []);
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
        const bounds = (): TimeWindow => [plot()?.minX ?? 0, plot()?.maxX ?? 0];
        const time = (fraction: number, [start, end] = bounds()) => start + fraction * (end - start);
        const readings = computed(() => {
          const hover = cursor();
          const [start, end] = bounds();
          return hover == null || end <= start ? [] : trackReadings(!!props.overview, index(), time(hover), start, end);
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
              {readoutText() || (plot() ? `${plot()!.maxY.toFixed(1)} ${track().unit}` : "—")}
            </Label>
          </View>
          <If when={plot()} else={
            <View class="w-full h-[46px] rounded-lg border border-border/50 bg-muted/35 items-center justify-center">
              <Label size={11} subtle>No activity in this window</Label>
            </View>
          }>
            <InteractiveCanvas label={track().label} height={height()} project={plot} framed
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
          </If>
        </View>;
      }}</Each>
    </View>
  </View>;
}
