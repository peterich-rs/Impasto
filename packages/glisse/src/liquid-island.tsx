import {
  Canvas,
  cleanup,
  effect,
  signal,
  split,
  View,
  type AnimationHandle,
  type Child,
  type Node,
  type Ref,
  type StyleProp,
  type ViewProps,
  type ViewStyle,
} from "impasto";
import { bindMotion, delay, motionValue, parallel, play, sequence, timing } from "impasto/motion";
import { invalidateCanvas } from "impasto/canvas";
import { forwardNodeRef, Glass } from "./glass";
import { createLayoutSpring } from "./internal/motion";
import { type FeatherGradientConfig } from "./internal/shader";
import {
  DARK_SURFACE_TOKENS,
  MOTION_SPEC,
  RADIUS,
  springParamsFromResponse,
  useGlisseTheme,
  WithinGlassContext,
} from "./internal/tokens";

export type IslandMode = "notch" | "pill";

export interface LiquidIslandShellProps extends ViewProps {
  /** `"notch"` hugs the top display edge with concave ears; `"pill"` floats below. */
  mode?: IslandMode;
  /** Expanded panel state vs collapsed dynamic pill/notch bar. */
  expanded?: boolean;
  /** Parametric top-to-bottom dark feather gradient (`liquid-glass.md §2.4`). */
  feather?: FeatherGradientConfig;
  /** Collapsed width (default `228`). */
  collapsedWidth?: number;
  /** Collapsed height (default `34`). */
  collapsedHeight?: number;
  /** Expanded width (default `360`). */
  expandedWidth?: number;
  /** Expanded height (default `152`). */
  expandedHeight?: number;
  children?: Child;
  ref?: Ref;
  style?: StyleProp<ViewStyle>;
}

const ADHESION_SPRING = springParamsFromResponse(
  MOTION_SPEC.liquidAdhesion.spring.response,
  MOTION_SPEC.liquidAdhesion.spring.dampingFraction,
);

/**
 * Top-mounted dual-morphology Dynamic Island (`liquid-glass.md §2.1, §2.4, §6.2` & `surfaces.md §1`).
 * Uses shell-splitting: native analytical `RoundedRectangle(26)` / `Capsule` carries `.clear`
 * Liquid Glass + parametric dark feather gradient, while an independent `#000000` vector `Canvas`
 * draws concave G2 notch ears and the Plateau-Rayleigh hyperbolic liquid bridge during transitions.
 */
export function LiquidIslandShell(props: LiquidIslandShellProps) {
  const [own, rest] = split(props, [
    "mode",
    "expanded",
    "feather",
    "collapsedWidth",
    "collapsedHeight",
    "expandedWidth",
    "expandedHeight",
    "children",
    "style",
    "ref",
  ]);
  const { reduceMotion, reduceTransparency } = useGlisseTheme();

  const targetMode = (): IslandMode => own.mode ?? "notch";
  const isExpanded = () => Boolean(own.expanded);

  // Morph progress: 0 = notch (topInset = 0), 1 = pill (floating topInset = 8)
  const morph = signal(targetMode() === "pill" ? 1 : 0);
  const contentNode = signal<Node | null>(null);
  let earCanvasNode: Node | null = null;
  const contentAlpha = motionValue(1);
  const contentShiftY = motionValue(0);

  let phaseHandle: AnimationHandle | null = null;
  let morphDelayTimer: ReturnType<typeof setTimeout> | null = null;

  const morphSpring = createLayoutSpring(
    targetMode() === "pill" ? 1 : 0,
    ...ADHESION_SPRING,
    (v) => {
      morph.set(Math.max(0, Math.min(1.06, v)));
      if (earCanvasNode) invalidateCanvas(earCanvasNode);
    },
    reduceMotion,
  );

  effect(() => {
    const node = contentNode();
    if (!node) return;
    const unbind = bindMotion(node, {
      opacity: contentAlpha,
      translateY: contentShiftY,
    });
    cleanup(unbind);
  });

  const clearPhases = () => {
    if (morphDelayTimer !== null) {
      clearTimeout(morphDelayTimer);
      morphDelayTimer = null;
    }
    if (phaseHandle) {
      phaseHandle.stop();
      phaseHandle = null;
    }
  };

  let prevMode: IslandMode = targetMode();
  effect(() => {
    const next = targetMode();
    if (next === prevMode) return;
    prevMode = next;
    const goal = next === "pill" ? 1 : 0;
    clearPhases();

    if (reduceMotion()) {
      morphSpring.set(goal, true);
      contentAlpha.set(1);
      contentShiftY.set(0);
      return;
    }

    // Native MotionTimeline choreography: fade/shift out -> hold during liquid bridge -> re-emerge.
    const shift = goal === 1 ? -3 : 3;
    phaseHandle = play(
      sequence(
        parallel(
          timing(contentAlpha, 0.12, { duration: 100, easing: "easeOut" }),
          timing(contentShiftY, shift, { duration: 100, easing: "easeOut" }),
        ),
        delay(320),
        parallel(
          timing(contentAlpha, 1, { duration: 200, easing: "easeOut" }),
          timing(contentShiftY, 0, { duration: 200, easing: "easeOut" }),
        ),
      ),
    );
    morphDelayTimer = setTimeout(() => {
      morphDelayTimer = null;
      morphSpring.set(goal);
    }, MOTION_SPEC.liquidAdhesion.shellStartDelay * 1000);
  });

  const cw = () => own.collapsedWidth ?? 228;
  const ch = () => own.collapsedHeight ?? 34;
  const ew = () => own.expandedWidth ?? 360;
  const eh = () => own.expandedHeight ?? 152;

  const widthGoal = () => (isExpanded() ? ew() : cw());
  const heightGoal = () => (isExpanded() ? eh() : ch());
  const shellW = signal(widthGoal());
  const shellH = signal(heightGoal());
  const wSpring = createLayoutSpring(widthGoal(), 320, 32, (v) => shellW.set(v), reduceMotion);
  const hSpring = createLayoutSpring(heightGoal(), 320, 32, (v) => shellH.set(v), reduceMotion);

  effect(() => {
    const wg = widthGoal();
    const hg = heightGoal();
    if (Math.abs(wSpring.target() - wg) > 0.5) wSpring.set(wg);
    if (Math.abs(hSpring.target() - hg) > 0.5) hSpring.set(hg);
  });

  cleanup(() => {
    clearPhases();
    morphSpring.stop();
    wSpring.stop();
    hSpring.stop();
    contentAlpha.dispose();
    contentShiftY.dispose();
  });

  const m = () => morph();
  const topOffset = () => Math.max(0, m() * 8);
  const cornerR = () => {
    if (isExpanded()) return RADIUS["4xl"]; // 26pt
    // Interpolate 13pt (notch collapsed) -> ch/2 (pill collapsed)
    const pillR = ch() * 0.5;
    return 13 + (pillR - 13) * Math.min(1, m());
  };

  // Plateau-Rayleigh adhesion progress u in [0, 1] across morph transition
  const bridgeActive = () => {
    const v = m();
    return v > 0.02 && v < MOTION_SPEC.liquidAdhesion.settleProgress;
  };

  const earLip = 12;
  const earVisible = () => m() < 0.85 || bridgeActive();

  return (
    <View
      {...rest}
      ref={(node) => forwardNodeRef(own.ref, node)}
      style={[
        {
          alignItems: "center",
          position: "relative",
          paddingTop: topOffset(),
        },
        own.style,
      ]}
    >
      {/* Independent black vector notch ears + Plateau-Rayleigh liquid bridge layer (Spec 2.1, 1.2) */}
      <If when={earVisible()}>
        <Canvas
          ref={(node) => {
            earCanvasNode = node;
          }}
          pointerEvents="none"
          style={{
            position: "absolute",
            top: 0,
            width: shellW() + earLip * 2,
            height: Math.max(cornerR() + 2, topOffset() + 26),
          }}
          draw={(ctx, bounds) => {
            const w = bounds.width;
            const curM = m();
            const curTop = Math.max(0, curM * 8);
            const bodyW = shellW();
            const bodyLeft = (w - bodyW) * 0.5;
            const bodyRight = bodyLeft + bodyW;
            ctx.clearRect(0, 0, w, bounds.height);
            ctx.fillStyle = DARK_SURFACE_TOKENS.islandSolidShell;

            // Concave G2 notch ears hugging the top display edge when curM is near 0
            if (curM < 0.55) {
              const earScale = Math.max(0, 1 - curM / 0.55);
              const r = earLip * earScale;
              const cornerFill = Math.min(cornerR(), shellH() * 0.5) * earScale;
              // Left ear
              ctx.beginPath();
              ctx.moveTo(bodyLeft - r, 0);
              ctx.lineTo(bodyLeft + cornerFill, 0);
              ctx.lineTo(bodyLeft + cornerFill, cornerFill);
              ctx.lineTo(bodyLeft, cornerFill);
              ctx.lineTo(bodyLeft, r);
              ctx.quadraticCurveTo(bodyLeft, 0, bodyLeft - r, 0);
              ctx.closePath();
              ctx.fill();

              // Right ear
              ctx.beginPath();
              ctx.moveTo(bodyRight + r, 0);
              ctx.lineTo(bodyRight - cornerFill, 0);
              ctx.lineTo(bodyRight - cornerFill, cornerFill);
              ctx.lineTo(bodyRight, cornerFill);
              ctx.lineTo(bodyRight, r);
              ctx.quadraticCurveTo(bodyRight, 0, bodyRight + r, 0);
              ctx.closePath();
              ctx.fill();
            }

            // Plateau-Rayleigh liquid neck bridge during notch <-> pill transition (u in [0.02, 0.96))
            const u = curM;
            const pinch = MOTION_SPEC.liquidAdhesion.pinchProgress;
            const settle = MOTION_SPEC.liquidAdhesion.settleProgress;
            if (u > 0.02 && u < settle && curTop > 0.4) {
              const cx = w * 0.5;
              if (u < pinch) {
                const pinchT = u / pinch;
                const neckHalf = Math.max(0.2, (bodyW * 0.16) * Math.pow(1 - pinchT, 1.35));
                const rootHalf = bodyW * 0.34 * (1 - pinchT * 0.35);
                ctx.beginPath();
                ctx.moveTo(cx - rootHalf, 0);
                ctx.lineTo(cx + rootHalf, 0);
                ctx.quadraticCurveTo(cx + neckHalf, curTop * 0.5, cx + rootHalf * 0.9, curTop + 2);
                ctx.lineTo(cx - rootHalf * 0.9, curTop + 2);
                ctx.quadraticCurveTo(cx - neckHalf, curTop * 0.5, cx - rootHalf, 0);
                ctx.closePath();
                ctx.fill();
              } else {
                const retractT = (u - pinch) / (settle - pinch);
                const dropH = Math.max(0, curTop * 0.42 * (1 - retractT));
                const dropW = Math.max(0, 14 * (1 - retractT));
                if (dropH > 0.3) {
                  // Top retracting meniscus
                  ctx.beginPath();
                  ctx.moveTo(cx - dropW, 0);
                  ctx.lineTo(cx + dropW, 0);
                  ctx.quadraticCurveTo(cx, dropH, cx - dropW, 0);
                  ctx.fill();
                  // Bottom retracting droplet on pill top
                  ctx.beginPath();
                  ctx.moveTo(cx - dropW * 0.9, curTop + 1);
                  ctx.lineTo(cx + dropW * 0.9, curTop + 1);
                  ctx.quadraticCurveTo(cx, curTop - dropH, cx - dropW * 0.9, curTop + 1);
                  ctx.fill();
                }
              }
            }
          }}
        />
      </If>

      {/* Analytical native RoundedRectangle / Capsule clear glass + parametric dark feather */}
      <Glass
        variant="clear"
        shape={!isExpanded() && targetMode() === "pill" ? "capsule" : "rounded"}
        borderRadius={cornerR()}
        separatesTint
        tint={reduceTransparency() ? DARK_SURFACE_TOKENS.islandSolidShell : "rgba(0, 0, 0, 0.12)"}
        solidFallback={DARK_SURFACE_TOKENS.islandSolidShell}
        feather={own.feather ?? { degree: 0.45, startOpacity: 1.0, floorOpacity: 0.18 }}
        bend={14}
        dispersion={0.48}
        rimShine={0.82}
        sheen={0.04}
        style={{
          width: shellW(),
          height: shellH(),
          overflow: "hidden",
          boxShadow: "0px 10px 30px rgba(0, 0, 0, 0.42)",
        }}
      >
        <WithinGlassContext.Provider value={() => false}>
          <View ref={contentNode} style={{ flex: 1 }}>
            {own.children}
          </View>
        </WithinGlassContext.Provider>
      </Glass>
    </View>
  );
}
