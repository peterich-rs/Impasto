import { View } from "@impasto/solid-ui";
import { SplitPane } from "@impasto/solid-ui/primitives";
import { useTokens } from "../theme/tokens";

export function SplitHandle(props: { vertical?: boolean; resize: (delta: number) => void }) {
  const c = useTokens();
  return <SplitPane.Handle
    accessibilityLabel={props.vertical ? "Resize inspector" : "Resize console"}
    orientation={props.vertical ? "horizontal" : "vertical"}
    onResizeBy={delta => props.resize(-delta)}
    style={{ width: props.vertical ? 5 : "100%", height: props.vertical ? "100%" : 5,
      alignItems: "center", justifyContent: "center" }}>
    <View style={{ width: props.vertical ? 1 : "100%", height: props.vertical ? "100%" : 1,
      backgroundColor: c().border, _groupHover: {backgroundColor: c().accent}, _groupActive: {backgroundColor: c().accent} }} />
  </SplitPane.Handle>;
}
