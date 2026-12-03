import { type NodeHandle, type UIChildren } from "@impasto/solid-renderer";
import { SafeAreaView, type Edge } from "./SafeArea.tsx";
import { KeyboardAvoidingView } from "./KeyboardAvoidingView.tsx";
import type { ViewProps } from "./props.ts";
import { StyledView } from "./View.tsx";

export type ScaffoldProps = ViewProps & {
  header?: UIChildren;
  bottomBar?: UIChildren;
  floatingAction?: UIChildren;
  safeAreaEdges?: readonly Edge[];
  avoidKeyboard?: boolean;
};

export function Scaffold(props: ScaffoldProps): NodeHandle {
  return (
    <StyledView {...props} componentStyle={{ flex: 1, minWidth: 0, minHeight: 0 }}>
      <SafeAreaView style={{ flex: 1, minHeight: 0 }} edges={props.safeAreaEdges}>
        <KeyboardAvoidingView enabled={props.avoidKeyboard === true} style={{ flex: 1, minHeight: 0 }}>
          {props.header}
          <StyledView componentStyle={{ flex: 1, minHeight: 0, position: "relative" }}>
            {props.children}
            {props.floatingAction !== undefined && (
              <StyledView componentStyle={{ position: "absolute", bottom: 16, right: 16 }}>
                {props.floatingAction}
              </StyledView>
            )}
          </StyledView>
          {props.bottomBar}
        </KeyboardAvoidingView>
      </SafeAreaView>
    </StyledView>
  );
}
