import {
  Canvas,
  type Child,
  type Node,
  type Path,
  Text,
  View,
  cleanup,
  effect,
  signal,
  untracked,
  type StyleProp,
  type ViewStyle,
} from "impasto";
import { bindMotion, motionValue } from "impasto/motion";
import { Path2D, invalidateCanvas } from "impasto/canvas";
import {
  P,
  SakugaIcon,
  SakugaLocalCanvas,
  type SakugaPad,
  Spring,
  atInLayer,
  clamp,
  kira,
  later,
  liquidBurst,
  sakugaTokens,
  sfx,
  ticks,
  triggerHaptic,
  useSakugaFrame,
  useSakugaFrontLayer,
} from "../core/index.ts";

const PULL_REFRESH_PAD: SakugaPad = { top: 180, right: 200, bottom: 180, left: 200 };

export interface SakugaPullRefreshProps {
  onRefresh?: (count: number) => void;
  testID?: string;
  style?: StyleProp<ViewStyle>;
}

function buildRoundedRectPath(
  x: number,
  y: number,
  w: number,
  h: number,
  r: number,
  bulgeTop = 0,
  bulgeBot = 0,
): Path {
  const mx = x + w / 2;
  const p = new Path2D();
  p.moveTo(x + r, y);
  if (Math.abs(bulgeTop) > 0.2) p.quadraticCurveTo(mx, y - bulgeTop, x + w - r, y);
  else p.lineTo(x + w - r, y);
  p.quadraticCurveTo(x + w, y, x + w, y + r);
  p.lineTo(x + w, y + h - r);
  p.quadraticCurveTo(x + w, y + h, x + w - r, y + h);
  if (Math.abs(bulgeBot) > 0.2) p.quadraticCurveTo(mx, y + h + bulgeBot, x + r, y + h);
  else p.lineTo(x + r, y + h);
  p.quadraticCurveTo(x, y + h, x, y + h - r);
  p.lineTo(x, y + r);
  p.quadraticCurveTo(x, y, x + r, y);
  p.closePath();
  return p;
}

function buildUnifiedLiquidPath(
  ox: number,
  oy: number,
  w: number,
  barH: number,
  listY: number,
  listH: number,
  pullY: number,
  wobX: number,
): Path {
  const r1 = 14;
  const r2 = 16;
  const cx = ox + w / 2 + wobX;
  const yTop = oy + barH;
  const yBot = oy + listY;
  const t = clamp(pullY / 84);
  const waistHalf = Math.max(8, (w * 0.44) * (1 - t * 0.82));
  const midY = (yTop + yBot) * 0.5;

  const p = new Path2D();
  // Topbar top + right side
  p.moveTo(ox + r1, oy);
  p.lineTo(ox + w - r1, oy);
  p.quadraticCurveTo(ox + w, oy, ox + w, oy + r1);
  p.lineTo(ox + w, yTop - r1 * 0.6);
  p.quadraticCurveTo(ox + w, yTop, ox + w - r1, yTop);
  // Right liquid waist curving smoothly into list card top-right
  p.bezierCurveTo(
    ox + w - 24,
    yTop + (yBot - yTop) * 0.16,
    cx + waistHalf,
    midY - 8,
    cx + waistHalf,
    midY,
  );
  p.bezierCurveTo(
    cx + waistHalf,
    midY + 8,
    ox + w - 24,
    yBot - (yBot - yTop) * 0.16,
    ox + w - r2,
    yBot,
  );
  // List card right + bottom + left
  p.quadraticCurveTo(ox + w, yBot, ox + w, yBot + r2);
  p.lineTo(ox + w, yBot + listH - r2);
  p.quadraticCurveTo(ox + w, yBot + listH, ox + w - r2, yBot + listH);
  p.lineTo(ox + r2, yBot + listH);
  p.quadraticCurveTo(ox, yBot + listH, ox, yBot + listH - r2);
  p.lineTo(ox, yBot + r2);
  p.quadraticCurveTo(ox, yBot, ox + r2, yBot);
  // Left liquid waist back up to topbar bottom-left
  p.bezierCurveTo(
    ox + 24,
    yBot - (yBot - yTop) * 0.16,
    cx - waistHalf,
    midY + 8,
    cx - waistHalf,
    midY,
  );
  p.bezierCurveTo(
    cx - waistHalf,
    midY - 8,
    ox + 24,
    yTop + (yBot - yTop) * 0.16,
    ox + r1,
    yTop,
  );
  p.quadraticCurveTo(ox, yTop, ox, yTop - r1 * 0.6);
  p.lineTo(ox, oy + r1);
  p.quadraticCurveTo(ox, oy, ox + r1, oy);
  p.closePath();
  return p;
}

export function SakugaPullRefresh(props: SakugaPullRefreshProps): Child {
  const barNode = signal<Node | null>(null);
  const listNode = signal<Node | null>(null);
  const liquidCanvasNode = signal<Node | null>(null);
  const hint = signal("Pull down ↓");
  const front = useSakugaFrontLayer();

  const pullYMV = motionValue(0);
  cleanup(() => pullYMV.dispose());

  effect(() => {
    const node = listNode();
    if (!node) return;
    return bindMotion(node, { translateY: pullYMV });
  });

  const redrawLiquid = () => {
    const node = untracked(liquidCanvasNode);
    if (node) invalidateCanvas(node);
  };

  const pull = new Spring(0, 380, 17);
  const recoil = new Spring(0, 440, 11);
  let dragging = false;
  let snapped = false;
  let startY = 0;
  let count = 0;
  let t = 0;
  let pullVal = 0;
  let recoilVal = 0;

  const wake = useSakugaFrame((dt) => {
    t += dt;
    const py = Math.max(0, pull.step(dt));
    const rc = recoil.step(dt);
    const settled = pull.isSettled(0.15, 0.5) && recoil.isSettled(0.15, 0.5);
    if (settled) {
      pull.snap(pull.to);
      recoil.snap(recoil.to);
    }
    const finalPy = settled ? Math.max(0, pull.to) : py;
    const finalRc = settled ? recoil.to : rc;
    const changed =
      Math.abs(finalPy - pullVal) > 0.15 ||
      Math.abs(finalRc - recoilVal) > 0.15 ||
      settled;
    recoilVal = finalRc;
    if (Math.abs(finalPy - pullVal) > 0.15 || settled) {
      pullVal = finalPy;
      pullYMV.set(finalPy);
    }
    if (changed) redrawLiquid();
    return !settled;
  });

  const snapRefresh = () => {
    snapped = true;
    count += 1;
    hint.set(`Updated #${count}`);
    recoil.x = 13;
    recoil.v = -160;
    recoil.to = 0;
    wake();
    const c = atInLayer(barNode(), front, 0.5, 1);
    if (c.valid) {
      liquidBurst(c.x, c.y + 8, { halfW: 130, topH: 48, life: 0.52, layer: front });
      sfx("basha", c.x + 4, c.y - 76, { size: 126, rot: -0.1, life: 0.46, layer: front });
    }
    triggerHaptic("heavy");
    later(420, () => {
      const q = atInLayer(listNode(), front, 1, 0);
      if (q.valid) {
        kira(q.x - 8, q.y + 4, { r: 14, life: 0.78, layer: front });
        ticks(q.x + 4, q.y - 6, { dir: -0.7, n: 2, r: 4, len: 10, layer: front });
      }
    });
    props.onRefresh?.(count);
  };

  const simulatePull = () => {
    snapped = false;
    pull.to = 78;
    wake();
    hint.set("Release to snap!");
    later(340, () => {
      pull.to = 0;
      snapRefresh();
    });
  };

  const finishDrag = () => {
    if (!dragging) return;
    dragging = false;
    const reached = pull.x >= 56;
    pull.to = 0;
    wake();
    if (reached) snapRefresh();
    else hint.set("Pull down ↓");
  };

  return (
    <View
      testID={props.testID}
      style={[{ width: 256, position: "relative" }, props.style]}
    >
      {/* Dynamic unified elastic liquid silhouette Canvas */}
      <Canvas
        deferWhenOffscreen={false}
        ref={liquidCanvasNode}
        pointerEvents="none"
        style={{
          position: "absolute",
          left: -12,
          top: -8,
          width: 280,
          height: 310,
        }}
        draw={(ctx) => {
          const ox = 12;
          const oy = 8;
          const w = 256;
          const barH = 46;
          const py = pullVal;
          const listY = barH + 12 + py;
          const listH = 128;

          ctx.clearRect(0, 0, 280, 310);

          const fused = !snapped && py > 2;
          if (fused) {
            const wobX = Math.sin(t * 11) * 1.1 * clamp(Math.abs(pull.v) / 140, 0, 1);
            const sh = buildUnifiedLiquidPath(ox + 6, oy + 7, w, barH, listY, listH, py, wobX);
            const fg = buildUnifiedLiquidPath(ox, oy, w, barH, listY, listH, py, wobX);
            ctx.fillStyle = P.shade;
            ctx.fill(sh);
            ctx.fillStyle = P.fill;
            ctx.fill(fg);
            ctx.strokeStyle = P.ink;
            ctx.lineWidth = 3.2;
            ctx.lineJoin = "round";
            ctx.stroke(fg);
          } else {
            const bulge = Math.abs(recoilVal) > 0.2 ? recoilVal : 0;
            const barSh = buildRoundedRectPath(ox + 6, oy + 7, w, barH, 14, 0, bulge * 0.65);
            const barFg = buildRoundedRectPath(ox, oy, w, barH, 14, 0, bulge * 0.65);
            const listSh = buildRoundedRectPath(ox + 6, oy + listY + 7, w, listH, 16, bulge, 0);
            const listFg = buildRoundedRectPath(ox, oy + listY, w, listH, 16, bulge, 0);

            ctx.fillStyle = P.shade;
            ctx.fill(barSh);
            ctx.fill(listSh);
            ctx.fillStyle = P.fill;
            ctx.fill(barFg);
            ctx.fill(listFg);
            ctx.strokeStyle = P.ink;
            ctx.lineWidth = 3.2;
            ctx.stroke(barFg);
            ctx.stroke(listFg);
          }
        }}
      />

      {/* Topbar */}
      <View
        ref={barNode}
        style={{
          height: 46,
          paddingLeft: 15,
          paddingRight: 15,
          flexDirection: "row",
          alignItems: "center",
          justifyContent: "space-between",
        }}
      >
        <SakugaIcon name="menu" size={18} color={sakugaTokens().ink} strokeWidth={2.5} />
        <View style={{ flexDirection: "row", alignItems: "center", gap: 10 }}>
          <SakugaIcon name="search" size={18} color={sakugaTokens().ink} strokeWidth={2.5} />
          <SakugaIcon name="user" size={18} color={sakugaTokens().ink} strokeWidth={2.5} />
        </View>
      </View>

      {/* Draggable Feed Card */}
      <View
        ref={listNode}
        dragClaim="free"
        recognizers={{ drag: "vertical" }}
        onPointerDown={(e) => {
          dragging = true;
          snapped = false;
          startY = e.sceneY;
        }}
        onDragBy={(_dx, _dy, e) => {
          if (!dragging || !("sceneY" in e)) return;
          const dy = clamp(e.sceneY - startY, 0, 118);
          const eased = dy < 72 ? dy : 72 + (dy - 72) * 0.48;
          pull.to = eased;
          pull.x = eased;
          pullVal = eased;
          pullYMV.set(eased);
          redrawLiquid();
          hint.set(eased >= 58 ? "Release to snap!" : "Keep pulling ↓");
        }}
        onDragEnd={finishDrag}
        onPointerUp={finishDrag}
        onPointerCancel={finishDrag}
        style={{
          marginTop: 12,
          paddingTop: 14,
          paddingBottom: 14,
          paddingLeft: 16,
          paddingRight: 16,
          height: 128,
          cursor: "grab",
        }}
      >
        <View style={{ flexDirection: "row", alignItems: "center", justifyContent: "space-between" }}>
          <Text value="Feed" style={{ fontSize: 15, fontWeight: "800", color: sakugaTokens().ink }} />
          <Text value={hint()} style={{ fontSize: 11.5, fontWeight: "600", color: sakugaTokens().dim }} />
        </View>
        <View style={{ marginTop: 10, gap: 7 }}>
          <View
            style={{
              flexDirection: "row",
              justifyContent: "space-between",
              paddingTop: 7,
              paddingBottom: 7,
              paddingLeft: 10,
              paddingRight: 10,
              borderWidth: 2,
              borderStyle: "solid",
              borderColor: "rgba(29,26,74,0.16)",
              borderRadius: 9,
              backgroundColor: "#ffffff",
            }}
          >
            <Text value="Keyframes v2" style={{ fontSize: 13, fontWeight: "600", color: sakugaTokens().ink }} />
            <Text value="just now" style={{ fontSize: 11, fontWeight: "700", color: sakugaTokens().dim }} />
          </View>
          <View
            style={{
              flexDirection: "row",
              justifyContent: "space-between",
              paddingTop: 7,
              paddingBottom: 7,
              paddingLeft: 10,
              paddingRight: 10,
              borderWidth: 2,
              borderStyle: "solid",
              borderColor: "rgba(29,26,74,0.16)",
              borderRadius: 9,
              backgroundColor: "#ffffff",
            }}
          >
            <Text value="Yutapon cubes" style={{ fontSize: 13, fontWeight: "600", color: sakugaTokens().ink }} />
            <Text value="2m ago" style={{ fontSize: 11, fontWeight: "700", color: sakugaTokens().dim }} />
          </View>
        </View>
      </View>

      <View
        role="button"
        focusable
        onClick={simulatePull}
        style={{
          marginTop: 22,
          paddingTop: 7,
          paddingBottom: 7,
          paddingLeft: 12,
          paddingRight: 12,
          borderWidth: 2.2,
          borderStyle: "solid",
          borderColor: sakugaTokens().ink,
          borderRadius: 10,
          backgroundColor: sakugaTokens().card,
          alignItems: "center",
          cursor: "pointer",
        }}
      >
        <Text
          value="Simulate pull & snap ↓"
          style={{ fontSize: 12.5, fontWeight: "700", color: sakugaTokens().ink }}
        />
      </View>
      <SakugaLocalCanvas layer={front} pad={PULL_REFRESH_PAD} />
    </View>
  );
}
