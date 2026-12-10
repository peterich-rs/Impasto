import { type Child, View } from "impasto";
import { Icon } from "../components/Icons";
import { Divider, Kbd, Label, Spacer, Tool } from "../components/ui";
import { SplitHandle } from "../components/SplitPane";
import { navLabel } from "../state/navigation";
import { useWorkspace } from "../state/workspace";

export function PageLayout(props: {
  title: string;
  subtitle?: string;
  status?: Child;
  actions?: Child;
  tabs?: Child;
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
        <View class="flex-col bg-card/45 shrink-0">
          <View class="flex-row items-center min-h-[44px] px-4 py-2 gap-2.5 flex-wrap">
            <If when={origin()}>
              {prev => (
                <Tool
                  variant="outline"
                  size="sm"
                  icon="left"
                  label={navLabel(prev())}
                  onClick={() => ws.nav.step(-1)}
                />
              )}
            </If>
            <View class="flex-row items-baseline gap-2 min-w-0">
              <Label size={15} weight={600}>{props.title}</Label>
              <If when={props.subtitle}>
                {sub => <Label size={11} subtle>{sub()}</Label>}
              </If>
            </View>
            {props.status}
            <Spacer />
            {props.actions}
          </View>
          <If when={props.tabs}>
            <View class="px-3">{props.tabs}</View>
          </If>
        </View>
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
          <View class="h-[38px] px-3 bg-sidebar/55 flex-row items-center gap-2 shrink-0">
            <Icon name="panel" size={14} tone="muted" />
            <Label size={12} weight={600}>{props.inspectorTitle ?? "Inspector"}</Label>
            <Spacer />
            <Kbd>⌘I</Kbd>
            <Tool label="Close inspector" icon="close" iconOnly size="sm" onClick={() => ws.showInspector(false)} />
          </View>
          <Divider />
          {typeof props.inspector === "function" ? props.inspector() : props.inspector}
        </View>
      </If>
    </View>
  );
}
