import type { MediaPlayer, PlayerOptions } from "@impasto/media-session";
export interface VideoPlayer extends MediaPlayer { textureKey(): string }
export async function createPlayer(_options?: PlayerOptions): Promise<VideoPlayer> { throw new Error("Video playback requires a native host"); }
