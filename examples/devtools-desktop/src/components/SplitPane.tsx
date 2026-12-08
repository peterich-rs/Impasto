import { View } from "impasto";
import { SplitPane } from "./ui.tsx";

export function SplitHandle(props: { vertical?: boolean; resize: (delta: number) => void }) {
  return (
    <SplitPane.Handle
      accessibilityLabel={props.vertical ? "Resize inspector" : "Resize console"}
      orientation={props.vertical ? "horizontal" : "vertical"}
      onResizeBy={delta => props.resize(-delta)}
    >
      <View class={props.vertical ? "w-px h-full bg-border" : "h-px w-full bg-border"} />
    </SplitPane.Handle>
  );
}
