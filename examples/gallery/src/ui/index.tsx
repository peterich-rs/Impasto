import {
  Overlay, Text, View, cleanup, context, onBack, platformSettings, signal, windowMetrics,
  type Child, type TextProps, type ViewProps,
} from "impasto";
import { colors } from "../widgets/stocks/theme.ts";

export const Role = { Button: "button" };
export const useTheme = () => platformSettings;

export function Column(props: ViewProps) {
  return <View class="flex-col" {...props} />;
}
export function Row(props: ViewProps) {
  return <View class="flex-row" {...props} />;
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

export function Button(props: ViewProps & {
  label: string; labelProps?: TextProps; icon?: Child; iconOnly?: boolean; variant?: "primary" | "secondary";
}) {
  return <View class="flex-row items-center justify-center" style={props.style} focusable role="button"
    accessibilityLabel={props.accessibilityLabel ?? props.label} onClick={props.onClick}
    hoverStyle={{ opacity: 0.9 }} activeStyle={{ opacity: 0.8 }}>
    {props.icon}
    <If when={!props.iconOnly}><Text {...props.labelProps}>{props.label}</Text></If>
  </View>;
}

const TabSelection = context<{ value: () => string | undefined; select: (value: string) => void }>({
  value: () => undefined,
  select() {},
});
export const Tabs = {
  Root(props: ViewProps & { value?: string; onValueChange: (value: string) => void }) {
    return <TabSelection.Provider value={{ value: () => props.value, select: props.onValueChange }}>
      <View style={props.style}>{props.children}</View>
    </TabSelection.Provider>;
  },
  List(props: ViewProps) {
    return <Row role="tablist" focusGroup={{ orientation: "horizontal", loop: true }} {...props} />;
  },
  Trigger(props: ViewProps & { value: string }) {
    const tabs = TabSelection();
    return <View role="tab" focusable group={props.group} state={{ selected: tabs.value() === props.value }}
      accessibilityLabel={props.accessibilityLabel} style={props.style} selectedStyle={props.selectedStyle}
      onClick={() => tabs.select(props.value)}>{props.children}</View>;
  },
};

type ModalProps = { open: boolean; onClose: () => void; onClosed?: () => void; title?: string; style?: ViewProps["style"]; children?: Child };

function Modal(props: ModalProps & { sheet?: boolean }) {
  cleanup(onBack(() => { props.onClose(); return true; }));
  cleanup(() => props.onClosed?.());
  return <Overlay class="absolute inset-0 items-center bg-black/50"
    style={{ justifyContent: props.sheet ? "flex-end" : "center" }}
    onCancel={props.onClose}>
    <View class="absolute inset-0" onClick={props.onClose} />
    <View class="gap-3 rounded-xl p-4" style={[{ width: 400, maxWidth: "94%", backgroundColor: colors.bar }, props.style]}>
      <If when={props.title}><Text class="text-lg font-semibold" style={{ color: colors.ink }}>{props.title}</Text></If>
      {props.children}
    </View>
  </Overlay>;
}

export function Dialog(props: ModalProps) {
  return <If when={props.open}><Modal {...props} /></If>;
}
export function Sheet(props: ModalProps) {
  return <If when={props.open}><Modal {...props} sheet /></If>;
}

const Toast = context<{ show(options: { text: string }): void }>({ show() {} });
export const useToast = Toast;
export function ToastHost(props: { children?: Child }) {
  const text = signal("");
  let timer: ReturnType<typeof setTimeout> | undefined;
  cleanup(() => clearTimeout(timer));
  function show(options: { text: string }) {
    text.set(options.text);
    clearTimeout(timer);
    timer = setTimeout(() => text.set(""), 2600);
  }
  return <Toast.Provider value={{ show }}>
    {props.children}
    <If when={text()}><Overlay class="absolute bottom-24 left-0 right-0 items-center" pointerEvents="none">
      <Text class="rounded-lg bg-zinc-900 px-3 py-2 text-sm text-white">{text()}</Text>
    </Overlay></If>
  </Toast.Provider>;
}

export function SafeArea(props: ViewProps) {
  return <View class="min-h-0 min-w-0" layoutInset={windowMetrics().safeAreaInsets}
    style={[{ width: windowMetrics().width, height: windowMetrics().height }, props.style]}>
    {props.children}
  </View>;
}
