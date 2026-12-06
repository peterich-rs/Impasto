import { addEventListener, getInitialURL, removeEventListener } from "@impasto/linking";
import {
  cleanup,
  computed,
  Input,
  onBack,
  Scroll,
  signal,
  Text,
  untracked,
  View,
  windowMetrics,
  type Child,
} from "impasto";
import { ActionButton, toggleColorScheme, usePalette } from "./components/chrome";
import { CanvasDemo } from "./demos/canvas";
import { CollapsingHeaderDemo } from "./demos/collapsing-header";
import { CounterDemo } from "./demos/counter";
import { GesturesDemo } from "./demos/gestures";
import { ImagesDemo } from "./demos/images";
import { KeyboardDemo } from "./demos/keyboard";
import { ListsDemo } from "./demos/lists";
import { OverlaysDemo } from "./demos/overlays";
import { PhysicsDemo } from "./demos/physics";
import { ShadersDemo } from "./demos/shaders";
import { StylesDemo } from "./demos/styles";
import { TextDemo } from "./demos/text";

export type DemoId =
  | "counter"
  | "keyboard"
  | "styles"
  | "text"
  | "canvas"
  | "shaders"
  | "images"
  | "physics"
  | "gestures"
  | "lists"
  | "overlays"
  | "collapsing-header";

export interface DemoSpec {
  id: DemoId;
  title: string;
  category: "Basics" | "Styling & Text" | "Graphics & Motion" | "Interaction & Layout";
  summary: string;
  render: () => Child;
}

export const DEMOS: readonly DemoSpec[] = [
  {
    id: "counter",
    title: "Counter",
    category: "Basics",
    summary: "Signals, computed derivations, and keyed <Each> history",
    render: () => <CounterDemo />,
  },
  {
    id: "keyboard",
    title: "Keyboard",
    category: "Basics",
    summary: "bindKeymap shortcuts, key events, and <Input> IME hooks",
    render: () => <KeyboardDemo />,
  },
  {
    id: "styles",
    title: "Styles & Tailwind",
    category: "Styling & Text",
    summary: "Borders, gradients, shadows, 2D transforms, filters, and utilities",
    render: () => <StylesDemo />,
  },
  {
    id: "text",
    title: "Text & Selection",
    category: "Styling & Text",
    summary: "Nested links, inline views, clipboard copy, clamp, and bidi",
    render: () => <TextDemo />,
  },
  {
    id: "canvas",
    title: "Canvas & Path2D",
    category: "Graphics & Motion",
    summary: "Dial gauge, area chart, Path2D, SVG VectorAsset, and sketch pad",
    render: () => <CanvasDemo />,
  },
  {
    id: "shaders",
    title: "WGSL Shaders",
    category: "Graphics & Motion",
    summary: "Live GPU ShaderEffect programs with Float32 uniforms",
    render: () => <ShadersDemo />,
  },
  {
    id: "images",
    title: "Images",
    category: "Graphics & Motion",
    summary: "objectFit modes, tintColor, rounded clips, and image cache",
    render: () => <ImagesDemo />,
  },
  {
    id: "physics",
    title: "Physics & Motion",
    category: "Graphics & Motion",
    summary: "Spring presets, corner snapping, and Canvas tether",
    render: () => <PhysicsDemo />,
  },
  {
    id: "gestures",
    title: "Gestures",
    category: "Interaction & Layout",
    summary: "Drag, tap, double-tap, long-press, swipe, hitSlop, and wheel",
    render: () => <GesturesDemo />,
  },
  {
    id: "lists",
    title: "Lists & Scrolling",
    category: "Interaction & Layout",
    summary: "2,000-row virtualized <List>, 1/2 columns, sticky headers, horizontal strip",
    render: () => <ListsDemo />,
  },
  {
    id: "overlays",
    title: "Overlays & Toasts",
    category: "Interaction & Layout",
    summary: "Anchored popovers, top-layer modal dialogs, and undoable toasts",
    render: () => <OverlaysDemo />,
  },
  {
    id: "collapsing-header",
    title: "Collapsing Header",
    category: "Interaction & Layout",
    summary: "Scroll-linked header collapse over sticky-week virtualized rows",
    render: () => <CollapsingHeaderDemo />,
  },
];

const DEMO_IDS = new Set<string>(DEMOS.map((d) => d.id));
const CATEGORIES: readonly DemoSpec["category"][] = [
  "Basics",
  "Styling & Text",
  "Graphics & Motion",
  "Interaction & Layout",
];

export function parseDemoUrl(url: string | null | undefined): DemoId | null {
  if (!url) return null;
  let path = url.trim();
  const schemeIdx = path.indexOf("://");
  if (schemeIdx >= 0) {
    path = path.slice(schemeIdx + 3);
  }
  path = path.replace(/^\/+|\/+$/g, "");
  if (path.startsWith("demo/")) {
    path = path.slice("demo/".length);
  }
  const segment = path.split("/")[0] ?? "";
  return DEMO_IDS.has(segment) ? (segment as DemoId) : null;
}

export function ShowcaseApp(props: { initialDemo?: DemoId }) {
  const palette = usePalette();
  const bootDemo = untracked(() => props.initialDemo ?? parseDemoUrl(getInitialURL()));
  const activeId = signal<DemoId>(bootDemo ?? "counter");
  const narrowDetail = signal<boolean>(bootDemo !== null);
  const filter = signal("");

  const selectDemo = (id: DemoId) => {
    activeId.set(id);
    narrowDetail.set(true);
  };

  const wide = computed(() => windowMetrics().width >= 720);

  cleanup(
    onBack(() => {
      if (!wide() && narrowDetail()) {
        narrowDetail.set(false);
        return true;
      }
      return false;
    }),
  );

  const onUrl = (payload: { url: string }) => {
    const parsed = parseDemoUrl(payload.url);
    if (parsed) selectDemo(parsed);
  };
  addEventListener("url", onUrl);
  cleanup(() => removeEventListener("url", onUrl));

  const visibleDemos = computed(() => {
    const q = filter().trim().toLowerCase();
    if (!q) return DEMOS;
    return DEMOS.filter(
      (d) =>
        d.title.toLowerCase().includes(q) ||
        d.category.toLowerCase().includes(q) ||
        d.summary.toLowerCase().includes(q),
    );
  });

  const activeSpec = computed(
    () => DEMOS.find((d) => d.id === activeId()) ?? DEMOS[0]!,
  );

  const renderSidebar = () => (
    <View
      style={{
        width: wide() ? 256 : undefined,
        flex: wide() ? undefined : 1,
        backgroundColor: palette().surface,
        borderRightWidth: wide() ? 1 : 0,
        borderColor: palette().border,
        padding: 14,
        gap: 12,
      }}
    >
      <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
        <View style={{ gap: 2 }}>
          <Text style={{ fontSize: 16, fontWeight: "700", color: palette().text }}>
            Impasto Showcase
          </Text>
          <Text style={{ fontSize: 11, color: palette().muted }}>12 Core Demos</Text>
        </View>
        <ActionButton
          label={palette().scheme === "dark" ? "Light" : "Dark"}
          onClick={toggleColorScheme}
        />
      </View>

      <Input
        accessibilityLabel="Filter demos"
        value={filter()}
        placeholder="Filter demos..."
        onChange={(v) => filter.set(v)}
        style={{
          paddingHorizontal: 10,
          paddingVertical: 8,
          borderRadius: 8,
          borderWidth: 1,
          borderColor: palette().border,
          backgroundColor: palette().surfaceAlt,
          color: palette().text,
          fontSize: 12,
        }}
      />

      <Scroll style={{ flex: 1 }}>
        <View style={{ gap: 14, paddingBottom: 16 }}>
          <Each of={CATEGORIES}>
            {(cat) => {
              const groupItems = () => visibleDemos().filter((d) => d.category === cat());
              return (
                <If when={groupItems().length > 0}>
                  <View style={{ gap: 4 }}>
                    <Text
                      style={{
                        fontSize: 11,
                        fontWeight: "700",
                        color: palette().muted,
                        paddingHorizontal: 8,
                        paddingVertical: 2,
                      }}
                    >
                      {cat()}
                    </Text>
                    <Each of={groupItems()} key={(item) => item.id}>
                      {(demo) => {
                        const selected = () => activeId() === demo().id && (wide() || narrowDetail());
                        return (
                          <View
                            role="button"
                            focusable
                            accessibilityLabel={demo().title}
                            state={{ selected: selected() }}
                            onClick={() => selectDemo(demo().id)}
                            hoverStyle={{ backgroundColor: palette().surfaceAlt }}
                            style={{
                              paddingHorizontal: 10,
                              paddingVertical: 8,
                              borderRadius: 8,
                              backgroundColor: selected()
                                ? palette().accentSoft
                                : "transparent",
                            }}
                          >
                            <Text
                              style={{
                                fontSize: 13,
                                fontWeight: selected() ? "700" : "500",
                                color: selected() ? palette().accent : palette().text,
                              }}
                            >
                              {demo().title}
                            </Text>
                            <If when={!wide()}>
                              <Text style={{ fontSize: 11, color: palette().muted }}>
                                {demo().summary}
                              </Text>
                            </If>
                          </View>
                        );
                      }}
                    </Each>
                  </View>
                </If>
              );
            }}
          </Each>
        </View>
      </Scroll>
    </View>
  );

  const renderDetail = () => (
    <View style={{ flex: 1, backgroundColor: palette().bg }}>
      <If when={!wide()}>
        <View
          style={{
            flexDirection: "row",
            alignItems: "center",
            justifyContent: "space-between",
            paddingHorizontal: 14,
            paddingVertical: 10,
            borderBottomWidth: 1,
            borderColor: palette().border,
            backgroundColor: palette().surface,
          }}
        >
          <ActionButton label="Back" onClick={() => narrowDetail.set(false)} />
          <Text style={{ fontSize: 14, fontWeight: "700", color: palette().text }}>
            {activeSpec().title}
          </Text>
          <ActionButton
            label={palette().scheme === "dark" ? "Light" : "Dark"}
            onClick={toggleColorScheme}
          />
        </View>
      </If>
      <Scroll style={{ flex: 1 }}>
        <View style={{ padding: 24, maxWidth: 920 }}>
          {activeSpec().render()}
        </View>
      </Scroll>
    </View>
  );

  return (
    <View
      style={{
        flex: 1,
        flexDirection: wide() ? "row" : "column",
        backgroundColor: palette().bg,
      }}
    >
      <If when={wide() || !narrowDetail()}>{renderSidebar()}</If>
      <If when={wide() || narrowDetail()}>{renderDetail()}</If>
    </View>
  );
}
