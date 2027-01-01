import {
  cleanup,
  effect,
  Overlay,
  Scroll,
  signal,
  split,
  Text,
  View,
  windowMetrics,
  type Child,
  type MotionBindings,
  type Node,
  type Ref,
  type StyleProp,
  type ViewProps,
  type ViewStyle,
} from "impasto";
import { bindMotion } from "impasto/motion";
import { forwardNodeRef, Glass } from "./glass";
import { Input } from "./input";
import { useControllable } from "./internal/controllable";
import { CheckIcon, ChevronDownIcon } from "./internal/icons";
import { createMotionSpring } from "./internal/motion";
import { updateSizeSignal } from "./internal/size";
import {
  CONTROL_SIZES,
  RADIUS,
  TYPOGRAPHY,
  concentricRadius,
  resolveControlSize,
  useGlisseTheme,
  type ControlSize,
} from "./internal/tokens";

export interface ComboboxItem {
  value: string;
  label?: string;
  disabled?: boolean;
}

export interface ComboboxProps extends Omit<ViewProps, "defaultValue" | "children"> {
  items: readonly ComboboxItem[];
  value?: string | null;
  defaultValue?: string | null;
  onValueChange?: (value: string | null) => void;
  inputValue?: string;
  onInputValueChange?: (text: string) => void;
  filter?: (item: ComboboxItem, text: string) => boolean;
  size?: ControlSize;
  empty?: Child;
  icon?: Child;
  placeholder?: string;
  disabled?: boolean;
  ref?: Ref;
  style?: StyleProp<ViewStyle>;
}

const COMBOBOX_SPRING = [1296, 72] as const;
const COMBOBOX_KEYS = [
  "items",
  "value",
  "defaultValue",
  "onValueChange",
  "inputValue",
  "onInputValueChange",
  "filter",
  "size",
  "empty",
  "icon",
  "placeholder",
  "disabled",
  "accessibilityLabel",
  "style",
  "ref",
  "onSizeChange",
] as const;

const labelOf = (item: ComboboxItem) => item.label ?? item.value;
const defaultFilter = (item: ComboboxItem, text: string) =>
  labelOf(item).toLowerCase().includes(text.trim().toLowerCase());

/**
 * Dark inset field paired with an anchored Liquid Glass filtered listbox (`radius.xl = 16pt`,
 * concentric `radius.sm = 10pt` option rows).
 */
export function Combobox(props: ComboboxProps) {
  const [own, rest] = split(props, [...COMBOBOX_KEYS]);
  const { scheme, tokens, cornerShape, reduceMotion } = useGlisseTheme();
  const rootNode = signal<Node | null>(null);
  const inputNode = signal<Node | null>(null);
  const popupNode = signal<Node | null>(null);
  const fieldSize = signal({ width: 280, height: 44 });
  const open = signal(false);
  const mounted = signal(false);
  const typed = signal(false);
  const activeValue = signal<string | null>(null);

  const [value, setValue] = useControllable<string | null>(
    () => own.value,
    own.defaultValue ?? null,
    own.onValueChange,
  );

  const items = () => own.items ?? [];
  const chosenItem = () => items().find((item) => item.value === value());
  const initialLabel = chosenItem() ? labelOf(chosenItem()!) : "";

  const [text, setText] = useControllable(
    () => own.inputValue,
    initialLabel,
    own.onInputValueChange,
  );

  const openSpring = createMotionSpring(0, ...COMBOBOX_SPRING, reduceMotion);
  const animScale = openSpring.value.interpolate({
    inputRange: [0, 1],
    outputRange: [0.5, 1],
    extrapolate: "clamp",
  });
  const animOpacity = openSpring.value.interpolate({
    inputRange: [0, 0.5, 1],
    outputRange: [0, 1, 1],
    extrapolate: "clamp",
  });

  effect(() => {
    const node = popupNode();
    if (!node) return;
    const bindings: MotionBindings = { opacity: animOpacity };
    if (!reduceMotion()) bindings.scale = animScale;
    const unbind = bindMotion(node, bindings);
    cleanup(unbind);
  });

  cleanup(() => {
    animScale.dispose();
    animOpacity.dispose();
  });

  effect(() => {
    if (!open()) {
      const c = chosenItem();
      const targetText = c ? labelOf(c) : "";
      if (own.inputValue === undefined && text() !== targetText) {
        setText(targetText);
      }
      typed.set(false);
    }
  });

  const listed = () => {
    const q = text();
    const all = items();
    if (!typed() || !q.trim()) return all;
    const pred = own.filter ?? defaultFilter;
    return all.filter((item) => pred(item, q));
  };

  const reachable = () => listed().filter((item) => !item.disabled);

  const show = () => {
    if (own.disabled) return;
    const c = chosenItem();
    activeValue.set(c && !c.disabled ? c.value : reachable()[0]?.value ?? null);
    open.set(true);
    mounted.set(true);
    openSpring.set(0, { instant: true });
    openSpring.set(1, { velocity: 8 });
  };

  const hide = () => {
    if (!open()) return;
    open.set(false);
    openSpring.set(0, {
      restDisplacement: 0.025,
      restVelocity: 0.5,
      onComplete: (finished) => {
        if (finished && !open()) mounted.set(false);
      },
    });
  };

  const choose = (item: ComboboxItem) => {
    if (item.disabled) return;
    setValue(item.value);
    setText(labelOf(item));
    typed.set(false);
    hide();
  };

  const stepActive = (dir: 1 | -1) => {
    const list = reachable();
    if (list.length === 0) return;
    const idx = list.findIndex((i) => i.value === activeValue());
    const next = idx < 0 ? (dir > 0 ? 0 : list.length - 1) : (idx + dir + list.length) % list.length;
    activeValue.set(list[next]!.value);
  };

  const placement = () => {
    const node = rootNode();
    if (!node) return "bottom-start";
    const rect = node.sceneRect();
    const winH = windowMetrics().height;
    if (rect && winH > 0) {
      const below = winH - (rect.y + rect.height);
      if (below < 200 && rect.y > below) return "top-start";
    }
    return "bottom-start";
  };

  const sizeKey = () => resolveControlSize(own.size, "lg");
  const metrics = () => CONTROL_SIZES[sizeKey()];
  const cardRadius = RADIUS.xl; // 16pt
  const rowRadius = concentricRadius(cardRadius, 6); // 10pt
  const isSquircle = () => cornerShape() === "squircle";

  return (
    <View
      {...rest}
      ref={(node) => {
        rootNode.set(node);
        forwardNodeRef(own.ref, node);
      }}
      onSizeChange={(size) => {
        updateSizeSignal(fieldSize, size);
        own.onSizeChange?.(size);
      }}
      style={[{ width: "100%", maxWidth: 380, position: "relative" }, own.style]}
    >
      <Input
        role="combobox"
        inputRef={inputNode}
        size={own.size}
        value={text()}
        icon={own.icon}
        placeholder={own.placeholder}
        disabled={own.disabled}
        accessibilityLabel={own.accessibilityLabel ?? own.placeholder ?? "Combobox"}
        accessibilityValue={open() ? "expanded" : "collapsed"}
        onValueChange={(next) => {
          setText(next);
          typed.set(true);
          if (!next) {
            setValue(null);
          }
          if (!open()) show();
          const firstEnabled = items().find(
            (item) => !item.disabled && (own.filter ?? defaultFilter)(item, next),
          );
          activeValue.set(firstEnabled?.value ?? null);
        }}
        onFocus={() => {
          if (!open()) show();
        }}
        onKeyDown={(e) => {
          if (e.key === "ArrowDown") {
            e.preventDefault();
            if (!open()) show();
            else stepActive(1);
          } else if (e.key === "ArrowUp") {
            e.preventDefault();
            if (!open()) show();
            else stepActive(-1);
          } else if (e.key === "Enter" && open()) {
            const match = reachable().find((item) => item.value === activeValue());
            if (match) {
              e.preventDefault();
              choose(match);
            }
          } else if (e.key === "Escape" && open()) {
            e.preventDefault();
            hide();
          }
        }}
        trailing={
          <View
            role="button"
            focusable={!own.disabled}
            accessibilityLabel="Show options"
            onClick={() => {
              if (own.disabled) return;
              inputNode()?.focus();
              if (open()) hide();
              else show();
            }}
            style={{
              width: Math.min(28, metrics().height),
              height: Math.min(28, metrics().height),
              borderRadius: 14,
              alignItems: "center",
              justifyContent: "center",
              rotate: open() ? "180deg" : "0deg",
            }}
          >
            <ChevronDownIcon size={14} color={tokens().muted} />
          </View>
        }
      />

      <If when={mounted()}>
        <Overlay
          anchor={rootNode()}
          placement={placement()}
          onPressOutside={hide}
          onCancel={hide}
          style={{ paddingTop: 6, paddingBottom: 6 }}
        >
          <View
            ref={popupNode}
            style={{
              width: Math.max(200, fieldSize().width),
              borderRadius: cardRadius,
              cornerSmoothing: isSquircle(),
              borderCurve: isSquircle() ? "continuous" : "circular",
              boxShadow:
                scheme() === "dark"
                  ? "0px 16px 40px rgba(0, 0, 0, 0.48)"
                  : "0px 14px 36px rgba(25, 25, 35, 0.16)",
            }}
          >
            <Glass
              variant="regular"
              borderRadius={cardRadius}
              blur={12}
              bend={10}
              dispersion={0.24}
              separatesTint
              tint={scheme() === "dark" ? "rgba(18, 20, 26, 0.72)" : tokens().glass}
              solidFallback={scheme() === "dark" ? "#16181E" : "#F3F5F9"}
              rimShine={0.68}
              sheen={0.05}
              style={{ width: "100%", padding: 6 }}
            >
              <Scroll
                axis="vertical"
                role="listbox"
                accessibilityLabel={own.accessibilityLabel ?? "Options"}
                style={{ maxHeight: 264, borderRadius: rowRadius }}
              >
                <If
                  when={listed().length > 0}
                  else={
                    <View style={{ paddingVertical: 10, paddingHorizontal: 12 }}>
                      <If
                        when={
                          typeof (own.empty ?? "No matches") === "string" ||
                          typeof own.empty === "number"
                        }
                        else={own.empty}
                      >
                        <Text style={{ fontSize: 13, color: tokens().muted }}>
                          {String(own.empty ?? "No matches")}
                        </Text>
                      </If>
                    </View>
                  }
                >
                  <Each of={listed()} key={(item) => item.value}>
                    {(item) => {
                      const isChosen = () => item().value === value();
                      const isActive = () => item().value === activeValue();
                      const isDisabled = () => Boolean(item().disabled);
                      return (
                        <View
                          role="option"
                          focusable={!isDisabled()}
                          accessibilityLabel={labelOf(item())}
                          state={{ selected: isChosen(), disabled: isDisabled() }}
                          onPointerEnter={() => {
                            if (!isDisabled()) activeValue.set(item().value);
                          }}
                          onClick={() => choose(item())}
                          style={{
                            minHeight: 32,
                            paddingVertical: 6,
                            paddingHorizontal: 10,
                            borderRadius: rowRadius,
                            flexDirection: "row",
                            alignItems: "center",
                            gap: 10,
                            backgroundColor: isActive() ? tokens().highlight : "transparent",
                            opacity: isDisabled() ? 0.5 : 1,
                          }}
                        >
                          <View
                            pointerEvents="none"
                            style={{
                              width: 16,
                              height: 16,
                              alignItems: "center",
                              justifyContent: "center",
                            }}
                          >
                            <If when={isChosen()}>
                              <CheckIcon size={14} color={tokens().foreground} strokeWidth={2.2} />
                            </If>
                          </View>
                          <Text
                            style={{
                              flex: 1,
                              fontSize: TYPOGRAPHY.body.fontSize,
                              fontWeight: isChosen() ? "600" : "400",
                              color: isDisabled() ? tokens().muted : tokens().foreground,
                              numberOfLines: 1,
                              textOverflow: "ellipsis",
                            }}
                          >
                            {labelOf(item())}
                          </Text>
                        </View>
                      );
                    }}
                  </Each>
                </If>
              </Scroll>
            </Glass>
          </View>
        </Overlay>
      </If>
    </View>
  );
}
