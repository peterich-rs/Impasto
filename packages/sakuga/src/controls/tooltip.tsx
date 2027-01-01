import {
  type Child,
  type Node,
  Overlay,
  Text,
  View,
  cleanup,
  effect,
  signal,
  type StyleProp,
  type ViewStyle,
} from "impasto";
import { bindMotion, mul, sub } from "impasto/motion";
import {
  SakugaLayerHost,
  SakugaLocalCanvas,
  atInLayer,
  clearSakugaLayer,
  createSakugaSpring,
  hollow,
  later,
  puff,
  ring,
  sakugaTokens,
  sfx,
  ticks,
  triggerHaptic,
  useSakugaFrontLayer,
  useSquashy,
  waitSakugaLayersDrain,
  type SakugaLayer,
} from "../core/index.ts";

export interface SakugaTooltipProps {
  text?: string;
  label?: string;
  children?: Child;
  testID?: string;
  style?: StyleProp<ViewStyle>;
}

const TRIG_PAD = { top: 140, right: 140, bottom: 140, left: 140 } as const;
const TIP_PAD = { top: 160, right: 170, bottom: 160, left: 170 } as const;

export function SakugaTooltip(props: SakugaTooltipProps): Child {
  const btnNode = signal<Node | null>(null);
  const tipNode = signal<Node | null>(null);
  const open = signal(false);
  const mounted = signal(false);

  const trigFront = useSakugaFrontLayer();
  let activeTipFront: SakugaLayer | null = null;
  let seq = 0;
  let cancelShow: (() => void) | null = null;
  let cancelDrain: (() => void) | null = null;

  const bs = useSquashy({ low: 0.78, wide: 0.3 });
  const tipSpring = createSakugaSpring(0, 460, 15);
  const tipScale = tipSpring.value.clamp(0, 1.35);
  const oneMinusTip = sub(1, tipScale);
  const tipRotRad = mul(oneMinusTip, (-10 * Math.PI) / 180);

  cleanup(() => {
    cancelShow?.();
    cancelShow = null;
    cancelDrain?.();
    cancelDrain = null;
    tipRotRad.dispose();
    oneMinusTip.dispose();
    tipScale.dispose();
  });

  effect(() => {
    const node = btnNode();
    if (!node) return;
    return bs.bind(node);
  });

  effect(() => {
    const node = tipNode();
    if (!node) return;
    return bindMotion(node, { scale: tipScale, rotate: tipRotRad });
  });

  const show = (on: boolean) => {
    if (on === open()) return;
    const n = ++seq;
    cancelShow?.();
    cancelShow = null;
    const wasDraining = cancelDrain !== null;
    cancelDrain?.();
    cancelDrain = null;
    open.set(on);
    if (on) {
      if (wasDraining && activeTipFront) {
        clearSakugaLayer(activeTipFront);
      }
      mounted.set(true);
      tipSpring.to(1, { stiffness: 460, damping: 15 });
      bs.squash.impulse(2, 1);
      triggerHaptic("light");
      cancelShow = later(120, () => {
        cancelShow = null;
        if (n !== seq || !open()) return;
        const tipLayer = activeTipFront;
        const c = tipLayer ? atInLayer(tipNode(), tipLayer) : { x: 0, y: 0, w: 0, h: 0, valid: false };
        const q = atInLayer(btnNode(), trigFront);
        if (!c.valid && !q.valid) return;
        if (tipLayer && c.valid) {
          const cw = c.w > 0 ? c.w : 140;
          const ch = c.h > 0 ? c.h : 44;
          puff(c.x - cw / 2 - 8, c.y - 12, { size: 8, n: 4, vx: -14, vy: -10, life: 0.8, layer: tipLayer });
          puff(c.x + cw / 2 + 10, c.y + 12, { size: 8, n: 4, vx: 14, vy: -6, life: 0.8, layer: tipLayer });
          puff(c.x - cw / 2 - 4, c.y + 22, { size: 5, n: 3, vx: -10, life: 0.6, layer: tipLayer });
          ticks(c.x + cw / 2 - 2, c.y - ch / 2 - 6, {
            dir: -1.0,
            n: 3,
            r: 5,
            len: 16,
            fan: 0.36,
            life: 0.5,
            layer: tipLayer,
          });
          sfx("kachi", c.x + 6, c.y - 46, { size: 96, rot: -0.08, life: 0.8, ...hollow(), layer: tipLayer });
        }
        if (q.valid) {
          ring(q.x, q.y - q.h / 2 - 3, { rx: 22, ry: 5, life: 0.5, w: 3, layer: trigFront });
        }
      });
    } else {
      tipSpring.to(0, {
        stiffness: 460,
        damping: 34,
        restDisplacement: 0.02,
        restVelocity: 0.5,
        onComplete: (finished) => {
          if (!finished || n !== seq || open()) return;
          const tipLayer = activeTipFront;
          if (!tipLayer) {
            mounted.set(false);
            return;
          }
          cancelDrain = waitSakugaLayersDrain([tipLayer], 450, () => {
            cancelDrain = null;
            if (n === seq && !open()) mounted.set(false);
          });
        },
      });
    }
  };

  return (
    <View style={[{ position: "relative" }, props.style]}>
      <View
        ref={btnNode}
        role="button"
        focusable
        testID={props.testID}
        accessibilityLabel={props.label ?? "Help"}
        onPointerEnter={() => show(true)}
        onPointerLeave={() => show(false)}
        onFocus={() => show(true)}
        onBlur={() => show(false)}
        onClick={() => show(!open())}
        onKeyDown={(e) => {
          if (e.key === "Escape") show(false);
        }}
        style={{
          width: 42,
          height: 42,
          borderRadius: 21,
          borderWidth: sakugaTokens().borderWidth,
          borderStyle: "solid",
          borderColor: sakugaTokens().ink,
          backgroundColor: sakugaTokens().card,
          boxShadow: `4px 5px 0 ${sakugaTokens().soft}`,
          alignItems: "center",
          justifyContent: "center",
          cursor: "pointer",
        }}
      >
        <If
          when={props.children !== undefined}
          else={
            <Text
              value="?"
              style={{
                fontSize: 18,
                fontWeight: "900",
                color: sakugaTokens().ink,
              }}
            />
          }
        >
          {props.children}
        </If>
      </View>

      <If when={mounted()}>
        {() => {
          const tipFront = useSakugaFrontLayer();
          activeTipFront = tipFront;
          cleanup(() => {
            if (activeTipFront === tipFront) activeTipFront = null;
          });
          return (
            <Overlay
              anchor={btnNode()}
              placement="top"
              onCancel={() => show(false)}
              pointerEvents="none"
            >
              <SakugaLayerHost front={tipFront} pad={TIP_PAD}>
                <View
                  ref={tipNode}
                  role={open() ? "status" : undefined}
                  pointerEvents="none"
                  style={{
                    minWidth: 120,
                    maxWidth: 220,
                    marginBottom: 14,
                    paddingTop: 11,
                    paddingBottom: 11,
                    paddingLeft: 14,
                    paddingRight: 14,
                    borderWidth: sakugaTokens().borderWidth,
                    borderStyle: "solid",
                    borderColor: sakugaTokens().ink,
                    borderRadius: 13,
                    backgroundColor: sakugaTokens().card,
                    boxShadow: sakugaTokens().shadow,
                    alignItems: "center",
                    transformOrigin: "50% 120%",
                  }}
                >
                  <Text
                    value={props.text ?? "Helpful hint!"}
                    style={{
                      fontSize: 15,
                      fontWeight: "800",
                      color: sakugaTokens().ink,
                      textAlign: "center",
                    }}
                  />
                </View>
              </SakugaLayerHost>
            </Overlay>
          );
        }}
      </If>

      <SakugaLocalCanvas layer={trigFront} pad={TRIG_PAD} />
    </View>
  );
}
