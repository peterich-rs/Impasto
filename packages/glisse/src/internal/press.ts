import {
  cleanup,
  signal,
  type Accessor,
  type AnimationHandle,
  type Dispose,
  type GestureEvent,
  type MotionValue,
  type Node,
  type PointerEvent,
} from "impasto";
import { bindMotion, delay, motionValue, parallel, play, sequence, spring } from "impasto/motion";
import { MOTION_SPEC } from "./tokens";

interface PressFeel {
  readonly pressScale: number;
  readonly press: readonly [number, number];
  readonly release: readonly [number, number];
}

const POINTER_FEEL: PressFeel = {
  pressScale: MOTION_SPEC.press.scale,
  press: [580, 42],
  release: [360, 32],
};

const TOUCH_FEEL: PressFeel = {
  pressScale: 0.975,
  press: [540, 36],
  release: [280, 22],
};

const HELD_MS = 120;

export interface PressOptions {
  active?: Accessor<boolean>;
  disabled?: Accessor<boolean>;
  stretch?: Accessor<boolean>;
  size?: Accessor<{ width: number; height: number }>;
  hoverScale?: number;
  pressScale?: number;
  reducedMotion?: Accessor<boolean>;
}

export interface PressController {
  pressed: Accessor<boolean>;
  hovered: Accessor<boolean>;
  pointerX: Accessor<number>;
  pointerY: Accessor<number>;
  readonly scaleX: MotionValue;
  readonly scaleY: MotionValue;
  readonly translateX: MotionValue;
  readonly translateY: MotionValue;
  readonly glow: MotionValue;
  bindTransform: (node: Node) => Dispose;
  onHover: () => void;
  onLeave: () => void;
  onPointerDown: (event: PointerEvent) => void;
  onPointerMove: (event: PointerEvent) => void;
  onPointerUp: (event: PointerEvent) => void;
  onPointerCancel: (event: PointerEvent) => void;
  onPress: () => void;
  onRelease: () => void;
  triggerKeyPress: () => void;
}

/**
 * Native `MotionGraph` + `MotionTimeline` hover/press and drag-stretch controller calibrated to
 * `MOTION_SPEC` (`hover 1.01`, `press 0.985`, `iconHover 1.04`, `iconPress 0.96`).
 * Zero per-frame JS callbacks; binds transforms and Liquid Glass `uniform:22` press glow off-thread.
 */
export function createPressController(options: PressOptions = {}): PressController {
  const pressed = signal(false);
  const hovered = signal(false);
  const pointerX = signal(0.5);
  const pointerY = signal(0.5);

  const scaleX = motionValue(1);
  const scaleY = motionValue(1);
  const translateX = motionValue(0);
  const translateY = motionValue(0);
  const glow = motionValue(0);

  const reduced = () => Boolean(options.reducedMotion?.());
  const hoverTargetScale = () => (reduced() ? 1 : (options.hoverScale ?? MOTION_SPEC.hover.scale));
  const pressTargetScale = (feel: PressFeel) =>
    reduced() ? 1 : (options.pressScale ?? feel.pressScale);

  let activePointer: {
    id: number;
    startSceneX: number;
    startSceneY: number;
    width: number;
    height: number;
    feel: typeof POINTER_FEEL;
    stretch: boolean;
  } | null = null;
  let activeHandle: AnimationHandle | null = null;
  let boundUnbind: Dispose | null = null;

  const isEnabled = () => (options.active?.() ?? true) && !(options.disabled?.() ?? false);

  const stopActive = () => {
    if (activeHandle) {
      const h = activeHandle;
      activeHandle = null;
      h.stop();
    }
  };

  const setTarget = (
    sx: number,
    sy: number,
    tx: number,
    ty: number,
    g: number,
    tune: readonly [number, number],
  ) => {
    const isReduced = reduced();
    const finalSx = isReduced ? 1 : sx;
    const finalSy = isReduced ? 1 : sy;
    const finalTx = isReduced ? 0 : tx;
    const finalTy = isReduced ? 0 : ty;
    stopActive();
    if (isReduced) {
      scaleX.set(finalSx);
      scaleY.set(finalSy);
      translateX.set(finalTx);
      translateY.set(finalTy);
      glow.set(g);
      return;
    }
    const [stiffness, damping] = tune;
    activeHandle = play(
      parallel(
        spring(scaleX, finalSx, { stiffness, damping }),
        spring(scaleY, finalSy, { stiffness, damping }),
        spring(translateX, finalTx, { stiffness, damping }),
        spring(translateY, finalTy, { stiffness, damping }),
        spring(glow, g, { stiffness: 480, damping: 34 }),
      ),
    );
  };

  const restScale = () => (hovered() && isEnabled() ? hoverTargetScale() : 1);

  const releaseAll = () => {
    activePointer = null;
    pressed.set(false);
    const r = restScale();
    setTarget(r, r, 0, 0, 0, POINTER_FEEL.release);
  };

  const updatePointerSpot = (event: GestureEvent, width: number, height: number) => {
    if (width > 0 && height > 0) {
      pointerX.set(Math.max(0, Math.min(1, event.localX / width)));
      pointerY.set(Math.max(0, Math.min(1, event.localY / height)));
    }
  };

  const onHover = () => {
    hovered.set(true);
    if (!isEnabled() || pressed() || activePointer) return;
    const hs = hoverTargetScale();
    setTarget(hs, hs, 0, 0, 0, [520, 38]);
  };

  const onLeave = () => {
    hovered.set(false);
    if (!pressed() && !activePointer) {
      setTarget(1, 1, 0, 0, 0, POINTER_FEEL.release);
    }
  };

  const onPointerDown = (event: PointerEvent) => {
    if (!isEnabled()) return;
    if (event.pointerType === "mouse" && event.button !== 0) return;
    const sz = options.size?.() ?? { width: 80, height: 40 };
    const w = Math.max(sz.width, 1);
    const h = Math.max(sz.height, 1);
    const feel = event.pointerType === "mouse" ? POINTER_FEEL : TOUCH_FEEL;
    activePointer = {
      id: event.pointerId,
      startSceneX: event.sceneX,
      startSceneY: event.sceneY,
      width: w,
      height: h,
      feel,
      stretch: options.stretch?.() ?? true,
    };
    pressed.set(true);
    updatePointerSpot(event, w, h);
    const ps = pressTargetScale(feel);
    setTarget(ps, ps, 0, 0, 1, feel.press);
  };

  const onPointerMove = (event: PointerEvent) => {
    if (!activePointer || event.pointerId !== activePointer.id) return;
    updatePointerSpot(event, activePointer.width, activePointer.height);
    const dx = event.sceneX - activePointer.startSceneX;
    const dy = event.sceneY - activePointer.startSceneY;
    const ps = pressTargetScale(activePointer.feel);
    if (!activePointer.stretch || reduced()) {
      setTarget(ps, ps, 0, 0, 1, activePointer.feel.press);
      return;
    }
    const pull = (delta: number, reach: number) =>
      Math.sign(delta) * reach * (1 - 1 / ((Math.abs(delta) * 0.14) / reach + 1));
    const tx = pull(dx, 6);
    const ty = pull(dy, 5);
    const sx = ps * (1 + ((Math.abs(tx) - Math.abs(ty) * 0.4) / Math.max(activePointer.width, 24)) * 0.18);
    const sy = ps * (1 + ((Math.abs(ty) - Math.abs(tx) * 0.4) / Math.max(activePointer.height, 24)) * 0.18);
    setTarget(sx, sy, tx, ty, 1, activePointer.feel.press);
  };

  const onPointerUp = (event: PointerEvent) => {
    if (!activePointer || event.pointerId !== activePointer.id) return;
    const feel = activePointer.feel;
    activePointer = null;
    pressed.set(false);
    const r = restScale();
    setTarget(r, r, 0, 0, 0, feel.release);
  };

  const onPointerCancel = (event: PointerEvent) => {
    if (!activePointer || event.pointerId !== activePointer.id) return;
    releaseAll();
  };

  const onPress = () => {
    if (!isEnabled() || activePointer) return;
    const ps = pressTargetScale(POINTER_FEEL);
    pressed.set(true);
    setTarget(ps, ps, 0, 0, 1, POINTER_FEEL.press);
  };

  const onRelease = () => {
    if (activePointer) return;
    pressed.set(false);
    const r = restScale();
    setTarget(r, r, 0, 0, 0, POINTER_FEEL.release);
  };

  const triggerKeyPress = () => {
    if (!isEnabled() || activePointer) return;
    pointerX.set(0.5);
    pointerY.set(0.5);
    pressed.set(true);
    stopActive();
    if (reduced()) {
      pressed.set(false);
      return;
    }
    const ps = pressTargetScale(POINTER_FEEL);
    const r = restScale();
    const [pk, pd] = POINTER_FEEL.press;
    const [rk, rd] = POINTER_FEEL.release;
    const handle = play(
      sequence(
        parallel(
          spring(scaleX, ps, { stiffness: pk, damping: pd }),
          spring(scaleY, ps, { stiffness: pk, damping: pd }),
          spring(glow, 1, { stiffness: 480, damping: 34 }),
        ),
        delay(HELD_MS),
        parallel(
          spring(scaleX, r, { stiffness: rk, damping: rd }),
          spring(scaleY, r, { stiffness: rk, damping: rd }),
          spring(glow, 0, { stiffness: 480, damping: 34 }),
        ),
      ),
    );
    activeHandle = handle;
    void handle.finished.then(() => {
      if (activeHandle === handle) activeHandle = null;
      if (!activePointer) pressed.set(false);
    });
  };

  const bindTransform = (node: Node): Dispose => {
    if (boundUnbind) {
      boundUnbind();
      boundUnbind = null;
    }
    boundUnbind = bindMotion(node, {
      scaleX,
      scaleY,
      translateX,
      translateY,
    });
    return () => {
      if (boundUnbind) {
        boundUnbind();
        boundUnbind = null;
      }
    };
  };

  cleanup(() => {
    stopActive();
    if (boundUnbind) {
      boundUnbind();
      boundUnbind = null;
    }
    scaleX.dispose();
    scaleY.dispose();
    translateX.dispose();
    translateY.dispose();
    glow.dispose();
  });

  return {
    pressed,
    hovered,
    pointerX,
    pointerY,
    scaleX,
    scaleY,
    translateX,
    translateY,
    glow,
    bindTransform,
    onHover,
    onLeave,
    onPointerDown,
    onPointerMove,
    onPointerUp,
    onPointerCancel,
    onPress,
    onRelease,
    triggerKeyPress,
  };
}
