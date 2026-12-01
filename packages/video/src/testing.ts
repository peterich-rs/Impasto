import { mockPlayback } from "@impasto/media-session/testing";
import type { MediaMetadata } from "@impasto/media-session";

export function mockVideoPlayer(metadata?: MediaMetadata) {
  const playback = mockPlayback(metadata);
  const key = "mock_video_" + ++next;
  return { playback, player: { ...playback.player, textureKey: () => key } };
}
let next = 0;
