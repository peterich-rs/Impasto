import {
  type Child,
  type Node,
  Text,
  View,
  cleanup,
  effect,
  signal,
  type StyleProp,
  type ViewStyle,
} from "impasto";
import { bindMotion, motionValue } from "impasto/motion";
import {
  SakugaIcon,
  SakugaLayerHost,
  type SakugaPad,
  Spring,
  atInLayer,
  clamp,
  donut,
  impactRays,
  kira,
  later,
  pebble,
  ring,
  rnd,
  sakugaTokens,
  sfx,
  smokePlume,
  triggerHaptic,
  useSakugaFrame,
  useSakugaLayers,
  skTransform,
  windRibbon,
  yutaponCubes,
} from "../core/index.ts";

const DROPZONE_PAD: SakugaPad = { top: 220, right: 220, bottom: 240, left: 220 };

export interface SakugaDropzoneProps {
  label?: string;
  onDrop?: (fileName: string) => void;
  testID?: string;
  style?: StyleProp<ViewStyle>;
}

export function SakugaDropzone(props: SakugaDropzoneProps): Child {
  const zoneNode = signal<Node | null>(null);
  const chipNode = signal<Node | null>(null);
  const hovering = signal(false);
  const inverted = signal(false);
  const droppedFile = signal<string | null>(null);
  const draggingChip = signal(false);
  const zoneTransform = signal<string | undefined>(undefined);
  const { back, front } = useSakugaLayers();

  const chipX = motionValue(0);
  const chipY = motionValue(0);
  cleanup(() => {
    chipY.dispose();
    chipX.dispose();
  });

  effect(() => {
    const node = chipNode();
    if (!node) return;
    return bindMotion(node, { translateX: chipX, translateY: chipY });
  });

  const sy = new Spring(1, 460, 16);
  const pop = new Spring(1, 320, 13);
  const tilt = new Spring(0, 260, 11);
  const rx = new Spring(0, 280, 13);
  const ry = new Spring(0, 280, 13);
  let seq = 0;
  let hoverAcc = 0;
  let dragStart = { x: 0, y: 0 };

  const wake = useSakugaFrame((dt) => {
    const y = sy.step(dt);
    const p = pop.step(dt);
    const r = tilt.step(dt);
    const rotX = rx.step(dt);
    const rotY = ry.step(dt);
    const settled =
      sy.isSettled(0.001, 0.01) &&
      pop.isSettled(0.001, 0.01) &&
      tilt.isSettled(0.05, 0.1) &&
      rx.isSettled(0.08, 0.2) &&
      ry.isSettled(0.08, 0.2);
    if (settled) {
      sy.snap(sy.to);
      pop.snap(pop.to);
      tilt.snap(tilt.to);
      rx.snap(rx.to);
      ry.snap(ry.to);
    }
    const fy = settled ? sy.to : y;
    const fp = settled ? pop.to : p;
    const fr = settled ? tilt.to : r;
    const frx = settled ? rx.to : rotX;
    const fry = settled ? ry.to : rotY;
    const neutral =
      Math.abs(fy - 1) < 0.001 &&
      Math.abs(fp - 1) < 0.001 &&
      Math.abs(fr) < 0.05 &&
      Math.abs(frx) < 0.08 &&
      Math.abs(fry) < 0.08;
    const zt = neutral
      ? undefined
      : `perspective(560px) rotateX(${frx.toFixed(2)}deg) rotateY(${fry.toFixed(2)}deg) rotateZ(${fr.toFixed(2)}deg) scale(${((1 + (1 - fy) * 0.28) * fp).toFixed(4)}, ${(fy * fp).toFixed(4)})`;
    if (zt !== zoneTransform()) zoneTransform.set(zt);

    const isHover = hovering();
    if (isHover) {
      hoverAcc += dt;
      if (hoverAcc >= 0.22) {
        hoverAcc = 0;
        const c = atInLayer(zoneNode(), front);
        if (c.valid && c.w > 0) {
          pebble(c.x + rnd(-68, 68), c.y + c.h / 2 + 24, {
            size: rnd(7.2, 10.5),
            vy: -rnd(26, 44),
            life: 0.45,
            layer: front,
          });
        }
      }
    }
    return !settled || isHover;
  });

  const setHover = (on: boolean, ptrX?: number, ptrY?: number) => {
    const was = hovering();
    hovering.set(on);
    const r = zoneNode()?.sceneRect();
    if (on && r) {
      const nx = ptrX !== undefined ? clamp((ptrX - (r.x + r.width / 2)) / (r.width / 2), -1, 1) : 0;
      const ny = ptrY !== undefined ? clamp((ptrY - (r.y + r.height / 2)) / (r.height / 2), -1, 1) : 0;
      rx.to = -ny * 12 + 8;
      ry.to = nx * 14;
      sy.to = 0.94;
      if (!was) {
        const c = atInLayer(zoneNode(), front);
        if (c.valid) {
          for (let i = 0; i < 4; i++) {
            pebble(c.x + rnd(-68, 68), c.y + c.h / 2 + 28, {
              size: rnd(7.2, 10.5),
              vy: -rnd(26, 44),
              life: 0.48,
              layer: front,
            });
          }
          sfx("gogo", c.x + c.w / 2 + 22, c.y - c.h / 2 - 20, {
            size: 76,
            rot: -0.1,
            life: 0.34,
            layer: front,
          });
        }
      }
    } else if (!on) {
      rx.to = 0;
      ry.to = 0;
      sy.to = 1;
    }
    wake();
  };

  const slamDrop = (fileName: string) => {
    const n = ++seq;
    hovering.set(false);
    droppedFile.set(fileName);
    inverted.set(true);
    rx.to = 0;
    ry.to = 0;
    sy.x = 0.68;
    sy.to = 1;
    pop.x = 1.18;
    tilt.x = -4.5;
    wake();

    const c = atInLayer(zoneNode(), front);
    if (c.valid && c.w > 0) {
      impactRays(c.x, c.y, { innerR: 62, outerR: 196, life: 0.44, layer: back });
      ring(c.x, c.y, { rx: 98, ry: 84, rot: -0.22, life: 0.48, w: 14, layer: front });
      yutaponCubes(c.x, c.y, {
        n: 5,
        speed: 250,
        size: 15,
        life: 0.54,
        grav: 320,
        spread: 36,
        focal: 200,
        depth: "back",
        layer: back,
      });
      yutaponCubes(c.x, c.y, {
        n: 12,
        speed: 295,
        size: 19,
        life: 0.58,
        grav: 310,
        spread: 40,
        focal: 195,
        layer: front,
      });
      smokePlume(c.x, c.y, { ang: -0.74, startR: 72, len: 138, headR: 34, life: 0.54, layer: front });
      smokePlume(c.x, c.y, { ang: 0.7, startR: 72, len: 134, headR: 32, life: 0.52, layer: front });
      smokePlume(c.x, c.y, {
        ang: Math.PI - 0.16,
        startR: 68,
        len: 118,
        headR: 26,
        life: 0.5,
        layer: back,
      });
      sfx("dogon", c.x + 4, c.y - c.h / 2 - 64, { size: 176, rot: -0.09, life: 0.56, layer: front });

      later(195, () => {
        if (n !== seq) return;
        windRibbon(c.x + 74, c.y - 46, { len: 108, ang: -0.45, curl: -0.9, thick: 9.5, life: 0.42, layer: front });
        windRibbon(c.x - 76, c.y + 42, {
          len: 102,
          ang: 2.72,
          curl: 0.85,
          thick: 9.0,
          life: 0.4,
          layer: back,
        });
        later(60, () => {
          donut(c.x - 56, c.y + c.h / 2 - 4, { r: 16, vx: -28, vy: -20, life: 0.48, layer: front });
          kira(c.x + c.w * 0.42, c.y - c.h * 0.36, { r: 14, life: 0.72, layer: front });
        });
      });
    }
    later(125, () => {
      if (n === seq) inverted.set(false);
    });
    triggerHaptic("heavy");
    props.onDrop?.(fileName);
  };

  const isInsideZone = (sx: number, syPos: number) => {
    const r = zoneNode()?.sceneRect();
    if (!r) return false;
    return sx >= r.x && sx <= r.x + r.width && syPos >= r.y && syPos <= r.y + r.height;
  };

  return (
    <SakugaLayerHost back={back} front={front} pad={DROPZONE_PAD} style={props.style}>
      <View style={{ alignItems: "center", gap: 12 }} testID={props.testID}>
        <View
          ref={zoneNode}
          role="button"
          focusable
          accessibilityLabel={props.label ?? "Drop keyframe file here"}
          onClick={() => slamDrop("sakuga_cut_04.png")}
          style={{
            width: 248,
            height: 118,
            borderWidth: 3.2,
            borderStyle: "dashed",
            borderColor: hovering() ? sakugaTokens().acc : sakugaTokens().ink,
            borderRadius: 16,
            backgroundColor: inverted()
              ? sakugaTokens().ink
              : hovering()
                ? sakugaTokens().hoverBg
                : sakugaTokens().card,
            boxShadow: inverted() ? "none" : sakugaTokens().shadow,
            alignItems: "center",
            justifyContent: "center",
            gap: 6,
            cursor: "pointer",
            transform: skTransform(zoneTransform()),
          }}
        >
          <SakugaIcon
            name={droppedFile() ? "check" : "upload"}
            size={24}
            color={inverted() ? "#ffffff" : droppedFile() ? sakugaTokens().acc : sakugaTokens().ink}
            strokeWidth={2.8}
          />
          <Text
            value={droppedFile() ?? props.label ?? "Drop file or click to slam"}
            style={{
              fontSize: 13.5,
              fontWeight: "800",
              color: inverted() ? "#ffffff" : sakugaTokens().ink,
            }}
          />
          <Text
            value={hovering() ? "Release for crater slam!" : "Drag chip below or click"}
            style={{
              fontSize: 11.5,
              fontWeight: "600",
              color: inverted() ? sakugaTokens().soft : sakugaTokens().dim,
            }}
          />
        </View>

        {/* Interactive draggable demo file chip */}
        <View
          ref={chipNode}
          dragClaim="free"
          recognizers={{ drag: "free" }}
          onPointerDown={(e) => {
            draggingChip.set(true);
            dragStart = { x: e.sceneX, y: e.sceneY };
          }}
          onDragBy={(_dx, _dy, e) => {
            if (!draggingChip() || !("sceneX" in e)) return;
            chipX.set(e.sceneX - dragStart.x);
            chipY.set(e.sceneY - dragStart.y);
            setHover(isInsideZone(e.sceneX, e.sceneY), e.sceneX, e.sceneY);
          }}
          onDragEnd={(_dx, _dy, e) => {
            const inside = "sceneX" in e && isInsideZone(e.sceneX, e.sceneY);
            draggingChip.set(false);
            chipX.set(0);
            chipY.set(0);
            if (inside) slamDrop("cut_04_final.png");
            else setHover(false);
          }}
          style={{
            paddingTop: 6,
            paddingBottom: 6,
            paddingLeft: 12,
            paddingRight: 12,
            borderWidth: 2.2,
            borderStyle: "solid",
            borderColor: sakugaTokens().ink,
            borderRadius: 10,
            backgroundColor: draggingChip() ? sakugaTokens().acc : sakugaTokens().soft,
            cursor: draggingChip() ? "grabbing" : "grab",
          }}
        >
          <Text
            value="📄 cut_04_final.png (drag ↑)"
            style={{
              fontSize: 12,
              fontWeight: "800",
              color: draggingChip() ? "#ffffff" : sakugaTokens().ink,
            }}
          />
        </View>
      </View>
    </SakugaLayerHost>
  );
}
