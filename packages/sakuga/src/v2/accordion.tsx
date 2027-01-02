import {
  Canvas,
  type Child,
  type Node,
  Text,
  View,
  signal,
  untracked,
  type StyleProp,
  type ViewStyle,
} from "impasto";
import { Path2D, invalidateCanvas } from "impasto/canvas";
import {
  P,
  SakugaIcon,
  SakugaLayerHost,
  type SakugaPad,
  Spring,
  add,
  atInLayer,
  back,
  capeVortex,
  clamp,
  donut,
  inn,
  kira,
  later,
  lines,
  puff,
  sakugaTokens,
  sfx,
  shards,
  ticks,
  triggerHaptic,
  skTransform,
  useSakugaFrame,
  useSakugaLayers,
  windSpear,
} from "../core/index.ts";

const ACCORDION_PAD: SakugaPad = { top: 190, right: 220, bottom: 240, left: 220 };

export interface SakugaAccordionRow {
  label: string;
  meta: string;
}

export interface SakugaAccordionProps {
  heading?: string;
  rows?: readonly SakugaAccordionRow[];
  defaultOpen?: boolean;
  onToggle?: (open: boolean) => void;
  testID?: string;
  style?: StyleProp<ViewStyle>;
}

const DEFAULT_ROWS: readonly SakugaAccordionRow[] = [
  { label: "1. Search", meta: "42ms" },
  { label: "2. Parse", meta: "18ms" },
  { label: "3. Answer", meta: "96ms" },
];

export function SakugaAccordion(props: SakugaAccordionProps): Child {
  const initialOpen = untracked(() => Boolean(props.defaultOpen ?? false));
  const fullBodyH = 122;
  const isOpen = signal(initialOpen);
  const phase = signal<"idle" | "cracking" | "whip">("idle");
  const rowsIn = signal<readonly boolean[]>([false, false, false]);
  const bodyHeight = signal(initialOpen ? fullBodyH : 0);
  const cardTransform = signal<string | undefined>(undefined);
  const chevRot = signal(initialOpen ? 180 : 0);

  const hdrNode = signal<Node | null>(null);
  const capeCanvasNode = signal<Node | null>(null);
  const { back: backLayer, front } = useSakugaLayers();

  const redrawCape = () => {
    const node = untracked(capeCanvasNode);
    if (node) invalidateCanvas(node);
  };

  const hSpr = new Spring(initialOpen ? fullBodyH : 0, 340, 15);
  const cape = new Spring(0, 260, 11);
  const crack = new Spring(0, 420, 14);
  const rx = new Spring(0, 300, 14);
  const rot = new Spring(initialOpen ? 180 : 0, 420, 16);
  let seq = 0;
  let capeVal = 0;
  let crackVal = 0;

  const wake = useSakugaFrame((dt) => {
    const h = Math.max(0, hSpr.step(dt));
    const cp = cape.step(dt);
    const ck = crack.step(dt);
    const rX = rx.step(dt);
    const rC = rot.step(dt);

    const settled =
      hSpr.isSettled(0.2, 0.5) &&
      cape.isSettled(0.005, 0.02) &&
      crack.isSettled(0.005, 0.02) &&
      rx.isSettled(0.08, 0.2) &&
      rot.isSettled(0.2, 0.5);
    if (settled) {
      hSpr.snap(hSpr.to);
      cape.snap(cape.to);
      crack.snap(crack.to);
      rx.snap(rx.to);
      rot.snap(rot.to);
    }
    const finalH = settled ? Math.max(0, hSpr.to) : h;
    const finalCp = settled ? cape.to : cp;
    const finalCk = settled ? crack.to : ck;
    const finalRx = settled ? rx.to : rX;
    const finalRc = settled ? rot.to : rC;

    const dirty =
      Math.abs(finalH - bodyHeight()) > 0.2 ||
      Math.abs(finalCp - capeVal) > 0.005 ||
      Math.abs(finalCk - crackVal) > 0.005 ||
      settled;

    capeVal = finalCp;
    crackVal = finalCk;
    if (Math.abs(finalH - bodyHeight()) > 0.2 || settled) bodyHeight.set(finalH);
    if (Math.abs(finalRc - chevRot()) > 0.2 || settled) chevRot.set(finalRc);
    const ct =
      Math.abs(finalRx) < 0.08 ? undefined : `perspective(580px) rotateX(${finalRx.toFixed(2)}deg)`;
    if (ct !== cardTransform()) cardTransform.set(ct);
    if (dirty) redrawCape();
    return !settled;
  });

  const capeWedges = (cx: number, topY: number, botY: number) => {
    const specs = [
      { x: cx - 122, y: topY + 20, ang: -2.28, len: 54, w: 15 },
      { x: cx - 126, y: topY + 42, ang: -2.62, len: 36, w: 10 },
      { x: cx + 122, y: topY + 20, ang: -0.86, len: 54, w: 15 },
      { x: cx + 126, y: topY + 42, ang: -0.52, len: 36, w: 10 },
      { x: cx - 34, y: botY + 12, ang: 2.05, len: 36, w: 11 },
      { x: cx + 34, y: botY + 12, ang: 1.09, len: 36, w: 11 },
    ];
    add(
      0.19,
      (g, k, t) => {
        const sc = back(clamp(t / 0.06)) * (1 - inn(clamp((k - 0.5) / 0.5)));
        if (sc < 0.08) return;
        for (const s of specs) {
          const ca = Math.cos(s.ang);
          const sa = Math.sin(s.ang);
          const nx = -sa;
          const ny = ca;
          const L = s.len * sc;
          const W = s.w * sc;
          const x1 = s.x + ca * L;
          const y1 = s.y + sa * L;
          g.beginPath();
          g.moveTo(s.x, s.y);
          g.lineTo(x1 + nx * W * 0.5, y1 + ny * W * 0.5);
          g.lineTo(x1 - nx * W * 0.5, y1 - ny * W * 0.5);
          g.closePath();
          g.fillStyle = P.accent;
          g.fill();
        }
      },
      front,
    );
  };

  const openAcc = () => {
    if (isOpen()) return;
    const n = ++seq;
    isOpen.set(true);
    rowsIn.set([false, false, false]);
    props.onToggle?.(true);

    const c = atInLayer(hdrNode(), front);
    // Beat 2: Seam crack + spin-arrow + twin wind spears + シュッ!
    phase.set("cracking");
    rot.x = -90;
    rot.to = -90;
    crack.x = 1.0;
    crack.to = 1.0;
    hSpr.x = 16;
    hSpr.to = 16;
    wake();
    if (c.valid) {
      windSpear(c.x - 16, c.y + 32, { dir: -1, len: 146, thick: 9.0, life: 0.1, layer: front });
      windSpear(c.x + 16, c.y + 32, { dir: 1, len: 146, thick: 9.0, life: 0.1, layer: front });
      shards(c.x, c.y + 42, {
        n: 2,
        speed: 95,
        size: 5.0,
        dir: Math.PI / 2,
        arc: 0.8,
        grav: 240,
        life: 0.1,
        layer: front,
      });
      sfx("shu", c.x + 14, c.y - 46, { size: 96, rot: -0.09, life: 0.11, layer: front });
    }
    triggerHaptic("light");

    // Beat 3: Cape-whip 3D unfold + twin spiral wind vortices + wedges + バサッ!
    later(105, () => {
      if (n !== seq) return;
      phase.set("whip");
      crack.to = 0;
      rot.to = 180;
      cape.x = 1.0;
      cape.to = 0;
      rx.x = -24;
      rx.to = 0;
      hSpr.to = fullBodyH;
      wake();
      if (c.valid) {
        const topY = c.y - c.h / 2;
        const botY = topY + 48 + fullBodyH;
        capeVortex(c.x - 118, botY - 40, { dir: -1, scale: 1.0, life: 0.28, layer: front });
        capeVortex(c.x + 118, botY - 40, { dir: 1, scale: 1.0, life: 0.28, layer: front });
        capeWedges(c.x, topY, botY);
        sfx("basa", c.x + 2, topY - 46, { size: 138, rot: -0.08, life: 0.28, layer: front });
      }
      triggerHaptic("medium");
    });

    // Beat 4: Row cascade
    later(285, () => {
      if (n !== seq) return;
      phase.set("idle");
      const list = props.rows ?? DEFAULT_ROWS;
      list.forEach((_, idx) => {
        later(idx * 45, () => {
          if (n !== seq) return;
          rowsIn.update((prev) => prev.map((v, i) => (i === idx ? true : v)));
          const hc = atInLayer(hdrNode(), front);
          if (hc.valid) {
            lines(hc.x - hc.w * 0.52, hc.y + 42 + idx * 36, {
              n: 3,
              dir: 0,
              len: 34,
              spread: 8,
              life: 0.22,
              layer: front,
            });
          }
        });
      });
      later(180, () => {
        if (n !== seq) return;
        const hc = atInLayer(hdrNode(), front);
        if (hc.valid) {
          kira(hc.x + hc.w * 0.44, hc.y - 26, { r: 14, life: 0.72, layer: front });
        }
      });
    });
  };

  const closeAcc = () => {
    if (!isOpen()) return;
    const n = ++seq;
    isOpen.set(false);
    phase.set("idle");
    rowsIn.set([false, false, false]);
    crack.to = 0;
    cape.x = -0.32;
    cape.to = 0;
    rx.x = 14;
    rx.to = 0;
    rot.to = 0;
    hSpr.to = 0;
    wake();
    props.onToggle?.(false);

    const c = atInLayer(hdrNode(), front);
    if (c.valid) {
      puff(c.x - 106, c.y + 24, { size: 9, n: 3, vx: -24, vy: 4, life: 0.36, layer: front });
      puff(c.x + 106, c.y + 24, { size: 9, n: 3, vx: 24, vy: 4, life: 0.36, layer: front });
      donut(c.x, c.y + 34, { r: 28, vx: 0, vy: 10, tilt: 0, life: 0.56, layer: front });
      ticks(c.x, c.y + 32, {
        dir: Math.PI / 2,
        n: 3,
        r: 8,
        len: 14,
        fan: 0.6,
        life: 0.32,
        layer: front,
      });
      sfx("pachin", c.x + 10, c.y + 68, { size: 104, rot: -0.06, life: 0.58, layer: front });
    }
    triggerHaptic("light");
    later(120, () => {
      if (n !== seq) return;
      redrawCape();
    });
  };

  const rows = () => props.rows ?? DEFAULT_ROWS;
  const cardH = () => 48 + bodyHeight();

  return (
    <SakugaLayerHost back={backLayer} front={front} pad={ACCORDION_PAD} style={props.style}>
      <View
        testID={props.testID}
        style={{
          width: 256,
          position: "relative",
          transformOrigin: "50% 0%",
          transform: skTransform(cardTransform()),
        }}
      >
        {/* Dynamic billowing anime cape card frame + inner fold + crack Canvas */}
        <Canvas
          deferWhenOffscreen={false}
          ref={capeCanvasNode}
          pointerEvents="none"
          style={{
            position: "absolute",
            left: -34,
            top: -34,
            width: 256 + 68,
            height: cardH() + 68,
          }}
          draw={(ctx) => {
            const ox = 34;
            const oy = 34;
            const w = 256;
            const h = cardH();
            const r = 14;
            const bow = capeVal * 26;
            const flare = capeVal * 18;
            const crk = crackVal;

            const buildCard = (dx: number, dy: number) => {
              const p = new Path2D();
              const x0 = ox + dx;
              const y0 = oy + dy;
              p.moveTo(x0 + r, y0);
              p.lineTo(x0 + w - r, y0);
              p.quadraticCurveTo(x0 + w, y0, x0 + w, y0 + r);
              p.quadraticCurveTo(x0 + w + flare, y0 + h * 0.55, x0 + w + flare * 0.4, y0 + h - r);
              p.quadraticCurveTo(x0 + w + flare * 0.4, y0 + h, x0 + w - r, y0 + h);
              p.quadraticCurveTo(x0 + w * 0.5, y0 + h + bow, x0 + r, y0 + h);
              p.quadraticCurveTo(x0 - flare * 0.4, y0 + h, x0 - flare * 0.4, y0 + h - r);
              p.quadraticCurveTo(x0 - flare, y0 + h * 0.55, x0, y0 + r);
              p.quadraticCurveTo(x0, y0, x0 + r, y0);
              p.closePath();
              return p;
            };

            const sh = buildCard(6, 7);
            const bg = buildCard(0, 0);
            ctx.fillStyle = P.shade;
            ctx.fill(sh);
            ctx.fillStyle = P.fill;
            ctx.fill(bg);

            ctx.save();
            ctx.clip(bg);
            if (isOpen()) {
              ctx.fillStyle = P.shade;
              ctx.fillRect(ox - 20, oy, w + 40, 48);
            }
            if (Math.abs(capeVal) > 0.08) {
              const fold = new Path2D();
              fold.moveTo(ox, oy + 48);
              fold.quadraticCurveTo(ox + w * 0.5, oy + 48 + capeVal * 44, ox + w, oy + 48);
              fold.lineTo(ox + w, oy + 48 + capeVal * 16);
              fold.quadraticCurveTo(ox + w * 0.5, oy + 48 + capeVal * 66, ox, oy + 48 + capeVal * 16);
              fold.closePath();
              ctx.fillStyle = P.shade;
              ctx.fill(fold);
              ctx.strokeStyle = P.ink;
              ctx.lineWidth = 2.2;
              ctx.stroke(fold);
            }
            ctx.restore();

            ctx.strokeStyle = P.ink;
            ctx.lineWidth = 3.2;
            ctx.lineJoin = "round";
            ctx.stroke(bg);

            if (crk > 0.08) {
              ctx.strokeStyle = P.ink;
              ctx.lineWidth = 2.8;
              ctx.lineCap = "round";
              ctx.lineJoin = "round";
              ctx.beginPath();
              ctx.moveTo(ox + 26, oy + 48);
              ctx.lineTo(ox + 92, oy + 48 + 7 * crk);
              ctx.lineTo(ox + 128, oy + 48 - 4 * crk);
              ctx.lineTo(ox + 166, oy + 48 + 8 * crk);
              ctx.lineTo(ox + w - 26, oy + 48);
              ctx.stroke();

              // Bold hot-pink 280° spin arc at center during cracking beat
              ctx.strokeStyle = P.accent;
              ctx.lineWidth = 4.4;
              ctx.beginPath();
              ctx.arc(ox + w * 0.5, oy + 24, 21, -1.8, 2.7);
              ctx.stroke();
            }
          }}
        />

        {/* Header button */}
        <View
          ref={hdrNode}
          role="button"
          focusable
          accessibilityLabel={props.heading ?? "Tool trace · 3 steps"}
          onClick={() => (isOpen() ? closeAcc() : openAcc())}
          style={{
            height: 48,
            paddingLeft: 16,
            paddingRight: 16,
            flexDirection: "row",
            alignItems: "center",
            justifyContent: "space-between",
            cursor: "pointer",
          }}
        >
          <Text
            value={props.heading ?? "Tool trace · 3 steps"}
            style={{
              fontSize: 14.5,
              fontWeight: "800",
              color: sakugaTokens().ink,
              opacity: phase() === "idle" ? 1 : 0,
            }}
          />
          <View
            style={{
              width: 24,
              height: 24,
              alignItems: "center",
              justifyContent: "center",
              opacity: phase() === "whip" ? 0 : 1,
              transform: skTransform(
                phase() === "cracking"
                  ? "translateX(-100px) scale(1.35) rotate(-90deg)"
                  : `rotate(${chevRot().toFixed(1)}deg)`,
              ),
            }}
          >
            <SakugaIcon name="chevronDown" size={16} color={sakugaTokens().ink} strokeWidth={3} />
          </View>
        </View>

        {/* Body rows */}
        <View
          style={{
            height: bodyHeight(),
            overflow: "hidden",
            borderTopWidth: bodyHeight() > 4 ? 2.4 : 0,
            borderStyle: "solid",
            borderColor: sakugaTokens().ink,
            opacity: phase() === "whip" ? 0 : 1,
          }}
        >
          <Each of={rows()} key={(r) => r.label}>
            {(row, idx) => {
              const shown = () => rowsIn()[idx()] ?? isOpen();
              return (
                <View
                  style={{
                    flexDirection: "row",
                    alignItems: "center",
                    justifyContent: "space-between",
                    paddingTop: 11,
                    paddingBottom: 11,
                    paddingLeft: 16,
                    paddingRight: 16,
                    borderBottomWidth: idx() < rows().length - 1 ? 1.8 : 0,
                    borderStyle: "solid",
                    borderColor: "rgba(29, 26, 74, 0.18)",
                    opacity: shown() ? 1 : 0,
                    transform: shown() ? "translateX(0px)" : "translateX(-14px)",
                    transitionProperty: "opacity, transform",
                    transitionDuration: "160ms",
                  }}
                >
                  <Text
                    value={row().label}
                    style={{ fontSize: 13.5, fontWeight: "700", color: sakugaTokens().ink }}
                  />
                  <Text
                    value={row().meta}
                    style={{ fontSize: 11.5, fontWeight: "700", color: sakugaTokens().dim }}
                  />
                </View>
              );
            }}
          </Each>
        </View>
      </View>
    </SakugaLayerHost>
  );
}
