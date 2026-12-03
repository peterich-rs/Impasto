import { createRenderEffect, createSignal, Show } from "solid-js";
import { Text, scene, spring, type NodeHandle } from "@impasto/solid-renderer";
import { Switch as Toggle } from "./primitives/forms.tsx";
import { StyledView, View } from "./View.tsx";
import { messagesFor } from "./i18n.ts";
import type { SwitchProps } from "./props.ts";
import { useTheme } from "./use-theme.ts";

export function Switch(props: SwitchProps): NodeHandle {
  const theme = useTheme();
  const [local, setLocal] = createSignal(false);
  const [thumb, setThumb] = createSignal<NodeHandle | null>(null);
  const checked = () => props.checked ?? local();
  const phrase = () =>
    checked()
      ? (props.onLabel ?? messagesFor(theme().locale).switchOn)
      : (props.offLabel ?? messagesFor(theme().locale).switchOff);
  createRenderEffect(
    () => ({ id: thumb(), on: checked() }),
    ({ id, on }, previous) => {
      if (!id) return;
      const to = on ? 14 : 0;
      if (previous?.id !== id) {
        scene.patchStyle(id, { translateX: to });
        return;
      }
      return spring({
        id,
        prop: "translateX",
        from: previous.on ? 14 : 0,
        to,
        write: (value) => scene.patchStyle(id, { translateX: value }),
      });
    },
  );
  return (
    <Toggle
      {...props}
      checked={checked()}
      accessibilityLabel={props.accessibilityLabel ?? props.label}
      accessibilityValue={props.accessibilityValue ?? phrase()}
      onChange={(value) => {
        if (props.checked === undefined) setLocal(value);
        props.onChange?.(value);
      }}
      componentStyle={{
        flexDirection: "row",
        alignItems: "center",
        gap: theme().space.s,
        padding: theme().space.s,
        cursor: "pointer",
        color: theme().color.text,
        _disabled: { opacity: 0.4, cursor: "default" },
        _focusVisible: {
          outlineWidth: 2,
          outlineColor: theme().color.focusRing,
        },
      }}
    >
      <StyledView
        {...props.trackProps}
        componentStyle={{
            width: 32,
            height: 18,
            padding: 2,
            borderRadius: 9,
            backgroundColor: checked()
              ? theme().color.accent
              : theme().color.surfaceContainer,
        }}
      >
        <View
          ref={setThumb}
          style={{
            width: 14,
            height: 14,
            borderRadius: 7,
            backgroundColor: theme().color.onPrimary,
          }}
        />
      </StyledView>
      <Show when={props.label || (checked() ? props.onLabel : props.offLabel)}>
        {(label) => <Text {...props.labelProps}>{label()}</Text>}
      </Show>
    </Toggle>
  );
}
