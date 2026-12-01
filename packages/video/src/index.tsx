export { createPlayer as createVideoPlayer } from "@impasto/video/native";
export type { VideoPlayer } from "@impasto/video/native";
export type { MediaSource as VideoSource, MediaMetadata as VideoMetadata, PlaybackEvent as VideoEvent, PlayerOptions as VideoOptions } from "@impasto/media-session";

import { ExternalTexture, type ExternalTextureProps } from "@impasto/solid-ui";
import type { VideoPlayer } from "@impasto/video/native";

export function VideoView(props: Omit<ExternalTextureProps, "name"> & { player: VideoPlayer }) {
  return <ExternalTexture {...props} name={props.player.textureKey()} />;
}
