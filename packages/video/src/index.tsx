export { createPlayer as createVideoPlayer } from "@impasto/video/native";
export type { VideoPlayer } from "@impasto/video/native";
export type { MediaSource as VideoSource, MediaMetadata as VideoMetadata, PlaybackEvent as VideoEvent, PlayerOptions as VideoOptions } from "@impasto/media-session";

import { Image, type ImageProps } from "impasto";
import type { VideoPlayer } from "@impasto/video/native";

export function VideoView(props: Omit<ImageProps, "source"> & { player: VideoPlayer }) {
  return <Image {...props} source={`external:${props.player.textureKey()}`} />;
}
