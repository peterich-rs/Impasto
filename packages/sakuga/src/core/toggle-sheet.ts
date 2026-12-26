// 43-frame painted Sakuga Toggle sprite sheet (8 columns x 6 rows, 300x325 per frame, 30fps).
// Apps using the default SakugaToggle sheet stage `packages/sakuga/assets/toggle-frames.webp`
// under `assets/toggle-frames.webp` (or pass a custom `spriteSheet` prop).
import type { ImageAsset } from "impasto";

export const TOGGLE_FRAME_COUNT = 43;
export const TOGGLE_FPS = 30;
export const TOGGLE_FRAME_WIDTH = 300;
export const TOGGLE_FRAME_HEIGHT = 325;
export const TOGGLE_SHEET_COLS = 8;
export const TOGGLE_SPRITE_SHEET_URI = "asset:toggle-frames.webp";
export const TOGGLE_SPRITE_SHEET: ImageAsset = Object.freeze({
  uri: TOGGLE_SPRITE_SHEET_URI,
  width: TOGGLE_SHEET_COLS * TOGGLE_FRAME_WIDTH,
  height: 6 * TOGGLE_FRAME_HEIGHT,
  scales: Object.freeze([1]),
});
