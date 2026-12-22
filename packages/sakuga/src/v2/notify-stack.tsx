import {
  type Child,
  type Node,
  Text,
  View,
  signal,
  type StyleProp,
  type ViewStyle,
} from "impasto";
import {
  SakugaLayerHost,
  type SakugaPad,
  atInLayer,
  createLayerAnchor,
  inkBurst,
  itanoContrail,
  kira,
  later,
  sakugaTokens,
  sfx,
  smokePlume,
  triggerHaptic,
  useSakugaLayers,
  yutaponCubes,
} from "../core/index.ts";

const NOTIFY_STACK_PAD: SakugaPad = { top: 220, right: 240, bottom: 200, left: 260 };

export interface SakugaAlertItem {
  id: number;
  label: string;
}

export interface SakugaNotifyStackProps {
  onClear?: () => void;
  testID?: string;
  style?: StyleProp<ViewStyle>;
}

const SAMPLE_LABELS = [
  "Build #42 deployed",
  "Frame budget 5.2ms",
  "Shader compiled ✓",
  "New PR approved",
];

function cubicPt(
  p0: readonly [number, number],
  p1: readonly [number, number],
  p2: readonly [number, number],
  p3: readonly [number, number],
  u: number,
): [number, number] {
  const m = 1 - u;
  const b0 = m * m * m;
  const b1 = 3 * m * m * u;
  const b2 = 3 * m * u * u;
  const b3 = u * u * u;
  return [
    b0 * p0[0] + b1 * p1[0] + b2 * p2[0] + b3 * p3[0],
    b0 * p0[1] + b1 * p1[1] + b2 * p2[1] + b3 * p3[1],
  ];
}

export function SakugaNotifyStack(props: SakugaNotifyStackProps): Child {
  let nextId = 3;
  const items = signal<readonly SakugaAlertItem[]>([
    { id: 1, label: "Build #41 deployed" },
    { id: 2, label: "SkSL shader verified" },
  ]);
  const stackNode = signal<Node | null>(null);
  const rowNodes = new Map<number, Node>();
  const { back, front } = useSakugaLayers();

  const pushAlert = () => {
    const id = nextId++;
    const label = SAMPLE_LABELS[id % SAMPLE_LABELS.length];
    const target = atInLayer(stackNode(), front, 0.5, 0.22);
    if (target.valid && target.w > 0) {
      const p0: readonly [number, number] = [target.x - 190, target.y - 110];
      const p1: readonly [number, number] = [target.x - 210, target.y + 70];
      const p2: readonly [number, number] = [target.x - 70, target.y - 52];
      const p3: readonly [number, number] = [target.x, target.y];
      itanoContrail((u) => cubicPt(p0, p1, p2, p3, u), {
        width: 16,
        life: 0.54,
        flightFrac: 0.62,
        cardLabel: label,
        flames: true,
        cardW: 224,
        cardH: 40,
        alignEnd: true,
        trailLayer: back,
        layer: front,
        onArrive: () => {
          items.update((list) => [{ id, label }, ...list.slice(0, 3)]);
          triggerHaptic("medium");
        },
      });
      sfx("hyururu", target.x - 122, target.y - 102, {
        size: 96,
        rot: -0.14,
        life: 0.28,
        layer: front,
      });
    } else {
      items.update((list) => [{ id, label }, ...list.slice(0, 3)]);
    }
  };

  const dismissOne = (item: SakugaAlertItem) => {
    const r = atInLayer(rowNodes.get(item.id), front);
    items.update((list) => list.filter((it) => it.id !== item.id));
    if (r.valid && r.w > 0) {
      const endX = r.x + 170;
      const endY = r.y - 78;
      itanoContrail(
        (u) =>
          cubicPt(
            [r.x, r.y],
            [r.x + 95, r.y + 34],
            [r.x + 140, r.y - 38],
            [endX, endY],
            u,
          ),
        {
          width: 14,
          life: 0.44,
          flightFrac: 0.58,
          cardLabel: item.label,
          flames: true,
          alignStart: true,
          trailLayer: back,
          layer: front,
          onArrive: () => {
            smokePlume(endX, endY, { ang: -0.78, startR: 4, len: 58, headR: 22, life: 0.3, layer: front });
            sfx("bon", endX, endY - 40, { size: 88, rot: -0.08, life: 0.3, layer: front });
            triggerHaptic("light");
          },
        },
      );
    }
  };

  const clearAll = () => {
    const current = items();
    if (current.length === 0) return;
    const anchor = createLayerAnchor(front);
    const c = anchor.point(stackNode());
    const rects = current.map((it) => ({ it, r: anchor.point(rowNodes.get(it.id)) }));
    items.set([]);
    props.onClear?.();

    if (c.valid && c.w > 0) {
      sfx("shubaba", c.x + 4, c.y + 88, { size: 108, rot: -0.07, life: 0.26, layer: front });
      rects.forEach(({ it, r }, i) => {
        const sx = r.valid && r.w > 0 ? r.x : c.x;
        const sy = r.valid && r.w > 0 ? r.y : c.y;
        const ex = c.x + (i % 2 === 0 ? -105 : 105);
        const ey = c.y - 84 - i * 18;
        itanoContrail(
          (u) =>
            cubicPt(
              [sx, sy],
              [sx + (i % 2 === 0 ? -90 : 90), sy + 24],
              [ex * 0.4 + sx * 0.6, ey + 28],
              [ex, ey],
              u,
            ),
          {
            width: 15,
            life: 0.48,
            flightFrac: 0.58,
            cardLabel: it.label,
            flames: true,
            alignStart: true,
            trailLayer: back,
            layer: front,
            onArrive: () => {
              smokePlume(ex, ey, { ang: i % 2 === 0 ? -2.3 : -0.8, startR: 4, len: 54, headR: 28, life: 0.3, layer: front });
              if (i === 0) {
                inkBurst(c.x + 4, c.y - 76, {
                  r: 74,
                  spikes: 10,
                  life: 0.28,
                  doubleLayer: true,
                  layer: back,
                });
                yutaponCubes(c.x, c.y - 72, {
                  n: 5,
                  speed: 185,
                  size: 11,
                  life: 0.3,
                  grav: 170,
                  spread: 56,
                  focal: 175,
                  layer: front,
                });
                sfx("bon", c.x + 2, c.y + 62, { size: 132, rot: -0.06, life: 0.28, layer: front });
                triggerHaptic("heavy");
              }
            },
          },
        );
      });
      later(260, () => {
        kira(c.x + 54, c.y - 74, { r: 15, life: 0.82, layer: front });
        kira(c.x - 24, c.y - 44, { r: 9.5, life: 0.7, layer: front });
      });
    }
  };

  return (
    <SakugaLayerHost back={back} front={front} pad={NOTIFY_STACK_PAD} style={props.style}>
      <View style={{ width: 234, gap: 10, alignItems: "center" }} testID={props.testID}>
        <View
          ref={stackNode}
          style={{ width: 234, minHeight: 136, gap: 8, justifyContent: "center" }}
        >
          <If
            when={items().length > 0}
            else={
              <View
                style={{
                  padding: 16,
                  borderWidth: 2.4,
                  borderStyle: "dashed",
                  borderColor: sakugaTokens().dim,
                  borderRadius: 12,
                  alignItems: "center",
                }}
              >
                <Text
                  value="All caught up ✓"
                  style={{ fontSize: 13.5, fontWeight: "800", color: sakugaTokens().dim }}
                />
              </View>
            }
          >
            <Each of={items()} key={(it) => it.id}>
              {(item) => (
                <View
                  ref={(node) => rowNodes.set(item().id, node)}
                  style={{
                    height: 40,
                    paddingLeft: 14,
                    paddingRight: 12,
                    flexDirection: "row",
                    alignItems: "center",
                    justifyContent: "space-between",
                    borderWidth: sakugaTokens().borderWidth,
                    borderStyle: "solid",
                    borderColor: sakugaTokens().ink,
                    borderRadius: 12,
                    backgroundColor: sakugaTokens().card,
                    boxShadow: `4px 5px 0 ${sakugaTokens().soft}`,
                  }}
                >
                  <Text
                    value={item().label}
                    style={{ fontSize: 13, fontWeight: "800", color: sakugaTokens().ink }}
                  />
                  <View
                    role="button"
                    focusable
                    accessibilityLabel={`Dismiss ${item().label}`}
                    onClick={() => dismissOne(item())}
                    style={{ padding: 4, cursor: "pointer" }}
                  >
                    <Text
                      value="×"
                      style={{ fontSize: 15, fontWeight: "900", color: sakugaTokens().dim }}
                    />
                  </View>
                </View>
              )}
            </Each>
          </If>
        </View>

        <View style={{ flexDirection: "row", gap: 8 }}>
          <View
            role="button"
            focusable
            onClick={pushAlert}
            style={{
              paddingTop: 5,
              paddingBottom: 5,
              paddingLeft: 12,
              paddingRight: 12,
              borderWidth: 2,
              borderStyle: "solid",
              borderColor: sakugaTokens().ink,
              borderRadius: 9,
              backgroundColor: sakugaTokens().card,
              cursor: "pointer",
            }}
          >
            <Text value="+ Incoming" style={{ fontSize: 12, fontWeight: "700", color: sakugaTokens().ink }} />
          </View>
          <View
            role="button"
            focusable
            onClick={clearAll}
            style={{
              paddingTop: 5,
              paddingBottom: 5,
              paddingLeft: 12,
              paddingRight: 12,
              borderWidth: 2,
              borderStyle: "solid",
              borderColor: sakugaTokens().acc,
              borderRadius: 9,
              backgroundColor: sakugaTokens().card,
              cursor: "pointer",
            }}
          >
            <Text value="Clear All 💥" style={{ fontSize: 12, fontWeight: "800", color: sakugaTokens().acc }} />
          </View>
        </View>
      </View>
    </SakugaLayerHost>
  );
}
