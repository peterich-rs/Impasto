import { cleanup, signal, type Accessor, type GestureEvent, type PointerEvent } from "impasto";
import { createSpring } from "./spring";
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
  scaleX: Accessor<number>;
  scaleY: Accessor<number>;
  translateX: Accessor<number>;
  translateY: Accessor<number>;
  pointerX: Accessor<number>;
  pointerY: Accessor<number>;
  glow: Accessor<number>;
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
 * Spring-driven elastic hover/press and drag-stretch physics calibrated to
 * `MOTION_SPEC` (`hover 1.01`, `press 0.985`, `iconHover 1.04`, `iconPress 0.96`),
 * locking scale to `1.0` when `reducedMotion` is active.
 */
export function createPressController(options: PressOptions = {}): PressController {
  const pressed = signal(false);
  const hovered = signal(false);
  const scaleX = signal(1);
  const scaleY = signal(1);
  const translateX = signal(0);
  const translateY = signal(0);
  const pointerX = signal(0.5);
  const pointerY = signal(0.5);
  const glow = signal(0);

  const reduced = () => Boolean(options.reducedMotion?.());
  const hoverTargetScale = () => (reduced() ? 1 : (options.hoverScale ?? MOTION_SPEC.hover.scale));
  const pressTargetScale = (feel: PressFeel) =>
    reduced() ? 1 : (options.pressScale ?? feel.pressScale);

  const sxSpring = createSpring(1, ...POINTER_FEEL.press, (v) => scaleX.set(v), options.reducedMotion);
  const sySpring = createSpring(1, ...POINTER_FEEL.press, (v) => scaleY.set(v), options.reducedMotion);
  const txSpring = createSpring(0, ...POINTER_FEEL.press, (v) => translateX.set(v), options.reducedMotion);
  const tySpring = createSpring(0, ...POINTER_FEEL.press, (v) => translateY.set(v), options.reducedMotion);
  const glowSpring = createSpring(0, 480, 34, (v) => glow.set(v), options.reducedMotion);

  let activePointer: {
    id: number;
    startSceneX: number;
    startSceneY: number;
    width: number;
    height: number;
    feel: typeof POINTER_FEEL;
    stretch: boolean;
  } | null = null;
  let keyTimer: ReturnType<typeof setTimeout> | null = null;

  const isEnabled = () => (options.active?.() ?? true) && !(options.disabled?.() ?? false);

  const setTarget = (
    sx: number,
    sy: number,
    tx: number,
    ty: number,
    g: number,
    tune: readonly [number, number],
  ) => {
    const finalSx = reduced() ? 1 : sx;
    const finalSy = reduced() ? 1 : sy;
    const finalTx = reduced() ? 0 : tx;
    const finalTy = reduced() ? 0 : ty;
    sxSpring.tune(tune[0], tune[1]);
    sySpring.tune(tune[0], tune[1]);
    txSpring.tune(tune[0], tune[1]);
    tySpring.tune(tune[0], tune[1]);
    sxSpring.set(finalSx);
    sySpring.set(finalSy);
    txSpring.set(finalTx);
    tySpring.set(finalTy);
    glowSpring.set(g);
  };

  const restScale = () => (hovered() && isEnabled() ? hoverTargetScale() : 1);

  const releaseAll = () => {
    activePointer = null;
    if (keyTimer !== null) {
      clearTimeout(keyTimer);
      keyTimer = null;
    }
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
    if (keyTimer !== null) {
      clearTimeout(keyTimer);
      keyTimer = null;
    }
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
    const ps = pressTargetScale(POINTER_FEEL);
    pointerX.set(0.5);
    pointerY.set(0.5);
    pressed.set(true);
    setTarget(ps, ps, 0, 0, 1, POINTER_FEEL.press);
    if (keyTimer !== null) clearTimeout(keyTimer);
    keyTimer = setTimeout(() => {
      keyTimer = null;
      if (!activePointer) {
        pressed.set(false);
        const r = restScale();
        setTarget(r, r, 0, 0, 0, POINTER_FEEL.release);
      }
    }, HELD_MS);
  };

  cleanup(() => {
    if (keyTimer !== null) clearTimeout(keyTimer);
    sxSpring.stop();
    sySpring.stop();
    txSpring.stop();
    tySpring.stop();
    glowSpring.stop();
  });

  return {
    pressed,
    hovered,
    scaleX: () => (reduced() ? 1 : scaleX()),
    scaleY: () => (reduced() ? 1 : scaleY()),
    translateX: () => (reduced() ? 0 : translateX()),
    translateY: () => (reduced() ? 0 : translateY()),
    pointerX,
    pointerY,
    glow,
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
