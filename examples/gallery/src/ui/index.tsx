import {
  Overlay,
  Text,
  View,
  cleanup,
  context,
  effect,
  onBack,
  platformSettings,
  selector,
  signal,
  windowMetrics,
  type AnimationHandle,
  type Child,
  type Node,
  type TextProps,
  type ViewProps,
} from "impasto";
import { createMotion, delay, parallel, play, sequence, timing } from "impasto/motion";
import { colors } from "../widgets/stocks/theme.ts";

export const Role = { Button: "button" } as const;
export const useTheme = () => platformSettings;

export function Column(props: ViewProps) {
  return <View {...props} style={[{ flexDirection: "column" }, props.style]} />;
}
export function Row(props: ViewProps) {
  return <View {...props} style={[{ flexDirection: "row" }, props.style]} />;
}
export function RepaintBoundary(props: ViewProps) {
  return <View {...props} repaintBoundary />;
}
export function Pressable(props: ViewProps) {
  return <View focusable {...props} />;
}
export function SelectableText(props: TextProps) {
  return <Text {...props} selectable />;
}
export function SelectionArea(props: ViewProps) {
  return <View {...props} selectionArea />;
}
export function InlineBox(props: { align: ViewProps["inlineAlign"]; alt: string; children?: Child }) {
  return <View inlineAlign={props.align} inlineAlt={props.alt}>{props.children}</View>;
}

export function Button(
  props: ViewProps & {
    label: string;
    labelProps?: TextProps;
    icon?: Child;
    iconOnly?: boolean;
    variant?: "primary" | "secondary";
  },
) {
  return (
    <View
      class="flex-row items-center justify-center"
      style={[
        {
          borderCurve: "continuous",
          transitionProperty: "opacity",
          transitionDuration: "120ms",
        },
        props.style,
      ]}
      focusable
      role="button"
      accessibilityLabel={props.accessibilityLabel ?? props.label}
      onClick={props.onClick}
      hoverStyle={{ opacity: 0.9 }}
      activeStyle={{ opacity: 0.78 }}
      focusVisibleStyle={{ outlineWidth: 2, outlineColor: colors.lime, outlineOffset: 2 }}
    >
      {props.icon}
      <If when={!props.iconOnly}>
        <Text {...props.labelProps}>{props.label}</Text>
      </If>
    </View>
  );
}

const TabSelection = context<{ isSelected: (value: string) => boolean; select: (value: string) => void }>({
  isSelected: () => false,
  select() {},
});

export const Tabs = {
  Root(props: ViewProps & { value?: string; onValueChange: (value: string) => void }) {
    const isSelected = selector(() => props.value);
    return (
      <TabSelection.Provider
        value={{
          isSelected: (value) => isSelected(value),
          select: props.onValueChange,
        }}
      >
        <View style={props.style} pointerEvents={props.pointerEvents}>{props.children}</View>
      </TabSelection.Provider>
    );
  },
  List(props: ViewProps) {
    return <Row role="tablist" focusGroup={{ orientation: "horizontal", loop: true }} {...props} />;
  },
  Trigger(props: ViewProps & { value: string }) {
    const tabs = TabSelection();
    return (
      <View
        role="tab"
        focusable
        group={props.group}
        state={{ selected: tabs.isSelected(props.value) }}
        accessibilityLabel={props.accessibilityLabel}
        style={props.style}
        hoverStyle={props.hoverStyle}
        activeStyle={props.activeStyle}
        selectedStyle={props.selectedStyle}
        focusVisibleStyle={{ outlineWidth: 2, outlineColor: colors.lime, outlineOffset: 1 }}
        onClick={() => tabs.select(props.value)}
      >
        {props.children}
      </View>
    );
  },
};

type ModalProps = {
  open: boolean;
  onClose: () => void;
  onClosed?: () => void;
  title?: string;
  style?: ViewProps["style"];
  children?: Child;
};

function Modal(props: ModalProps & { sheet?: boolean }) {
  cleanup(onBack(() => {
    props.onClose();
    return true;
  }));
  cleanup(() => props.onClosed?.());

  const blurBackdrop = () => !platformSettings().reduceTransparency;

  return (
    <Overlay
      class="absolute inset-0 items-center bg-black/45"
      style={{
        justifyContent: props.sheet ? "flex-end" : "center",
        backdropFilter: blurBackdrop() ? "blur(10px)" : "none",
      }}
      onCancel={props.onClose}
    >
      <View class="absolute inset-0" onClick={props.onClose} />
      <View
        class="gap-3 p-4 border"
        style={[
          {
            width: 400,
            maxWidth: "94%",
            borderRadius: props.sheet ? 20 : 16,
            borderCurve: "continuous",
            backgroundColor: colors.bar,
            borderColor: colors.line,
            boxShadow: "0 16 40 #00000070, 0 2 8 #00000040",
          },
          props.style,
        ]}
      >
        <If when={props.title}>
          <Text class="text-lg font-semibold" style={{ color: colors.ink }}>{props.title}</Text>
        </If>
        {props.children}
      </View>
    </Overlay>
  );
}

export function Dialog(props: ModalProps) {
  return <If when={props.open}><Modal {...props} /></If>;
}
export function Sheet(props: ModalProps) {
  return <If when={props.open}><Modal {...props} sheet /></If>;
}

const Toast = context<{ show(options: { text: string }): void }>({ show() {} });
export const useToast = Toast;

const toastMotion = createMotion();

export function ToastHost(props: { children?: Child }) {
  const text = signal("");
  const seq = signal(0);
  const toastNode = signal<Node | null>(null);
  let timer: ReturnType<typeof setTimeout> | undefined;
  let activeHandle: AnimationHandle | null = null;

  const stopToast = () => {
    clearTimeout(timer);
    timer = undefined;
    activeHandle?.stop();
    activeHandle = null;
  };
  cleanup(stopToast);

  function show(options: { text: string }) {
    stopToast();
    text.set(options.text);
    seq.update((n) => n + 1);
  }

  effect(() => {
    const currentSeq = seq();
    const msg = text();
    const node = toastNode();
    if (!msg || !node) return;
    stopToast();
    if (platformSettings().reduceMotion) {
      timer = setTimeout(() => {
        if (seq() === currentSeq) text.set("");
      }, 2600);
      return;
    }
    const handle = play(
      sequence(
        parallel(
          toastMotion.fadeIn(node, { duration: 160 }),
          timing(node, { translateY: [14, 0] }, { duration: 180, easing: "easeOut" }),
        ),
        delay(2600),
        parallel(
          toastMotion.fadeOut(node, { duration: 150 }),
          timing(node, { translateY: [0, 8] }, { duration: 150, easing: "easeIn" }),
        ),
      ),
    );
    activeHandle = handle;
    void handle.finished.then(({ finished }) => {
      if (activeHandle === handle) activeHandle = null;
      if (finished && seq() === currentSeq) text.set("");
    });
  });

  return (
    <Toast.Provider value={{ show }}>
      {props.children}
      <If when={text()}>
        <Overlay class="absolute bottom-24 left-0 right-0 items-center" pointerEvents="none">
          <View
            ref={toastNode}
            class="px-4 py-2 border"
            style={{
              borderRadius: 14,
              borderCurve: "continuous",
              backgroundColor: colors.bar,
              borderColor: colors.line,
              backdropFilter: platformSettings().reduceTransparency ? "none" : "blur(14px)",
              boxShadow: "0 8 24 #00000055",
            }}
          >
            <Text class="text-sm font-medium" style={{ color: colors.ink }}>{text()}</Text>
          </View>
        </Overlay>
      </If>
    </Toast.Provider>
  );
}

export function SafeArea(props: ViewProps) {
  return (
    <View
      class="min-h-0 min-w-0"
      layoutInset={windowMetrics().safeAreaInsets}
      style={[{ width: windowMetrics().width, height: windowMetrics().height }, props.style]}
    >
      {props.children}
    </View>
  );
}
