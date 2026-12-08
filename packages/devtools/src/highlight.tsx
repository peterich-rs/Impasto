import { Stack, View } from "impasto";

export type HighlightBox = { x: number; y: number; w: number; h: number; color: string };

export function HighlightLayer(props: { boxes: HighlightBox[] }) {
  return <Stack class="absolute inset-0" pointerEvents="none">
    <Each of={props.boxes}>{box => <View class="absolute border-2"
      style={{ left: box().x, top: box().y, width: box().w, height: box().h, borderColor: box().color }} />}
    </Each>
  </Stack>;
}
