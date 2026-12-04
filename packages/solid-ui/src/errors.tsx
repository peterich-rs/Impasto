import { Show, createSignal, onCleanup } from "solid-js";
import { scene, type NodeHandle } from "@impasto/solid-renderer";
import { Button } from "./Button.tsx";
import { Row } from "./Row.tsx";
import { ScrollArea } from "./ScrollArea.tsx";
import { SelectableText } from "./SelectableText.tsx";
import { SelectionArea } from "./selection/SelectionArea.tsx";
import { StyledView } from "./View.tsx";
import { t } from "./i18n.ts";
import type { ErrorPageProps } from "./props.ts";
import { useTheme } from "./use-theme.ts";

export {
  installErrorHooks,
  messageOf,
  reportError,
  stackOf,
  useErrorHandler,
} from "./errors.ts";

export function ErrorPage(props: ErrorPageProps): NodeHandle {
  const theme = useTheme();
  const [copyState, setCopyState] = createSignal<"idle" | "copied" | "queued">("idle");
  let resetCopied: ReturnType<typeof setTimeout> | undefined;
  let copyToken = 0;
  onCleanup(() => clearTimeout(resetCopied));

  function markCopy(state: "copied" | "queued") {
    setCopyState(state);
    clearTimeout(resetCopied);
    resetCopied = setTimeout(() => setCopyState("idle"), 1500);
  }

  const stack = () => props.stack?.trim() ?? "";
  const fullText = () => {
    const text = stack();
    if (!text) return props.message;
    return text.includes(props.message) ? text : `${props.message}\n${text}`;
  };
  const displayStack = () => {
    const text = stack();
    const newline = text.indexOf("\n");
    const first = newline < 0 ? text : text.slice(0, newline);
    if (first === props.message || first.endsWith(`: ${props.message}`)) {
      return newline < 0 ? "" : text.slice(newline + 1);
    }
    return text;
  };

  function copyAll() {
    const text = fullText();
    const token = ++copyToken;
    if (props.onCopy) {
      let result: void | boolean | Promise<void | boolean>;
      try {
        result = props.onCopy(text);
      } catch {
        setCopyState("idle");
        return;
      }
      if (result && typeof (result as Promise<unknown>).then === "function") {
        void (result as Promise<void | boolean>).then(
          (ok) => {
            if (token !== copyToken) return;
            if (ok !== false) markCopy("copied");
            else setCopyState("idle");
          },
          () => {
            if (token === copyToken) setCopyState("idle");
          },
        );
      } else if (result !== false) {
        markCopy("copied");
      } else {
        setCopyState("idle");
      }
      return;
    }
    try {
      scene.copyText(text);
      markCopy("queued");
    } catch {
      setCopyState("idle");
    }
  }

  const copyLabel = () => {
    const state = copyState();
    return state === "copied" ? t("copied") : state === "queued" ? t("copyRequested") : t("copyError");
  };

  return (
    <StyledView {...props} componentStyle={{
      flex: 1, width: "100%", height: "100%", minWidth: 0, minHeight: 0,
      padding: theme().space.l, gap: theme().space.m, backgroundColor: theme().color.background,
    }}>
      <SelectionArea autoFocus style={{ flex: 1, minHeight: 0, width: "100%" }}>
        <ScrollArea style={{ flex: 1, minHeight: 0, width: "100%" }}
          contentProps={{ style: { gap: theme().space.m, width: "100%" } }}>
          <SelectableText class={props.textProps?.class} classList={props.textProps?.classList}
            style={[{
              fontSize: theme().typography.title.size,
              fontWeight: theme().typography.title.weight,
              color: theme().color.danger,
            }, ...[props.textProps?.style].flat()]}>
            {props.message}
          </SelectableText>
          <Show when={displayStack()}>
            <StyledView componentStyle={{
              backgroundColor: theme().color.surface, borderRadius: theme().shape.m,
              borderWidth: 1, borderColor: theme().color.outlineVariant, padding: theme().space.m,
            }}>
              <SelectableText style={{
                fontFamily: "Monospace",
                fontSize: theme().typography.caption.size,
                color: theme().color.textMuted,
              }}>{displayStack()}</SelectableText>
            </StyledView>
          </Show>
        </ScrollArea>
      </SelectionArea>
      <Row style={{ flexShrink: 0, gap: theme().space.s, flexWrap: "wrap", width: "100%" }}>
        <Button variant="secondary" label={copyLabel()} onClick={copyAll} />
        <Button variant="primary" label={t("retry")} onClick={() => props.retry()}
          style={[{ flex: 1 }, ...[props.actionProps?.style].flat()]}
          class={props.actionProps?.class} classList={props.actionProps?.classList} />
        <Show when={props.onBack}>
          <Button variant="quiet" label={t("back")} onClick={() => props.onBack?.()} />
        </Show>
      </Row>
    </StyledView>
  );
}
