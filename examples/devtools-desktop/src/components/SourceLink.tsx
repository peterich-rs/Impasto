import { View } from "impasto";
import { Tool, Readable } from "./ui";
import { useWorkspace } from "../state/workspace";

export function sourceLocation(symbol: string) {
  const match = symbol.trim().match(/(?:\(|\s|^)((?:file:\/\/)?[^()]+?):(\d+):(\d+)\)?$/);
  if (!match) return undefined;
  const path = match[1].trim().replace(/^file:\/\//, "");
  return { path, line: Number(match[2]), column: Number(match[3]) };
}

export function SourceLink(props: { text: string; path?: string; line?: number; column?: number }) {
  const ws = useWorkspace();
  const source = () =>
    props.path
      ? { path: props.path, line: props.line ?? 1, column: props.column ?? 1 }
      : sourceLocation(props.text);
  return (
    <View class="flex-row gap-1.5 min-w-0 items-center">
      <View class="flex-1 min-w-0"><Readable mono size={11} lines={3}>{props.text}</Readable></View>
      <If when={source()}>
        {location => (
          <Tool
            label="Open source"
            icon="open"
            iconOnly
            onClick={() => ws.openSource(location().path, location().line, location().column)}
          />
        )}
      </If>
    </View>
  );
}
