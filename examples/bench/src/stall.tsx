import { mount } from "impasto";
import { MotionLab } from "./motion-lab";

function block(durationMs: number) {
  // The scheduler clock only advances between turns. Use wall time inside this callback.
  const end = Date.now() + durationMs;
  while (Date.now() < end) {}
}

mount(() => <MotionLab block={block} />);
