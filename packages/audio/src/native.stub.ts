import type { MediaPlayer, PlayerOptions } from "@impasto/media-session";
export type AudioPlayer = MediaPlayer;
export interface AudioSessionConfig { category: string; mixWithOthers?: boolean; duckOthers?: boolean }
export async function configureSession(_config: AudioSessionConfig): Promise<void> { throw new Error("Audio session requires a native host"); }
export async function createPlayer(_options?: PlayerOptions): Promise<AudioPlayer> { throw new Error("Audio playback requires a native host"); }
