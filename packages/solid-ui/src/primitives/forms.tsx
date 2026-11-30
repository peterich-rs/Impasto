import {
  untrack,
  createContext,
  createSignal,
  For,
  useContext,
} from "solid-js";
import {
  scene,
  useNodeRect,
  type NodeHandle,
  type PointerEventData,
  type StyleInput,
} from "@impasto/solid-renderer";
import { Pressable, PressableRoot } from "../Pressable.tsx";
import { View } from "../View.tsx";
import { Field } from "../Field.tsx";
import { Role } from "../semantics.ts";
import type { PressableProps, ViewProps, FieldProps } from "../props.ts";
import { Popover } from "./overlay.tsx";

type ToggleProps = PressableProps & {
  componentStyle?: StyleInput;
  checked?: boolean;
  defaultChecked?: boolean;
  onChange?: (checked: boolean) => void;
};
function Toggle(
  props: ToggleProps & { role: typeof Role.Switch | typeof Role.CheckBox },
) {
  const [local, setLocal] = createSignal(
    untrack(() => props.defaultChecked ?? false),
  );
  const checked = () => props.checked ?? local();
  return (
    <PressableRoot
      {...props}
      state={{ ...props.state, disabled: props.disabled, checked: checked() }}
      onClick={(event) => {
        const next = !checked();
        if (props.checked === undefined) setLocal(next);
        props.onChange?.(next);
        props.onClick?.(event);
      }}
    >
      {props.children}
    </PressableRoot>
  );
}
export function Switch(props: ToggleProps) {
  return <Toggle {...props} role={Role.Switch} />;
}
export function Checkbox(props: ToggleProps) {
  return <Toggle {...props} role={Role.CheckBox} />;
}

const RadioContext = createContext<{
  value(): string;
  select(value: string): void;
}>();
function RadioRoot(
  props: ViewProps & {
    value?: string;
    defaultValue?: string;
    onChange?: (value: string) => void;
  },
) {
  const [local, setLocal] = createSignal(
    untrack(() => props.defaultValue ?? ""),
  );
  const state = {
    value: () => props.value ?? local(),
    select(value: string) {
      if (state.value() === value) return;
      if (props.value === undefined) setLocal(value);
      props.onChange?.(value);
    },
  };
  return (
    <RadioContext value={state}>
      <View
        {...props}
        role={Role.RadioGroup}
        focusGroup={{ orientation: "both", loop: true }}
      >
        {props.children}
      </View>
    </RadioContext>
  );
}
function RadioItem(props: PressableProps & { value: string }) {
  const state = useContext(RadioContext);
  if (!state) throw new Error("RadioGroup.Item requires RadioGroup.Root");
  return (
    <Pressable
      {...props}
      role={Role.Radio}
      state={{
        ...props.state,
        checked: state.value() === props.value,
        selected: state.value() === props.value,
      }}
      onClick={(event) => {
        state.select(props.value);
        props.onClick?.(event);
      }}
    >
      {props.children}
    </Pressable>
  );
}
export const RadioGroup = { Root: RadioRoot, Item: RadioItem };

export function Slider(
  props: ViewProps & {
    value?: number;
    defaultValue?: number;
    min?: number;
    max?: number;
    step?: number;
    orientation?: "horizontal" | "vertical";
    disabled?: boolean;
    onChange?: (value: number) => void;
  },
) {
  const [local, setLocal] = createSignal(
    untrack(() => props.defaultValue ?? props.min ?? 0),
  );
  const [node, setNode] = createSignal<NodeHandle | null>(null);
  const rect = useNodeRect(node);
  const vertical = () => props.orientation === "vertical";
  let pointer: number | undefined;
  function change(value: number) {
    if (props.disabled) return;
    const min = props.min ?? 0;
    const step = props.step && props.step > 0 ? props.step : 1;
    const next = Math.max(
      min,
      Math.min(props.max ?? 100, min + step * Math.round((value - min) / step)),
    );
    if (next === (props.value ?? local())) return;
    if (props.value === undefined) setLocal(next);
    props.onChange?.(next);
  }
  function track(event: PointerEventData) {
    const size = vertical() ? rect().h : rect().w;
    if (size <= 0) return;
    const fraction = vertical() ? 1 - event.localY / size : event.localX / size;
    change(
      (props.min ?? 0) + fraction * ((props.max ?? 100) - (props.min ?? 0)),
    );
  }
  return (
    <View
      {...props}
      role={Role.Slider}
      accessibilityValue={String(props.value ?? local())}
      focusable={!props.disabled}
      pointerEvents="box-only"
      state={{ ...props.state, disabled: props.disabled }}
      ref={(id) => {
        setNode(id);
        props.ref?.(id);
      }}
      onPointerDown={(event) => {
        if (props.disabled || pointer !== undefined || event.button !== 0)
          return;
        pointer = event.pointerId;
        scene.setPointerCapture(event.currentTarget, pointer);
        track(event);
      }}
      onPointerMove={(event) => {
        if (event.pointerId === pointer) track(event);
      }}
      onPointerUp={(event) => {
        if (event.pointerId === pointer) {
          track(event);
          pointer = undefined;
        }
      }}
      onPointerCancel={(event) => {
        if (event.pointerId === pointer) pointer = undefined;
      }}
      onKeyDown={(event) => {
        const value = props.value ?? local();
        switch (event.key) {
          case "Home":
            change(props.min ?? 0);
            break;
          case "End":
            change(props.max ?? 100);
            break;
          case "Left":
          case "Down":
            change(value - (props.step ?? 1));
            break;
          case "Right":
          case "Up":
            change(value + (props.step ?? 1));
            break;
          default:
            return;
        }
        event.preventDefault();
        event.stopPropagation();
      }}
    >
      {props.children}
    </View>
  );
}

export interface Choice {
  value: string;
  label: string;
  disabled?: boolean;
}
interface SelectProps extends PressableProps {
  options: readonly Choice[];
  value?: string;
  defaultValue?: string;
  onChange?: (value: string) => void;
}
function choiceState(props: SelectProps) {
  const [local, setLocal] = createSignal(
    untrack(() => props.defaultValue ?? ""),
  );
  const [open, setOpen] = createSignal(false);
  const [anchor, setAnchor] = createSignal<NodeHandle | null>(null);
  const value = () => props.value ?? local();
  return {
    value,
    open,
    setOpen,
    anchor,
    setAnchor,
    choose(next: string) {
      if (props.value === undefined) setLocal(next);
      props.onChange?.(next);
      setOpen(false);
      const node = anchor();
      if (node) scene.focus(node);
    },
  };
}
function Options(props: {
  state: ReturnType<typeof choiceState>;
  options: readonly Choice[];
  retainFocus?: boolean;
}) {
  const state = () => props.state;
  return (
    <Popover
      focusOnOpen={!props.retainFocus}
      open={state().open()}
      anchor={state().anchor() ?? 0}
      matchWidth
      onClose={() => state().setOpen(false)}
    >
      <View
        role={Role.ListBox}
        focusGroup={{ orientation: "vertical", loop: true }}
      >
        <For each={props.options}>
          {(item) => (
            <Pressable
              role={Role.Option}
              accessibilityLabel={item.label}
              disabled={item.disabled}
              state={{ selected: state().value() === item.value }}
              onClick={() => state().choose(item.value)}
            >
              {item.label}
            </Pressable>
          )}
        </For>
      </View>
    </Popover>
  );
}
export function Select(props: SelectProps) {
  const s = choiceState(props);
  return (
    <View>
      <Pressable
        {...props}
        role={Role.ComboBox}
        state={{ ...props.state, expanded: s.open() }}
        ref={(node) => {
          s.setAnchor(node);
          props.ref?.(node);
        }}
        onClick={() => s.setOpen(!s.open())}
      >
        {props.children ??
          props.options.find((item) => item.value === s.value())?.label}
      </Pressable>
      <Options state={s} options={props.options} />
    </View>
  );
}
export function Combobox(props: SelectProps & { inputProps?: FieldProps }) {
  const s = choiceState(props);
  const [query, setQuery] = createSignal<string | null>(null);
  const label = () =>
    props.options.find((item) => item.value === s.value())?.label ?? "";
  return (
    <View>
      <Field
        {...props.inputProps}
        disabled={props.disabled}
        inputRef={(node) => {
          s.setAnchor(node);
          props.inputProps?.inputRef?.(node);
        }}
        value={s.open() ? (query() ?? label()) : label()}
        onChange={(value) => {
          setQuery(value);
          s.setOpen(true);
        }}
      />
      <Options
        retainFocus
        state={s}
        options={props.options.filter((item) =>
          item.label.toLowerCase().includes((query() ?? "").toLowerCase()),
        )}
      />
    </View>
  );
}
