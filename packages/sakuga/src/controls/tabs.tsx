import {
  type AnimationHandle,
  type Child,
  type Node,
  Text,
  View,
  add,
  bindMotion,
  cleanup,
  effect,
  flush,
  motionValue,
  multiply,
  parallel,
  play,
  signal,
  spring,
  subtract,
  untracked,
  type StyleProp,
  type ViewStyle,
} from "impasto";
import {
  SakugaLocalCanvas,
  type SakugaPad,
  atInLayer,
  createSakugaSpring,
  estimateSpringArrivalMs,
  getEffectiveStiffnessScale,
  isCalm,
  later,
  lines,
  puff,
  sakugaTokens,
  sampleDampedSpring,
  ticks,
  triggerHaptic,
  useSakugaFrontLayer,
} from "../core/index.ts";

export interface SakugaTabItem {
  value: string;
  label: string;
}

export interface SakugaTabsProps {
  items?: readonly SakugaTabItem[];
  selected?: number;
  defaultSelected?: number;
  label?: string;
  onChange?: (index: number, item: SakugaTabItem) => void;
  testID?: string;
  style?: StyleProp<ViewStyle>;
}

const DEFAULT_TABS: readonly SakugaTabItem[] = [
  { value: "home", label: "Home" },
  { value: "profile", label: "Profile" },
  { value: "settings", label: "Settings" },
];

const CAP_W = 14;
const MAX_STRETCH = 46;
const OVERLAP = 0.5;
const TABS_PAD: SakugaPad = { top: 150, right: 170, bottom: 130, left: 170 };

export function SakugaTabs(props: SakugaTabsProps): Child {
  const items = () => props.items ?? DEFAULT_TABS;
  const internal = signal(untracked(() => props.defaultSelected ?? props.selected ?? 0));
  const selectedIdx = () => {
    const list = items();
    if (list.length === 0) return 0;
    const raw = props.selected !== undefined ? props.selected : internal();
    return Math.max(0, Math.min(list.length - 1, raw));
  };

  const front = useSakugaFrontLayer();
  const barNode = signal<Node | null>(null);
  const indWrapNode = signal<Node | null>(null);
  const indLeftNode = signal<Node | null>(null);
  const indMidNode = signal<Node | null>(null);
  const indRightNode = signal<Node | null>(null);
  const tabNodes = new Map<number, Node>();
  const initialized = signal(false);

  const xLead = motionValue(0);
  const xTrail = motionValue(0);
  const wBase = motionValue(72);
  const up = createSakugaSpring(0, 420, 13);

  const rawLag = subtract(xLead, xTrail);
  const lagRight = rawLag.clamp(0, MAX_STRETCH);
  const lagLeftNeg = rawLag.clamp(-MAX_STRETCH, 0);
  const lagLeft = multiply(lagLeftNeg, -1);
  const leftEff = subtract(xLead, lagRight);
  const baseRight = add(xLead, wBase);
  const rightEff = add(baseRight, lagLeft);
  const widthEff = subtract(rightEff, leftEff);
  const midX = add(leftEff, CAP_W - OVERLAP);
  const bodyScaleX = subtract(widthEff, (CAP_W - OVERLAP) * 2).clamp(0, 2000);
  const rightX = subtract(rightEff, CAP_W);

  let seq = 0;
  let lastIdx = untracked(() => selectedIdx());
  let slideHandle: AnimationHandle | null = null;
  let cancelArrive: (() => void) | null = null;
  let cancelSecondPuff: (() => void) | null = null;
  let leadFrom = 0;
  let leadTo = 0;
  let leadV0 = 0;
  let leadK = 320;
  let leadD = 23;
  let leadStartedMs = 0;

  const nowMs = () => (typeof performance !== "undefined" ? performance.now() : Date.now());

  const stopSlide = () => {
    if (slideHandle) {
      const h = slideHandle;
      slideHandle = null;
      h.stop();
    }
  };

  const cancelTimers = () => {
    if (cancelArrive) {
      cancelArrive();
      cancelArrive = null;
    }
    if (cancelSecondPuff) {
      cancelSecondPuff();
      cancelSecondPuff = null;
    }
  };

  cleanup(() => {
    stopSlide();
    cancelTimers();
    rightX.dispose();
    bodyScaleX.dispose();
    midX.dispose();
    widthEff.dispose();
    rightEff.dispose();
    baseRight.dispose();
    leftEff.dispose();
    lagLeft.dispose();
    lagLeftNeg.dispose();
    lagRight.dispose();
    rawLag.dispose();
    wBase.dispose();
    xTrail.dispose();
    xLead.dispose();
  });

  effect(() => {
    const node = indWrapNode();
    return node ? bindMotion(node, { translateY: up.value }) : undefined;
  });

  effect(() => {
    const node = indLeftNode();
    return node ? bindMotion(node, { translateX: leftEff }) : undefined;
  });

  effect(() => {
    const node = indMidNode();
    return node ? bindMotion(node, { translateX: midX, scaleX: bodyScaleX }) : undefined;
  });

  effect(() => {
    const node = indRightNode();
    return node ? bindMotion(node, { translateX: rightX }) : undefined;
  });

  const measureTab = (idx: number) => {
    const bar = barNode()?.sceneRect();
    const tab = tabNodes.get(idx)?.sceneRect();
    if (!bar || !tab) return null;
    return { left: tab.x - bar.x, width: tab.width };
  };

  const syncInitialTab = () => {
    if (initialized()) return;
    const m = measureTab(selectedIdx());
    if (m) {
      initialized.set(true);
      lastIdx = selectedIdx();
      xLead.set(m.left);
      xTrail.set(m.left);
      wBase.set(m.width);
      leadFrom = m.left;
      leadTo = m.left;
      leadV0 = 0;
    }
  };

  const animateTo = (clamped: number) => {
    const m = measureTab(clamped);
    const n = ++seq;
    cancelTimers();
    lastIdx = clamped;

    const curX = xLead.get();
    const curV = slideHandle
      ? sampleDampedSpring(
          leadFrom,
          leadV0,
          leadTo,
          leadK,
          leadD,
          Math.max(0, (nowMs() - leadStartedMs) / 1000),
        ).v
      : 0;
    const dir = m ? Math.sign(m.left - leadTo) || Math.sign(m.left - curX) || 1 : 1;

    stopSlide();

    if (isCalm()) {
      if (m) {
        xLead.set(m.left);
        xTrail.set(m.left);
        wBase.set(m.width);
        leadFrom = m.left;
        leadTo = m.left;
        leadV0 = 0;
      }
      up.snap(0);
      return;
    }

    if (m) {
      const km = getEffectiveStiffnessScale();
      const dm = Math.sqrt(km);
      leadFrom = curX;
      leadTo = m.left;
      leadV0 = curV;
      leadK = 320 * km;
      leadD = 23 * dm;
      leadStartedMs = nowMs();

      const handle = play(
        parallel(
          spring(xLead, m.left, { stiffness: 320 * km, damping: 23 * dm, velocity: curV }),
          spring(xTrail, m.left, { stiffness: 320 * km, damping: 23 * dm, delay: 18 }),
          spring(wBase, m.width, { stiffness: 320 * km, damping: 26 * dm }),
        ),
        { startPolicy: "absoluteTime" },
      );
      slideHandle = handle;
      void handle.finished.then(() => {
        if (slideHandle === handle) slideHandle = null;
      });

      const arriveMs = estimateSpringArrivalMs({
        from: curX,
        to: m.left,
        velocity: curV,
        stiffness: 320,
        damping: 23,
        stiffnessScale: km,
        threshold: 3,
      });
      const targetNode = tabNodes.get(clamped);
      const targetLocal = atInLayer(targetNode, front);

      cancelArrive = later(arriveMs, () => {
        cancelArrive = null;
        if (n !== seq) return;
        up.to(0, { from: -7 });
        const c = targetLocal.valid ? targetLocal : atInLayer(targetNode, front);
        if (c.valid) {
          ticks(c.x, c.y - c.h / 2 - 12, {
            dir: -Math.PI / 2,
            n: 3,
            r: 4,
            len: 15,
            fan: 0.5,
            life: 0.5,
            layer: front,
          });
          puff(c.x - dir * (c.w / 2 + 12), c.y - 6, {
            size: 9,
            n: 4,
            vx: -dir * 20,
            vy: -12,
            life: 0.7,
            layer: front,
          });
          cancelSecondPuff = later(90, () => {
            cancelSecondPuff = null;
            if (n !== seq) return;
            puff(c.x - dir * (c.w / 2 + 20), c.y + 14, {
              size: 6,
              n: 3,
              vx: -dir * 14,
              life: 0.55,
              layer: front,
            });
          });
          lines(c.x - dir * (c.w / 2), c.y, {
            n: 4,
            dir: dir > 0 ? Math.PI : 0,
            len: 34,
            spread: 10,
            layer: front,
          });
        }
        triggerHaptic("light");
      });
    }

    up.to(0, { from: -5 });
  };

  const go = (i: number) => {
    const list = items();
    if (list.length === 0) return;
    const clamped = Math.max(0, Math.min(list.length - 1, i));
    if (clamped === selectedIdx()) return;
    syncInitialTab();
    if (props.selected === undefined) {
      internal.set(clamped);
    }
    props.onChange?.(clamped, list[clamped]);
    flush();
  };

  const bw = () => sakugaTokens().borderWidth;

  const view = (
    <View
      ref={barNode}
      role="tablist"
      testID={props.testID}
      accessibilityLabel={props.label ?? "Tabs"}
      onLayout={initialized() ? undefined : syncInitialTab}
      style={[
        {
          position: "relative",
          flexDirection: "row",
          marginTop: 14,
          borderWidth: sakugaTokens().borderWidth,
          borderStyle: "solid",
          borderColor: sakugaTokens().ink,
          borderRadius: 12,
          backgroundColor: sakugaTokens().card,
          boxShadow: sakugaTokens().shadow,
        },
        props.style,
      ]}
    >
      {/* 3-slice raised sliding indicator */}
      <View
        ref={indWrapNode}
        pointerEvents="none"
        style={{
          position: "absolute",
          top: -11,
          bottom: -1,
          left: -sakugaTokens().borderWidth,
          right: 0,
        }}
      >
        <View
          ref={indLeftNode}
          testID={props.testID ? `${props.testID}-slice-left` : undefined}
          style={{
            position: "absolute",
            top: 0,
            bottom: 0,
            left: 0,
            width: CAP_W,
            borderTopWidth: bw(),
            borderLeftWidth: bw(),
            borderRightWidth: 0,
            borderBottomWidth: 0,
            borderStyle: "solid",
            borderColor: sakugaTokens().ink,
            borderTopLeftRadius: 13,
            backgroundColor: sakugaTokens().card,
          }}
        />
        <View
          ref={indMidNode}
          testID={props.testID ? `${props.testID}-slice-mid` : undefined}
          style={{
            position: "absolute",
            top: 0,
            bottom: 0,
            left: 0,
            width: 1,
            transformOrigin: "0% 50%",
            borderTopWidth: bw(),
            borderLeftWidth: 0,
            borderRightWidth: 0,
            borderBottomWidth: 0,
            borderStyle: "solid",
            borderColor: sakugaTokens().ink,
            backgroundColor: sakugaTokens().card,
          }}
        />
        <View
          ref={indRightNode}
          testID={props.testID ? `${props.testID}-slice-right` : undefined}
          style={{
            position: "absolute",
            top: 0,
            bottom: 0,
            left: 0,
            width: CAP_W,
            borderTopWidth: bw(),
            borderRightWidth: bw(),
            borderLeftWidth: 0,
            borderBottomWidth: 0,
            borderStyle: "solid",
            borderColor: sakugaTokens().ink,
            borderTopRightRadius: 13,
            backgroundColor: sakugaTokens().card,
          }}
        />
      </View>

      <Each of={items()} key={(it) => it.value}>
        {(item, index) => {
          const isSelected = () => index() === selectedIdx();
          return (
            <View
              ref={(node) => tabNodes.set(index(), node)}
              role="tab"
              focusable
              accessibilityLabel={item().label}
              accessibilityValue={isSelected() ? "selected" : "unselected"}
              onClick={() => go(index())}
              onKeyDown={(e) => {
                const len = items().length;
                if (e.key === "ArrowRight") {
                  e.preventDefault();
                  go((index() + 1) % len);
                } else if (e.key === "ArrowLeft") {
                  e.preventDefault();
                  go((index() - 1 + len) % len);
                }
              }}
              style={{
                paddingTop: 10,
                paddingBottom: 10,
                paddingLeft: 15,
                paddingRight: 15,
                borderLeftWidth: index() === 0 || isSelected() || index() - 1 === selectedIdx() ? 0 : 2.4,
                borderStyle: "solid",
                borderColor: sakugaTokens().ink,
                cursor: "pointer",
                transform: isSelected() ? "translateY(-5px)" : "none",
                transitionProperty: "transform",
                transitionDuration: "180ms",
              }}
            >
              <Text
                value={item().label}
                style={{
                  fontSize: 15,
                  fontWeight: isSelected() ? "800" : "600",
                  color: sakugaTokens().ink,
                }}
              />
            </View>
          );
        }}
      </Each>
      <SakugaLocalCanvas layer={front} pad={TABS_PAD} />
    </View>
  );

  // Registered after JSX so tab borderLeftWidth/fontWeight DOM updates flush before measureTab().
  effect(() => {
    const list = items();
    if (!initialized() || list.length === 0) return;
    const clamped = selectedIdx();
    if (clamped === lastIdx) return;
    animateTo(clamped);
  });

  return view;
}
