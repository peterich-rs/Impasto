import { bindSlotEvents } from "../element.tsx";
import {
  untrack,
  createContext,
  createRenderEffect,
  createSignal,
  For,
  useContext,
} from "solid-js";
import {
  scene,
  useNodeRect,
  Text,
  type NodeHandle,
  type PointerEventData,
  type StyleInput,
  type StyleProps,
  type UIChildren,
} from "@impasto/solid-renderer";
import { PressableRoot } from "../Pressable.tsx";
import { StyledView, View } from "../View.tsx";
import { Field as BaseField } from "../Field.tsx";
import { Role } from "../semantics.ts";
import type { PressableProps, ViewProps, FieldProps } from "../props.ts";
import { Popover } from "./overlay.tsx";
import type { SlotHost } from "./slot.ts";

export type ToggleProps = PressableProps & {
  componentStyle?: StyleInput;
  checked?: boolean;
  defaultChecked?: boolean;
  indeterminate?: boolean;
  onChange?: (checked: boolean) => void;
  renderContent?: (checked: boolean, indeterminate: boolean) => UIChildren;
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
      state={{ ...props.state, disabled: props.disabled, checked: checked() && !props.indeterminate }}
      accessibilityValue={props.indeterminate ? "mixed" : props.accessibilityValue}
      onClick={(event) => {
        const next = props.indeterminate || !checked();
        if (props.checked === undefined) setLocal(next);
        props.onChange?.(next);
        props.onClick?.(event);
      }}
    >
      {props.renderContent?.(checked(), props.indeterminate === true) ?? props.children}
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
export function RadioRoot(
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
export type RadioItemProps = PressableProps & {
  value: string;
  componentStyle?: StyleInput;
  renderContent?: (checked: boolean) => UIChildren;
};
function RadioItem(props: RadioItemProps) {
  const state = useContext(RadioContext);
  if (!state) throw new Error("RadioGroup.Item requires RadioGroup.Root");
  return (
    <PressableRoot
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
      {props.renderContent?.(state.value() === props.value) ?? props.children}
    </PressableRoot>
  );
}
export const RadioGroup = { Root: RadioRoot, Item: RadioItem };

export type SliderProps = ViewProps & {
    value?: number;
    defaultValue?: number;
    min?: number;
    max?: number;
    step?: number;
    orientation?: "horizontal" | "vertical";
    disabled?: boolean;
    onChange?: (value: number) => void;
    onChangeEnd?: (value: number) => void;
    componentStyle?: StyleInput;
    renderContent?: (progress: number) => UIChildren;
};
export function Slider(props: SliderProps) {
  const [local, setLocal] = createSignal(
    untrack(() => props.defaultValue ?? props.min ?? 0),
  );
  const [node, setNode] = createSignal<NodeHandle | null>(null);
  const rect = useNodeRect(node);
  const vertical = () => props.orientation === "vertical";
  const min = () => Number.isFinite(props.min) ? props.min! : 0;
  const max = () => Math.max(min(), Number.isFinite(props.max) ? props.max! : 100);
  const step = () => props.step && Number.isFinite(props.step) && props.step > 0 ? props.step : 1;
  const value = () => Math.max(min(), Math.min(max(), props.value ?? local()));
  const progress = () => max() === min() ? 0 : (value() - min()) / (max() - min());
  let pointer: number | undefined;
  let preview: number | undefined;
  function change(input: number): number {
    const next = input >= max() ? max() : Math.max(
      min(), Math.min(max(), min() + step() * Math.round((input - min()) / step())),
    );
    if (next !== (preview ?? value())) {
      if (props.value === undefined) setLocal(next);
      props.onChange?.(next);
    }
    if (pointer !== undefined) preview = next;
    return next;
  }
  function track(event: PointerEventData) {
    const size = vertical() ? rect().h : rect().w;
    if (size <= 0) return;
    const fraction = vertical() ? 1 - event.localY / size : event.localX / size;
    change(min() + fraction * (max() - min()));
  }
  return (
    <StyledView
      {...props}
      role={Role.Slider}
      accessibilityValue={props.accessibilityValue ?? String(value())}
      focusable={!props.disabled}
      pointerEvents="box-only"
      state={{ ...props.state, disabled: props.disabled }}
      ref={(id) => {
        setNode(id);
        props.ref?.(id);
      }}
      onPointerDown={(event) => {
        props.onPointerDown?.(event);
        if (props.disabled || pointer !== undefined || event.button !== 0)
          return;
        pointer = event.pointerId;
        scene.setPointerCapture(event.currentTarget, pointer);
        track(event);
      }}
      onPointerMove={(event) => {
        props.onPointerMove?.(event);
        if (!props.disabled && event.pointerId === pointer) track(event);
      }}
      onPointerUp={(event) => {
        props.onPointerUp?.(event);
        if (event.pointerId === pointer) {
          if (!props.disabled) {
            track(event);
            props.onChangeEnd?.(preview ?? value());
          }
          pointer = undefined;
          preview = undefined;
        }
      }}
      onPointerCancel={(event) => {
        props.onPointerCancel?.(event);
        if (event.pointerId === pointer) {
          pointer = undefined;
          preview = undefined;
        }
      }}
      onKeyDown={(event) => {
        props.onKeyDown?.(event);
        if (props.disabled) return;
        let target: number;
        switch (event.key) {
          case "Home":
            target = min();
            break;
          case "End":
            target = max();
            break;
          case "Left":
          case "Down":
            target = value() - step();
            break;
          case "Right":
          case "Up":
            target = value() + step();
            break;
          default:
            return;
        }
        props.onChangeEnd?.(change(target));
        event.preventDefault();
        event.stopPropagation();
      }}
    >
      {props.renderContent?.(progress()) ?? props.children}
    </StyledView>
  );
}

export interface Choice {
  value: string;
  label: string;
  disabled?: boolean;
}
export interface SelectProps extends PressableProps {
  options: readonly Choice[];
  value?: string;
  defaultValue?: string;
  onChange?: (value: string) => void;
  placeholder?: string;
  triggerStyle?: StyleInput;
  menuStyle?: StyleInput;
  optionStyle?: StyleInput;
  menuProps?: StyleProps;
  optionProps?: StyleProps;
  renderTrigger?: (label: string | undefined, open: boolean) => UIChildren;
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
  appearance: SelectProps;
}) {
  const state = () => props.state;
  return (
    <Popover
      focusOnOpen={!props.retainFocus}
      open={state().open()}
      anchor={state().anchor() ?? 0}
      matchWidth
      onClose={() => state().setOpen(false)}
      {...props.appearance.menuProps}
      componentStyle={props.appearance.menuStyle}
    >
      <View
        role={Role.ListBox}
        focusGroup={{ orientation: "vertical", loop: true }}
      >
        <For each={props.options}>
          {(item) => (
            <PressableRoot
              {...props.appearance.optionProps}
              componentStyle={props.appearance.optionStyle}
              role={Role.Option}
              accessibilityLabel={item.label}
              disabled={item.disabled}
              state={{ selected: state().value() === item.value }}
              onClick={() => state().choose(item.value)}
            >
              {item.label}
            </PressableRoot>
          )}
        </For>
      </View>
    </Popover>
  );
}
export function Select(props: SelectProps) {
  const s = choiceState(props);
  const label = () => props.options.find((item) => item.value === s.value())?.label ?? props.placeholder;
  return (
    <View>
      <PressableRoot
        {...props}
        role={Role.ComboBox}
        componentStyle={props.triggerStyle}
        state={{ ...props.state, expanded: s.open() }}
        ref={(node) => {
          s.setAnchor(node);
          props.ref?.(node);
        }}
        onClick={(event) => {
          props.onClick?.(event);
          s.setOpen(!s.open());
        }}
      >
        {props.children ?? props.renderTrigger?.(label(), s.open()) ?? label()}
      </PressableRoot>
      <Options state={s} options={props.options} appearance={props} />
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
      <BaseField
        {...props.inputProps}
        placeholder={props.inputProps?.placeholder ?? props.placeholder}
        disabled={props.disabled}
        inputRef={(node) => {
          s.setAnchor(node);
          props.inputProps?.inputRef?.(node);
        }}
        value={s.open() ? (query() ?? label()) : label()}
        onChange={(value) => {
          setQuery(value);
          s.setOpen(true);
          props.inputProps?.onChange?.(value);
        }}
      />
      <Options
        retainFocus
        state={s}
        appearance={props}
        options={props.options.filter((item) =>
          item.label.toLowerCase().includes((query() ?? "").toLowerCase()),
        )}
      />
    </View>
  );
}

type HeadlessFieldState = {
  value: () => string;
  setValue: (next: string) => void;
  error: () => string | undefined;
  setError: (next: string | undefined) => void;
  disabled: () => boolean;
  focused: () => boolean;
  setFocused: (next: boolean) => void;
  label: () => string | undefined;
  setLabel: (text: string | undefined) => void;
  inputNode: () => NodeHandle | null;
  setInputNode: (node: NodeHandle | null) => void;
};

const FieldContext = createContext<HeadlessFieldState>();

export type FieldRootProps = ViewProps & {
  value?: string;
  defaultValue?: string;
  disabled?: boolean;
  error?: string;
  validate?: (value: string) => string | undefined;
  onChange?: (value: string) => void;
  asChild?: SlotHost;
};

function FieldRoot(props: FieldRootProps) {
  const [localValue, setLocalValue] = createSignal(untrack(() => props.defaultValue ?? ""));
  const [validationError, setValidationError] = createSignal<string | undefined>(undefined);
  const [focused, setFocused] = createSignal(false);
  const [label, setLabel] = createSignal<string | undefined>(undefined);
  const [inputNode, setInputNode] = createSignal<NodeHandle | null>(null);
  const value = () => props.value ?? localValue();
  const state: HeadlessFieldState = {
    value,
    setValue(next) {
      if (props.value === undefined) setLocalValue(next);
      setValidationError(props.validate?.(next));
      props.onChange?.(next);
    },
    error: () => props.error ?? validationError(),
    setError: setValidationError,
    disabled: () => !!props.disabled,
    focused,
    setFocused,
    label,
    setLabel,
    inputNode,
    setInputNode,
  };
  const asChild = untrack(() => props.asChild);
  return (
    <FieldContext value={state}>
      {asChild ? (
        asChild({ ref: (id) => props.ref?.(id), children: props.children })
      ) : (
        <View {...props}>{props.children}</View>
      )}
    </FieldContext>
  );
}

function FieldLabel(
  props: ViewProps & { asChild?: SlotHost },
) {
  const field = useContext(FieldContext);
  createRenderEffect(
    () => (typeof props.children === "string" ? props.children : undefined),
    (text) => field?.setLabel(text),
  );
  const focusInput = () => {
    const target = field?.inputNode();
    if (target) scene.focus(target);
  };
  const click: ViewProps["onClick"] = event => {
    props.onClick?.(event);
    if (!event.defaultPrevented && !field?.disabled()) focusInput();
  };
  const asChild = untrack(() => props.asChild);
  if (asChild) {
    return asChild({
      handlers: { onClick: click },
      ref: (id) => {
        if (id !== null) bindSlotEvents(id, { onClick: click }, true);
        props.ref?.(id);
      },
      get children() {
        return props.children;
      },
    });
  }
  return (
    <View
      {...props}
      onClick={click}
    >
      {typeof props.children === "string" ? <Text>{props.children}</Text> : props.children}
    </View>
  );
}

function FieldInput(
  props: Omit<FieldProps, "label" | "error" | "labelProps" | "errorProps">,
) {
  const field = useContext(FieldContext);
  return (
    <BaseField
      {...props}
      value={props.value ?? field?.value()}
      disabled={props.disabled ?? field?.disabled()}
      accessibilityLabel={props.accessibilityLabel ?? field?.label()}
      accessibilityHint={props.accessibilityHint ?? field?.error()}
      inputRef={(node) => {
        field?.setInputNode(node);
        props.inputRef?.(node);
      }}
      onChange={(next) => {
        field?.setValue(next);
        props.onChange?.(next);
      }}
      onFocus={() => {
        field?.setFocused(true);
        props.onFocus?.();
      }}
      onBlur={() => {
        field?.setFocused(false);
        props.onBlur?.();
      }}
    />
  );
}

function FieldError(props: ViewProps & { asChild?: SlotHost }) {
  const field = useContext(FieldContext);
  const message = () => props.children ?? field?.error();
  const asChild = untrack(() => props.asChild);
  if (asChild) {
    return asChild({
      ref: (id) => props.ref?.(id),
      get children() {
        return message();
      },
    });
  }
  return (
    <View {...props} role={Role.Text}>
      {typeof message() === "string" ? <Text>{message()}</Text> : message()}
    </View>
  );
}

export const Field = /* @__PURE__ */ Object.assign(BaseField, {
  Root: FieldRoot,
  Input: FieldInput,
  Label: FieldLabel,
  Error: FieldError,
});
