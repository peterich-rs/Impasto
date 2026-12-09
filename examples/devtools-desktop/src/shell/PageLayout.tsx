import { type Child, View } from "impasto";
import { Bar, Divider, Kbd, Label, Spacer, Tool } from "../components/ui";
import { SplitHandle } from "../components/SplitPane";
import { navLabel } from "../state/navigation";
import { useWorkspace } from "../state/workspace";

export function PageLayout(props: {
  title: string;
  subtitle?: string;
  status?: Child;
  actions?: Child;
  children?: Child;
  inspector?: Child | (() => Child);
  inspectorTitle?: string;
}) {
  const ws = useWorkspace();
  const origin = () => {
    const prev = ws.nav.previous();
    if (!prev || prev.kind === ws.page() || ws.nav.position().index === 0) return undefined;
    return prev;
  };
  return (
    <View class="flex-row flex-1 min-h-0 min-w-0 overflow-hidden">
      <View class="flex-col flex-1 min-h-0 min-w-0 bg-background overflow-hidden">
        <Bar>
          <If when={origin()}>
            {prev => (
              <Tool
                variant="outline"
                icon="left"
                label={navLabel(prev())}
                onClick={() => ws.nav.step(-1)}
              />
            )}
          </If>
          <View class="flex-row items-baseline gap-2 min-w-0">
            <Label size={16} weight={600}>{props.title}</Label>
            <If when={props.subtitle}>
              {sub => <Label size={11} subtle>{sub()}</Label>}
            </If>
          </View>
          {props.status}
          <Spacer />
          {props.actions}
        </Bar>
        <Divider />
        {props.children}
      </View>
      <If when={ws.inspector()}>
        <SplitHandle
          vertical
          resize={delta => ws.setInspectorWidth(value => Math.min(560, Math.max(256, value + delta)))}
        />
        <View
          repaintBoundary
          class="flex-col min-w-[256px] min-h-0 bg-card overflow-hidden"
          style={{ width: ws.inspectorWidth() }}
        >
          <Bar>
            <Label size={13} weight={600}>{props.inspectorTitle ?? "Inspector"}</Label>
            <Spacer />
            <Kbd>⌘I</Kbd>
            <Tool label="Close inspector" icon="close" iconOnly onClick={() => ws.showInspector(false)} />
          </Bar>
          <Divider />
          {typeof props.inspector === "function" ? props.inspector() : props.inspector}
        </View>
      </If>
    </View>
  );
}
