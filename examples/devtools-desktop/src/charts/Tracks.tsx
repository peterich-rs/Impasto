import { For, Show, createMemo, createSignal } from "solid-js";
import { Column, Row, View } from "@impasto/solid-ui";
import { trackReadings, type ProjectedCanvas } from "@app/devtools-core";
import { InteractiveCanvas } from "./InteractiveCanvas";
import { Bar, Divider, Label, Spacer, Tool } from "../components/ui";
import { panWindow, zoomWindow, type TimeWindow } from "./viewport";
import { useTokens } from "../theme/tokens";

export type Track = { label: string; legend: readonly [string, number][]; unit: string };

export function Legend(props: { entries: readonly [string, number][] }) {
  const c = useTokens();
  return <Row style={{ gap: 12, flexWrap: "wrap" }}>
    <For each={props.entries}>{([label, color]) => <Row style={{ gap: 5, alignItems: "center" }}>
      <View style={{ width: 7, height: 7, borderRadius: 1, flexShrink: 0, backgroundColor: c().buckets[color] }} />
      <Label size={11} subtle>{label}</Label>
    </Row>}</For>
  </Row>;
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
  const [width, setWidth] = createSignal(0);
  const [cursor, setCursor] = createSignal<number>();
  const [zoom, setZoom] = createSignal<{ reset?: string; window: TimeWindow }>();
  const window = () => zoom()?.reset === props.reset ? zoom()?.window : undefined;
  const setWindow = (range: TimeWindow) => setZoom({ reset: props.reset, window: range });
  const [selection, select] = createSignal<[number, number]>();
  let dragStart: number | undefined;
  let dragged = false;
  let dragWindow: TimeWindow | undefined;
  const height = () => props.height ?? 63;
  const plots = createMemo(() => width() && props.project ? props.project(width(), height(), window()) : []);
  return <Column style={{ width: "100%" }}>
    <Show when={window()}>{range => <Bar><Label mono subtle>{`${(range()[0] / 1000).toFixed(2)} – ${(range()[1] / 1000).toFixed(2)} s`}</Label>
      <Tool label="Fit" onClick={() => setZoom(undefined)} /></Bar>}</Show>
    <For each={props.tracks}>{(track, index) => {
      const plot = createMemo(() => {
        if (!props.projectTrack) return plots()[index()];
        const w = width();
        return w > 0 ? props.projectTrack(index(), w, height(), window()) : undefined;
      });
      const bounds = (): TimeWindow => [plot()?.minX ?? 0, plot()?.maxX ?? 0];
      const time = (fraction: number, [start, end] = bounds()) => start + fraction * (end - start);
      const readings = createMemo(() => {
        const hover = cursor();
        const [start, end] = bounds();
        return hover == null || end <= start ? [] : trackReadings(!!props.overview, index(), time(hover), start, end);
      });
      return <Column style={{ gap: 6, marginBottom: 7 }}>
        <Row style={{ alignItems: "center", gap: 9 }}>
          <Label weight={600}>{track.label}</Label>
          <Legend entries={track.legend} />
          <Spacer />
          <Label subtle mono size={11}>{plot() ? `${plot()!.maxY.toFixed(1)} ${track.unit}` : "—"}</Label>
        </Row>
        <Row style={{ height: 17, minWidth: 0 }}>
          <Show when={cursor() != null && readings().length}>
            <Label mono subtle size={10}>{[
              `${(time(cursor() ?? 0) / 1000).toFixed(3)} s`,
              ...readings().map(value =>
                `${track.legend.find(([, color]) => color === value.color)?.[0] ?? "Value"} ${value.value.toFixed(2)} ${track.unit} @ ${(value.atMs / 1000).toFixed(3)} s`),
            ].join("  ·  ")}</Label>
          </Show>
        </Row>
        <InteractiveCanvas label={track.label} height={height()} project={plot}
          onSize={size => { if (index() === 0) setWidth(size.width); }}
          cursor={cursor()} range={selection()}
          interactive
          onZoom={(scale, point) => { if (plot()) setWindow(zoomWindow(bounds(), scale, point.x / point.width, 50, 600_000)); }}
          onWheel={(dx, dy, size) => { if (plot() && Math.abs(dx) > Math.abs(dy)) setWindow(panWindow(bounds(), dx / size.width)); }}
          onReset={() => setZoom(undefined)}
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
            select([Math.min(dragStart, end), Math.max(dragStart, end)]);
          }}
          onDragEnd={() => {
            const range = selection();
            const activeWindow = dragWindow;
            select(undefined); dragStart = undefined; dragWindow = undefined;
            if (range && activeWindow && activeWindow[1] > activeWindow[0] && range[1] - range[0] > 0.004) {
              props.onRange?.(time(range[0], activeWindow), time(range[1], activeWindow));
            }
          }}
          onHover={point => setCursor(Math.max(0, Math.min(1, point.x / Math.max(1, point.width))))}
          onLeave={() => setCursor(undefined)}
          onClick={point => {
            const data = plot();
            if (!dragged && data && point.width > 0) props.onClick?.(data.minX + point.x / point.width * (data.maxX - data.minX), index());
          }}
        />
        <Divider />
      </Column>;
    }}</For>
  </Column>;
}
