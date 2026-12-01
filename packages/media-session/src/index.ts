/** Policy used when another player or application owns audio focus. */
export type AudioFocusPolicy = "exclusive" | "mix" | "duck" | "none";
export interface PlayerOptions { focusPolicy?: AudioFocusPolicy }
export interface MediaSource { uri: string }
export interface MediaMetadata { durationMs?: number; width?: number; height?: number }
export type PlaybackState = "idle" | "loading" | "ready" | "playing" | "paused" | "buffering" | "ended" | "error";
export interface PlaybackEvent { state: PlaybackState; positionMs: number; durationMs?: number; error?: string }
export interface MediaPlayer {
  setSource(source: MediaSource): Promise<MediaMetadata>;
  play(): Promise<void>;
  pause(): Promise<void>;
  seek(positionMs: number): Promise<void>;
  setVolume(volume: number): Promise<void>;
  setRate(rate: number): Promise<void>;
  setLooping(looping: boolean): Promise<void>;
  watchEvents(signal?: AbortSignal): ReadableStream<PlaybackEvent>;
  close(): void;
}
