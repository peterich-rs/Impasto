import { View, Stack, ErrorBoundary, computed, selector, signal, effect, cleanup, onBack, type Node, Scroll, Text, windowMetrics } from "impasto";
import { debug } from "impasto/debug";
import { Button, Row, useTheme } from "./ui.tsx";
/**
 * Devtools top layer: floating button, error banner, and the panel shell.
 */

import { HighlightLayer } from "./highlight.tsx";
import { bannerError, highlights, store, traceRecording, unseenErrors } from "./store.ts";
import { devtoolPages } from "./registry.ts";
const BUTTON_SIZE = 56;
const BUTTON_MARGIN = 12;
type ButtonSpot = {
  x: number;
  y: number;
};
function viewport(): {
  width: number;
  height: number;
  safeTop: number;
  safeBottom: number;
} {
  let width = 360;
  let height = 640;
  let safeTop = 0;
  let safeBottom = 0;
  try {
    const metrics = windowMetrics();
    if (metrics && metrics.width > 0 && metrics.height > 0) {
      width = metrics.width;
      height = metrics.height;
      safeTop = metrics.safeAreaInsets?.top ?? 0;
      safeBottom = metrics.safeAreaInsets?.bottom ?? 0;
    }
  } catch {
    /* scene without metrics keeps the phone default */
  }
  return {
    width,
    height,
    safeTop,
    safeBottom,
  };
}
function clampSpot(spot: ButtonSpot): ButtonSpot {
  const { width, height, safeTop, safeBottom } = viewport();
  const minY = Math.max(BUTTON_MARGIN, safeTop + BUTTON_MARGIN);
  const maxX = Math.max(BUTTON_MARGIN, width - BUTTON_SIZE - BUTTON_MARGIN);
  const maxY = Math.max(minY, height - BUTTON_SIZE - BUTTON_MARGIN - safeBottom);
  return {
    x: Math.min(Math.max(spot.x, BUTTON_MARGIN), maxX),
    y: Math.min(Math.max(spot.y, minY), maxY),
  };
}

/** Release sticks the button to the nearer vertical edge. */
function snapSpot(spot: ButtonSpot): ButtonSpot {
  const { width } = viewport();
  const center = spot.x + BUTTON_SIZE / 2;
  const x =
    center < width / 2 ? BUTTON_MARGIN : width - BUTTON_SIZE - BUTTON_MARGIN;
  return clampSpot({
    x,
    y: spot.y,
  });
}
function DevtoolsButton(props: { open(): void }) {
  const theme = useTheme();
  const spot = signal<ButtonSpot>(
    clampSpot({
      x: 1e6,
      y: 1e6,
    }),
  );
  const hidden = signal(false);
  return (
    <If when={!hidden()}>
      <Stack
        class="absolute"
        style={{ left: spot().x, top: spot().y }}
      >
        <View
          style={{
            backgroundColor: theme().color.primary,
            borderRadius: BUTTON_SIZE / 2,
            width: BUTTON_SIZE,
            height: BUTTON_SIZE,
            alignItems: "center",
            justifyContent: "center",
          }}
          onClick={() => props.open()}
          recognizers={{
            tap: true,
            drag: "free",
            longPress: true,
          }}
          onDragBy={(dx: number, dy: number) =>
            spot.update((prev) =>
              clampSpot({
                x: prev.x + dx,
                y: prev.y + dy,
              }),
            )
          }
          onDragEnd={() => spot.update((prev) => snapSpot(prev))}
          onLongPress={() => hidden.set(true)}
        >
          <Text
            style={{
              fontSize: 22,
              color: theme().color.onPrimary,
            }}
          >
            ◈
          </Text>
        </View>
        <If when={unseenErrors() > 0}>
          <Stack
            class="absolute"
            style={{ left: BUTTON_SIZE - 18, top: -2 }}
          >
            <View
              style={{
                backgroundColor: theme().color.danger,
                borderRadius: 9,
              }}
            >
              <View
                style={{
                  alignItems: "center",
                  justifyContent: "center",
                  width: 18,
                  height: 18,
                }}
              >
                <Text
                  style={{
                    fontSize: 10,
                    color: "#ffffff",
                  }}
                >
                  {unseenErrors() > 9 ? "9+" : String(unseenErrors())}
                </Text>
              </View>
            </View>
          </Stack>
        </If>
      </Stack>
    </If>
  );
}
function ErrorBanner(props: { open(): void }) {
  const message = signal<string | null>(null);
  const latest = computed(bannerError);
  effect(() => {
    const error = latest();
    message.set(error ? error.message.split("\n")[0] ?? error.message : null);
    if (!error) return;
    const timer = setTimeout(() => message.set(null), 5000);
    cleanup(() => clearTimeout(timer));
  });
  return (
    <If when={message() !== null}>
      <View
        onClick={() => {
          message.set(null);
          props.open();
        }}
      >
        <View
          style={{
            backgroundColor: "#c0392b",
            paddingTop: "env(safe-area-inset-top)",
          }}
        >
          <View
            style={{
              width: "100%",
              flex: 1,
              flexShrink: 1,
              minWidth: 0,
              minHeight: 0,
              alignItems: "center",
              justifyContent: "center",
              height: 36,
            }}
          >
            <Text
              style={{
                fontSize: 12,
                color: "#ffffff",
                numberOfLines: 1,
                textOverflow: "ellipsis",
              }}
            >
              {message()}
            </Text>
          </View>
        </View>
      </View>
    </If>
  );
}
function Panel(props: { close(): void; page: () => string; selectPage(page: string): void }) {
  const theme = useTheme();
  const isActivePage = selector(props.page);
  const current = computed(() => {
    const pages = devtoolPages();
    const page = pages.find(entry => entry.id === props.page()) ?? pages[0];
    return page ? [page] : [];
  });
  cleanup(onBack(() => { props.close(); return true; }));
  return <View class="absolute inset-0 p-4" style={{ backgroundColor: theme().color.scrim, paddingTop: "calc(env(safe-area-inset-top) + 16px)" }}>
    <View class="min-h-0 min-w-0 flex-1 gap-2 rounded-xl p-2" style={{ backgroundColor: theme().color.background }}>
      <Row class="shrink-0 items-start gap-1">
        <Row class="min-w-0 flex-1 flex-wrap gap-1" role="tablist" focusGroup={{ orientation: "horizontal", loop: true }}>
          <Each of={devtoolPages()} key={entry => entry.id}>{entry => {
            const active = () => isActivePage(entry().id);
            return <View class="rounded-md p-1.5" role="tab" focusable accessibilityLabel={entry().title}
              state={{ selected: active() }}
              style={{ backgroundColor: theme().color.surface }} selectedStyle={{ backgroundColor: theme().color.primary }}
              onClick={() => props.selectPage(entry().id)}>
              <Text style={{ fontSize: 11, color: active() ? theme().color.onPrimary : theme().color.text }}>
                {entry().title}
              </Text>
            </View>;
          }}</Each>
        </Row>
        <Button variant="ghost" label="×" accessibilityLabel="关闭调试面板" onClick={props.close} />
      </Row>
      <ErrorBoundary
        fallback={(error, reset) => (
          <View class="min-h-0 flex-1 gap-2 p-2">
            <Text style={{ fontSize: 11, color: theme().color.danger }}>{`页面渲染异常 · ${String(error)}`}</Text>
            <Button size="xs" label="重试" onClick={reset} />
          </View>
        )}
      >
        <Each of={current()} key={entry => entry.id}>{entry =>
          entry().id === "errors" || entry().id === "inspector" || entry().id === "performance"
            ? <View class="min-h-0 flex-1">{entry().render()}</View>
            : <Scroll class="min-h-0 flex-1">{entry().render()}</Scroll>
        }</Each>
      </ErrorBoundary>
    </View>
  </View>;
}

export function DevtoolsLayer(props: { launcher?: boolean } = {}): Node {
  store.attach();
  const page = signal("console");
  const root = Stack({ class: "absolute inset-0", pointerEvents: "box-none", children: <>
    <If when={!traceRecording() && !store.pageOpen()}>
      <ErrorBanner open={() => store.open()} />
    </If>
    <If when={!traceRecording() && props.launcher !== false && !store.pageOpen()}>
      <DevtoolsButton open={() => store.open()} />
    </If>
    <If when={!traceRecording() && store.pageOpen()}>
      <Panel close={() => { store.close(); page.set("console"); }} page={page} selectPage={page.set} />
    </If>
    <If when={!traceRecording()}>
      <HighlightLayer boxes={highlights()} />
    </If>
  </> });
  debug.setDebugOwned(root, true);
  return root;
}
