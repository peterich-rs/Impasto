import {
  type Child,
  type DerivedMotionValue,
  type Node,
  Text,
  View,
  add,
  bindMotion,
  cleanup,
  effect,
  multiply,
  signal,
  subtract,
  untracked,
  type StyleProp,
  type ViewStyle,
} from "impasto";
import {
  P,
  SakugaIcon,
  SakugaLayerHost,
  type SakugaNativeSpring,
  type SakugaPad,
  atInLayer,
  clamp,
  createLayerAnchor,
  createSakugaSpring,
  kira,
  later,
  mechaExhaust,
  puff,
  sakugaTokens,
  sfx,
  triggerHaptic,
  useSakugaLayers,
  skShadow,
  windRibbon,
  yutaponCubes,
} from "../core/index.ts";

const SORTABLE_PAD: SakugaPad = { top: 190, right: 210, bottom: 220, left: 210 };

export interface SakugaSortableItem {
  id: string;
  label: string;
}

export interface SakugaSortableProps {
  items?: readonly SakugaSortableItem[];
  onReorder?: (items: readonly SakugaSortableItem[]) => void;
  testID?: string;
  style?: StyleProp<ViewStyle>;
}

const DEFAULT_ITEMS: readonly SakugaSortableItem[] = [
  { id: "s1", label: "Key Animation" },
  { id: "s2", label: "In-Betweening" },
  { id: "s3", label: "Compositing" },
];

const ROW_STRIDE = 52;
const DEG_TO_RAD = Math.PI / 180;

interface RowMotion {
  y: SakugaNativeSpring;
  rot: SakugaNativeSpring;
  sy: SakugaNativeSpring;
  liftScale: SakugaNativeSpring;
  rotRad: DerivedMotionValue;
  scaleX: DerivedMotionValue;
  scaleY: DerivedMotionValue;
}

export function SakugaSortable(props: SakugaSortableProps): Child {
  const list = signal<readonly SakugaSortableItem[]>(untracked(() => props.items ?? DEFAULT_ITEMS));
  const draggingId = signal<string | null>(null);

  effect(() => {
    if (props.items !== undefined) {
      list.set(props.items);
    }
  });
  const targetSlot = signal<number | null>(null);
  const { back, front } = useSakugaLayers();

  const rowNodes = new Map<string, Node>();
  const rowMotions = new Map<string, RowMotion>();

  let startY = 0;
  let originIdx = -1;

  const ensureRow = (id: string): RowMotion => {
    let m = rowMotions.get(id);
    if (!m) {
      const y = createSakugaSpring(0, 420, 22);
      const rot = createSakugaSpring(0, 360, 17);
      const sy = createSakugaSpring(1, 500, 16);
      const liftScale = createSakugaSpring(1, 500, 24);
      const rotRad = multiply(rot.value, DEG_TO_RAD);
      const delta = subtract(1, sy.value);
      const spread = multiply(delta, 0.16);
      const sxBase = add(1, spread);
      const scaleX = multiply(sxBase, liftScale.value);
      const scaleY = multiply(sy.value, liftScale.value);
      cleanup(() => {
        scaleY.dispose();
        scaleX.dispose();
        sxBase.dispose();
        spread.dispose();
        delta.dispose();
        rotRad.dispose();
        rowMotions.delete(id);
      });
      m = { y, rot, sy, liftScale, rotRad, scaleX, scaleY };
      rowMotions.set(id, m);
    }
    return m;
  };

  const commitMove = (fromIdx: number, toIdx: number) => {
    const cur = [...list()];
    if (fromIdx < 0 || toIdx < 0 || fromIdx >= cur.length || toIdx >= cur.length) return;
    const [moved] = cur.splice(fromIdx, 1);
    cur.splice(toIdx, 0, moved);
    list.set(cur);
    props.onReorder?.(cur);

    const movedState = ensureRow(moved.id);
    movedState.sy.to(1, { from: 0.78 });
    movedState.rot.to(0);

    later(20, () => {
      const anchor = createLayerAnchor(front);
      const rl = anchor.point(rowNodes.get(moved.id));
      const firstR = anchor.point(rowNodes.get(cur[0].id));
      const lastR = anchor.point(rowNodes.get(cur[cur.length - 1].id));
      if (rl.valid && rl.w > 0) {
        mechaExhaust(rl.x, rl.y, rl.w * 0.5, { life: 0.3, layer: back });
        if (firstR.valid) {
          yutaponCubes(rl.x, firstR.y - 34, {
            n: 2,
            speed: 125,
            size: 10.5,
            life: 0.29,
            grav: 150,
            spread: 56,
            dir: -1.57,
            arc: 1.4,
            layer: front,
          });
          sfx("gachan", rl.x + 2, firstR.y - 54, { size: 138, rot: -0.07, life: 0.28, layer: front });
        }
        if (lastR.valid) {
          yutaponCubes(rl.x, lastR.y + 38, {
            n: 3,
            speed: 125,
            size: 10.5,
            life: 0.29,
            grav: 160,
            spread: 56,
            dir: 1.57,
            arc: 1.4,
            layer: front,
          });
        }
        later(260, () => {
          kira(rl.x + rl.w * 0.5 + 10, rl.y - 16, { r: 17, life: 0.85, layer: front });
          kira(rl.x - rl.w * 0.5 - 10, rl.y + 18, { r: 13, life: 0.78, layer: front });
        });
      }
      triggerHaptic("heavy");
    });
  };

  const liftRow = (item: SakugaSortableItem, idx: number, sceneY: number) => {
    draggingId.set(item.id);
    targetSlot.set(idx);
    originIdx = idx;
    startY = sceneY;
    const m = ensureRow(item.id);
    m.y.snap(0);
    m.liftScale.snap(1.04);
    m.rot.to(-2.2);
    const ra = atInLayer(rowNodes.get(item.id), front);
    if (ra.valid && ra.w > 0) {
      puff(ra.x - ra.w * 0.44, ra.y - 16, { size: 8.5, n: 3, vx: -16, vy: -12, life: 0.18, layer: back });
      puff(ra.x + ra.w * 0.46, ra.y + 12, { size: 7.5, n: 3, vx: 14, vy: -6, life: 0.18, layer: back });
      sfx("fuwa", ra.x + 8, ra.y - 48, { size: 78, rot: -0.08, life: 0.18, col: P.shade, layer: front });
    }
    triggerHaptic("light");
  };

  const updateDrag = (sceneY: number) => {
    const activeId = draggingId();
    if (!activeId) return;
    const dy = sceneY - startY;
    ensureRow(activeId).y.snap(dy);
    const cur = list();
    const nextSlot = clamp(Math.round(originIdx + dy / ROW_STRIDE), 0, cur.length - 1);
    const prevSlot = targetSlot() ?? originIdx;
    if (nextSlot !== prevSlot) {
      targetSlot.set(nextSlot);
      const crossed = cur[nextSlot];
      if (crossed && crossed.id !== activeId) {
        const dir = nextSlot > prevSlot ? 1 : -1;
        const rb = atInLayer(rowNodes.get(crossed.id), front);
        if (rb.valid && rb.w > 0) {
          windRibbon(rb.x - rb.w * 0.42, rb.y + 12, {
            len: 110,
            ang: dir > 0 ? 2.65 : -2.65,
            curl: -0.7 * dir,
            thick: 8,
            life: 0.18,
            layer: front,
          });
          windRibbon(rb.x + rb.w * 0.36, rb.y - 10, {
            len: 102,
            ang: dir > 0 ? 0.45 : -0.45,
            curl: 0.8 * dir,
            thick: 8,
            life: 0.18,
            layer: front,
          });
        }
        triggerHaptic("light");
      }
    }
  };

  const dropRow = () => {
    const activeId = draggingId();
    if (!activeId) return;
    const finalSlot = targetSlot() ?? originIdx;
    draggingId.set(null);
    targetSlot.set(null);
    const m = ensureRow(activeId);
    m.liftScale.snap(1);
    m.y.snap(0);
    if (finalSlot !== originIdx) {
      commitMove(originIdx, finalSlot);
    } else {
      m.rot.to(0);
    }
  };

  return (
    <SakugaLayerHost back={back} front={front} pad={SORTABLE_PAD} style={props.style}>
      <View style={{ width: 224, gap: 8 }} testID={props.testID}>
        <Each of={list()} key={(it) => it.id}>
          {(item, idx) => {
            const id = item().id;
            const m = ensureRow(id);
            const isDragged = () => draggingId() === id;
            const isTarget = () =>
              draggingId() !== null && !isDragged() && targetSlot() === idx();
            return (
              <View
                ref={(node) => {
                  rowNodes.set(id, node);
                  bindMotion(node, {
                    translateY: m.y.value,
                    rotate: m.rotRad,
                    scaleX: m.scaleX,
                    scaleY: m.scaleY,
                  });
                }}
                focusable
                dragClaim="free"
                recognizers={{ drag: "vertical" }}
                onPointerDown={(e) => liftRow(item(), idx(), e.sceneY)}
                onDragBy={(_dx, _dy, e) => {
                  if ("sceneY" in e) updateDrag(e.sceneY);
                }}
                onDragEnd={dropRow}
                onPointerUp={dropRow}
                onKeyDown={(e) => {
                  const i = idx();
                  if (e.key === "ArrowUp" && i > 0) {
                    e.preventDefault();
                    commitMove(i, i - 1);
                  } else if (e.key === "ArrowDown" && i < list().length - 1) {
                    e.preventDefault();
                    commitMove(i, i + 1);
                  }
                }}
                style={{
                  height: 44,
                  paddingLeft: 12,
                  paddingRight: 12,
                  flexDirection: "row",
                  alignItems: "center",
                  justifyContent: "space-between",
                  borderWidth: sakugaTokens().borderWidth,
                  borderStyle: isTarget() ? "dashed" : "solid",
                  borderColor: isTarget() || isDragged() ? sakugaTokens().acc : sakugaTokens().ink,
                  borderRadius: 12,
                  backgroundColor: sakugaTokens().card,
                  boxShadow: isDragged()
                    ? skShadow(`8px 10px 0 ${sakugaTokens().acc}`)
                    : sakugaTokens().shadow,
                  cursor: isDragged() ? "grabbing" : "grab",
                }}
              >
                <View style={{ flexDirection: "row", alignItems: "center", gap: 8 }}>
                  <SakugaIcon name="grip" size={14} color={sakugaTokens().dim} strokeWidth={2.4} />
                  <Text
                    value={item().label}
                    style={{ fontSize: 13.5, fontWeight: "800", color: sakugaTokens().ink }}
                  />
                </View>
                <Text
                  value={`#${idx() + 1}`}
                  style={{ fontSize: 11.5, fontWeight: "800", color: sakugaTokens().dim }}
                />
              </View>
            );
          }}
        </Each>
      </View>
    </SakugaLayerHost>
  );
}
