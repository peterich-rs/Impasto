import { mockPlayback } from "@impasto/media-session/testing";
import type { MediaMetadata } from "@impasto/media-session";

export function mockAudioPlayer(metadata?: MediaMetadata) {
  const playback = mockPlayback(metadata);
  return { playback, player: playback.player };
}
