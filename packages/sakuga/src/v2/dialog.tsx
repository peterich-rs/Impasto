import {
  type Child,
  type Node,
  Text,
  View,
  cleanup,
  effect,
  onBack,
  signal,
  untracked,
  type StyleProp,
  type ViewStyle,
} from "impasto";
import {
  SakugaLayerHost,
  SakugaPortal,
  Spring,
  atInLayer,
  clearSakugaLayer,
  dialogZipDismiss,
  groundSlamSmoke,
  later,
  sakugaTokens,
  sfx,
  skTransform,
  smearTrail,
  triggerHaptic,
  useSakugaFrame,
  useSakugaLayers,
  useSquashy,
  waitSakugaLayersDrain,
  yutaponCubes,
  type SakugaLayer,
} from "../core/index.ts";

export interface SakugaDialogProps {
  heading?: string;
  body?: string;
  triggerLabel?: string;
  open?: boolean;
  onOpen?: () => void;
  onClose?: () => void;
  children?: Child;
  testID?: string;
  style?: StyleProp<ViewStyle>;
}

const MODAL_PAD = { top: 300, right: 240, bottom: 240, left: 240 } as const;

export function SakugaDialog(props: SakugaDialogProps): Child {
  const initialOpen = untracked(() => Boolean(props.open ?? false));
  const internalOpen = signal(initialOpen);
  const isOpen = () => (props.open !== undefined ? props.open : internalOpen());
  const visible = signal(initialOpen);
  const portalMounted = signal(initialOpen);
  const dismissing = signal(false);
  const drainSize = signal({ w: 310, h: 180 });
  const trigNode = signal<Node | null>(null);
  const modalNode = signal<Node | null>(null);
  const modalTransform = signal<string>("translateY(-155px)");
  let activeBack: SakugaLayer | null = null;
  let activeFront: SakugaLayer | null = null;
  const trigSq = useSquashy({ low: 0.8, wide: 0.28 });

  effect(() => {
    const node = trigNode();
    if (!node) return;
    return trigSq.bind(node);
  });

  const my = new Spring(-155, 380, 18);
  const sx = new Spring(1, 440, 14);
  const sy = new Spring(1, 440, 14);
  const rx = new Spring(0, 320, 13);
  const ry = new Spring(0, 340, 14);
  let seq = 0;
  let cancelOpen1: (() => void) | null = null;
  let cancelOpen2: (() => void) | null = null;
  let cancelClose: (() => void) | null = null;
  let cancelDrain: (() => void) | null = null;

  const cancelTimers = () => {
    cancelOpen1?.();
    cancelOpen1 = null;
    cancelOpen2?.();
    cancelOpen2 = null;
    cancelClose?.();
    cancelClose = null;
    cancelDrain?.();
    cancelDrain = null;
  };

  cleanup(cancelTimers);

  const wake = useSakugaFrame((dt) => {
    if (!visible()) return false;
    const y = my.step(dt);
    const xSc = sx.step(dt);
    const ySc = sy.step(dt);
    const tiltX = rx.step(dt);
    const tiltY = ry.step(dt);
    const settled =
      my.isSettled(0.1, 0.5) &&
      sx.isSettled(0.001, 0.01) &&
      sy.isSettled(0.001, 0.01) &&
      rx.isSettled(0.05, 0.1) &&
      ry.isSettled(0.05, 0.1);
    if (settled) {
      my.snap(my.to);
      sx.snap(sx.to);
      sy.snap(sy.to);
      rx.snap(rx.to);
      ry.snap(ry.to);
      modalTransform.set(
        `perspective(620px) translateY(${my.to.toFixed(2)}px) rotateX(${rx.to.toFixed(2)}deg) rotateY(${ry.to.toFixed(2)}deg) scale(${sx.to.toFixed(4)}, ${sy.to.toFixed(4)})`,
      );
      return false;
    }
    modalTransform.set(
      `perspective(620px) translateY(${y.toFixed(2)}px) rotateX(${tiltX.toFixed(2)}deg) rotateY(${tiltY.toFixed(2)}deg) scale(${xSc.toFixed(4)}, ${ySc.toFixed(4)})`,
    );
    return true;
  });

  const openDialog = () => {
    const n = ++seq;
    cancelTimers();
    if (activeBack) clearSakugaLayer(activeBack);
    if (activeFront) clearSakugaLayer(activeFront);
    internalOpen.set(true);
    visible.set(true);
    portalMounted.set(true);
    dismissing.set(false);
    my.snap(-165);
    my.to = 0;
    sx.snap(0.76);
    sy.snap(1.36);
    rx.snap(14);
    sx.to = 1;
    sy.to = 1;
    rx.to = 0;
    wake();
    props.onOpen?.();

    cancelOpen1 = later(24, () => {
      cancelOpen1 = null;
      if (n !== seq) return;
      const back = activeBack;
      const front = activeFront;
      const node = modalNode();
      if (back) {
        const cb = atInLayer(node, back);
        if (cb.valid && cb.w > 0) {
          smearTrail(cb.x, cb.y - 122, 134, 96, {
            dir: 1,
            tail: 196,
            travel: 76,
            life: 0.145,
            vertical: true,
            layer: back,
          });
        }
      }
      if (front) {
        const cf = atInLayer(node, front);
        if (cf.valid && cf.w > 0) {
          sfx("hyun", cf.x - 102, cf.y - 118, { size: 104, rot: -0.14, life: 0.14, layer: front });
        }
      }
      triggerHaptic("light");
    });

    cancelOpen2 = later(145, () => {
      cancelOpen2 = null;
      if (n !== seq) return;
      sx.x = 1.24;
      sy.x = 0.72;
      rx.x = -12;
      wake();
      const back = activeBack;
      const front = activeFront;
      const node = modalNode();
      if (front) {
        const cf = atInLayer(node, front);
        if (cf.valid && cf.w > 0) {
          const baseY = cf.y + cf.h * 0.45;
          groundSlamSmoke(cf.x, baseY, { halfW: 122, height: 142, life: 0.4, bolts: true, layer: front });
          yutaponCubes(cf.x, baseY, { n: 6, speed: 210, size: 11, life: 0.56, layer: front });
          sfx("zudon", cf.x, cf.y - 160, { size: 156, rot: -0.06, life: 0.38, layer: front });
        }
      }
      if (back) {
        const cb = atInLayer(node, back);
        if (cb.valid && cb.w > 0) {
          groundSlamSmoke(cb.x, cb.y + cb.h * 0.45 - 6, {
            halfW: 108,
            height: 126,
            life: 0.36,
            bolts: false,
            layer: back,
          });
        }
      }
      triggerHaptic("heavy");
    });
  };

  const closeDialog = () => {
    if (!visible() || dismissing()) return;
    const n = ++seq;
    cancelTimers();
    const back = activeBack;
    const front = activeFront;
    const c = front ? atInLayer(modalNode(), front) : { x: 0, y: 0, w: 0, h: 0, valid: false };
    if (c.w > 0 && c.h > 0) {
      drainSize.set({ w: c.w, h: c.h });
    }
    dismissing.set(true);
    if (front && c.valid && c.w > 0) {
      dialogZipDismiss(c.x, c.y + 4, {
        bladeW: 54,
        bladeH: 124,
        tailH: 144,
        life: 0.36,
        layer: front,
      });
      sfx("shu", c.x + 86, c.y - 10, { size: 96, rot: -0.06, life: 0.36, layer: front });
    }
    triggerHaptic("medium");
    cancelClose = later(250, () => {
      cancelClose = null;
      if (n !== seq) return;
      dismissing.set(false);
      visible.set(false);
      internalOpen.set(false);
      props.onClose?.();
      const layersToDrain = [front, back].filter((l): l is SakugaLayer => l !== null);
      cancelDrain = waitSakugaLayersDrain(layersToDrain, 170, () => {
        cancelDrain = null;
        if (n === seq && !visible()) portalMounted.set(false);
      });
    });
  };

  cleanup(
    onBack(() => {
      if (visible() && !dismissing()) {
        closeDialog();
        return true;
      }
      return false;
    }),
  );

  return (
    <View style={props.style} testID={props.testID}>
      <View
        ref={trigNode}
        role="button"
        focusable
        accessibilityLabel={props.triggerLabel ?? "Open Modal Dialog"}
        onPointerDown={() => trigSq.press()}
        onPointerUp={() => trigSq.release()}
        onPointerLeave={() => trigSq.release()}
        onClick={openDialog}
        style={{
          paddingTop: 11,
          paddingBottom: 11,
          paddingLeft: 18,
          paddingRight: 18,
          borderWidth: sakugaTokens().borderWidth,
          borderStyle: "solid",
          borderColor: sakugaTokens().ink,
          borderRadius: 14,
          backgroundColor: sakugaTokens().card,
          boxShadow: sakugaTokens().shadow,
          cursor: "pointer",
        }}
      >
        <Text
          value={props.triggerLabel ?? "Drop Modal"}
          style={{ fontSize: 15, fontWeight: "800", color: sakugaTokens().ink }}
        />
      </View>

      <SakugaPortal when={portalMounted()}>
        {() => {
          const { back, front } = useSakugaLayers();
          activeBack = back;
          activeFront = front;
          cleanup(() => {
            if (activeBack === back) activeBack = null;
            if (activeFront === front) activeFront = null;
          });
          const interactive = () => visible() && !dismissing();
          return (
            <View
              pointerEvents={interactive() ? "auto" : "none"}
              onClick={interactive() ? closeDialog : undefined}
              style={{
                position: "absolute",
                top: 0,
                right: 0,
                bottom: 0,
                left: 0,
                backgroundColor: dismissing()
                  ? "rgba(29, 26, 74, 0.08)"
                  : visible()
                    ? "rgba(29, 26, 74, 0.28)"
                    : "transparent",
                alignItems: "center",
                justifyContent: "center",
              }}
            >
              <SakugaLayerHost back={back} front={front} pad={MODAL_PAD}>
                <If
                  when={interactive()}
                  else={<View pointerEvents="none" style={{ width: drainSize().w, height: drainSize().h }} />}
                >
                  <View
                    ref={modalNode}
                    role="dialog"
                    onClick={(e) => e.stopPropagation()}
                    onKeyDown={(e) => {
                      if (e.key === "Escape") closeDialog();
                    }}
                    style={{
                      width: 310,
                      padding: 20,
                      gap: 12,
                      borderWidth: sakugaTokens().borderWidth,
                      borderStyle: "solid",
                      borderColor: sakugaTokens().ink,
                      borderRadius: 18,
                      backgroundColor: sakugaTokens().card,
                      boxShadow: sakugaTokens().shadow,
                      transform: skTransform(modalTransform()),
                    }}
                  >
                    <Text
                      value={props.heading ?? "Impact Confirmed"}
                      style={{ fontSize: 19, fontWeight: "900", color: sakugaTokens().ink }}
                    />
                    <If
                      when={props.children !== undefined}
                      else={
                        <Text
                          value={
                            props.body ??
                            "Sky-dropped into a Yoshinari smoke crater. Dismiss to zip upward as a 3D blade vortex."
                          }
                          style={{
                            fontSize: 14,
                            fontWeight: "600",
                            lineHeight: 20,
                            color: sakugaTokens().dim,
                          }}
                        />
                      }
                    >
                      {props.children}
                    </If>
                    <View style={{ flexDirection: "row", justifyContent: "flex-end", gap: 8, marginTop: 4 }}>
                      <View
                        role="button"
                        focusable
                        onClick={closeDialog}
                        style={{
                          paddingTop: 8,
                          paddingBottom: 8,
                          paddingLeft: 16,
                          paddingRight: 16,
                          borderWidth: 2.6,
                          borderStyle: "solid",
                          borderColor: sakugaTokens().ink,
                          borderRadius: 11,
                          backgroundColor: sakugaTokens().acc,
                          cursor: "pointer",
                        }}
                      >
                        <Text
                          value="Dismiss ↑"
                          style={{ fontSize: 13.5, fontWeight: "800", color: "#ffffff" }}
                        />
                      </View>
                    </View>
                  </View>
                </If>
              </SakugaLayerHost>
            </View>
          );
        }}
      </SakugaPortal>
    </View>
  );
}
