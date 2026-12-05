import { Image, View, type Node, type ViewProps } from "impasto";
import type { CameraSession } from "@impasto/camera/native";
import { mapPreviewPointToFrameUv, type CameraContentMode } from "./geometry";

export { openCamera, type CameraSession, type Facing, type CapturedPhoto } from "@impasto/camera/native";
export { mapPreviewPointToFrameUv, type CameraContentMode } from "./geometry";

export interface CameraPreviewProps extends Pick<ViewProps, "style" | "class" | "classList"> {
  session: CameraSession;
  contentMode?: CameraContentMode;
  tapToFocus?: boolean;
  onFocusPoint?: (point: { viewX: number; viewY: number; u: number; v: number }) => void;
  onFocusError?: (error: unknown) => void;
}

export function CameraPreview(props: CameraPreviewProps) {
  let preview: Node | undefined;
  return (
    <View ref={node => { preview = node; }} style={props.style ?? { width: "100%", height: "100%" }} class={props.class} classList={props.classList}
      onClick={(event: { localX: number; localY: number }) => {
        if (!preview || (!props.tapToFocus && !props.onFocusPoint)) return;
        const { width, height } = preview.rect();
        const metrics = props.session.frameMetrics();
        const point = mapPreviewPointToFrameUv(
          { width, height },
          { width: metrics.displayWidth, height: metrics.displayHeight, pixelAspectRatio: metrics.pixelAspectRatio },
          props.contentMode ?? "cover", { x: event.localX, y: event.localY },
        );
        if (point) {
          props.onFocusPoint?.({ viewX: event.localX, viewY: event.localY, ...point });
          if (props.tapToFocus) void props.session.focusAtFrameUv(point.u, point.v).catch(error => props.onFocusError?.(error));
        }
      }}>
      <Image source={`external:${props.session.textureKey()}`}
        style={{ width: "100%", height: "100%" }} objectFit={props.contentMode ?? "cover"} />
    </View>
  );
}
