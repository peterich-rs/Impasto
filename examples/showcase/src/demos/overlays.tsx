import { cleanup, Overlay, registerTopLayer, signal, Text, View, type Node } from "impasto";
import { createMotion } from "impasto/motion";
import { ActionButton, Card, Chip, PageHeader, Section, usePalette } from "../components/chrome";

interface ToastItem {
  id: number;
  kind: "info" | "success" | "warning" | "error";
  title: string;
  undoable?: boolean;
}

const overlayMotion = createMotion();

export function OverlaysDemo() {
  const palette = usePalette();
  const anchorNode = signal<Node | null>(null);
  const popoverOpen = signal(false);
  const placement = signal<"bottom" | "top" | "left" | "right">("bottom");
  const modalOpen = signal(false);
  const undoneCount = signal(0);
  const toasts = signal<readonly ToastItem[]>([]);
  let nextId = 1;

  const dismissToast = (id: number) => {
    toasts.update((list) => list.filter((t) => t.id !== id));
  };

  const pushToast = (kind: ToastItem["kind"], title: string, undoable = false) => {
    const id = nextId++;
    toasts.update((list) => [{ id, kind, title, undoable }, ...list].slice(0, 4));
  };

  const disposeTop = registerTopLayer(() => (
    <If when={modalOpen() || toasts().length > 0}>
      <View
        pointerEvents="box-none"
        style={{
          position: "absolute",
          top: 0,
          right: 0,
          bottom: 0,
          left: 0,
          pointerEvents: modalOpen() ? "auto" : "box-none",
        }}
      >
        <If when={modalOpen()}>
          <View
            ref={(node) => {
              const handle = overlayMotion.play(overlayMotion.fadeIn(node, { duration: 150 }));
              cleanup(() => handle.stop());
            }}
            role="button"
            accessibilityLabel="Modal Backdrop"
            onClick={() => modalOpen.set(false)}
            style={{
              position: "absolute",
              top: 0,
              right: 0,
              bottom: 0,
              left: 0,
              backgroundColor: "rgba(15, 23, 42, 0.45)",
              alignItems: "center",
              justifyContent: "center",
              padding: 24,
            }}
          >
            <View
              ref={(node) => {
                const handle = overlayMotion.play(overlayMotion.scaleIn(node));
                cleanup(() => handle.stop());
              }}
              style={{
                width: 340,
                padding: 20,
                borderRadius: 14,
                borderWidth: 1,
                borderColor: palette().border,
                backgroundColor: palette().surface,
                boxShadow: "0px 16px 32px rgba(0, 0, 0, 0.28)",
                gap: 12,
              }}
            >
              <Text style={{ fontSize: 16, fontWeight: "700", color: palette().text }}>
                Top-Layer Dialog
              </Text>
              <Text style={{ fontSize: 13, color: palette().muted }}>
                Mounted via registerTopLayer with native MotionTimeline entrance animations above every scroll viewport.
              </Text>
              <View style={{ flexDirection: "row", justifyContent: "flex-end", gap: 8 }}>
                <ActionButton
                  label="Confirm Dialog"
                  variant="primary"
                  onClick={() => {
                    modalOpen.set(false);
                    pushToast("success", "Dialog action confirmed");
                  }}
                />
                <ActionButton label="Close Dialog" onClick={() => modalOpen.set(false)} />
              </View>
            </View>
          </View>
        </If>

        <If when={toasts().length > 0}>
          <View
            pointerEvents="box-none"
            style={{
              position: "absolute",
              right: 20,
              bottom: 20,
              width: 300,
              gap: 8,
            }}
          >
            <Each of={toasts()} key={(t) => t.id}>
              {(toast) => {
                const barColor = () => {
                  const p = palette();
                  const k = toast().kind;
                  if (k === "success") return p.success;
                  if (k === "warning") return p.warning;
                  if (k === "error") return p.danger;
                  return p.accent;
                };
                return (
                  <View
                    ref={(node) => {
                      const handle = overlayMotion.play(
                        overlayMotion.slideIn(node, { distance: 16 }),
                      );
                      cleanup(() => handle.stop());
                    }}
                    style={{
                      flexDirection: "row",
                      alignItems: "center",
                      justifyContent: "space-between",
                      gap: 10,
                      paddingHorizontal: 12,
                      paddingVertical: 10,
                      borderRadius: 10,
                      borderWidth: 1,
                      borderColor: palette().border,
                      borderLeftWidth: 4,
                      borderLeftColor: barColor(),
                      backgroundColor: palette().surface,
                      boxShadow: "0px 8px 18px rgba(0, 0, 0, 0.16)",
                    }}
                  >
                    <Text style={{ flex: 1, fontSize: 13, color: palette().text }}>
                      {toast().title}
                    </Text>
                    <If when={toast().undoable}>
                      <ActionButton
                        label="Undo"
                        onClick={() => {
                          undoneCount.update((n) => n + 1);
                          dismissToast(toast().id);
                        }}
                      />
                    </If>
                    <ActionButton
                      label="Dismiss"
                      onClick={() => dismissToast(toast().id)}
                    />
                  </View>
                );
              }}
            </Each>
          </View>
        </If>
      </View>
    </If>
  ));
  cleanup(disposeTop);

  return (
    <View style={{ gap: 18 }}>
      <PageHeader
        title="Overlays & Toasts"
        subtitle="Anchored <Overlay> popovers, registerTopLayer modal stacking, and interactive undoable toast notifications."
        badge="Interaction"
      />

      <Section title="Anchored Popover">
        <Card>
          <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 8 }}>
            <Each of={["bottom", "top", "left", "right"] as const}>
              {(dir) => (
                <Chip
                  label={`Place ${dir()}`}
                  selected={placement() === dir()}
                  onClick={() => placement.set(dir())}
                />
              )}
            </Each>
          </View>
          <View style={{ flexDirection: "row", gap: 12, paddingVertical: 16 }}>
            <View ref={anchorNode}>
              <ActionButton
                label={popoverOpen() ? "Close Popover" : "Open Anchored Popover"}
                variant="primary"
                onClick={() => popoverOpen.update((v) => !v)}
              />
            </View>
            <ActionButton label="Open Modal" onClick={() => modalOpen.set(true)} />
          </View>
          <If when={popoverOpen()}>
            <Overlay
              ref={(node) => {
                const handle = overlayMotion.play(overlayMotion.scaleIn(node));
                cleanup(() => handle.stop());
              }}
              anchor={anchorNode()}
              placement={placement()}
              onPressOutside={() => popoverOpen.set(false)}
              onCancel={() => popoverOpen.set(false)}
              style={{
                width: 240,
                padding: 12,
                borderRadius: 10,
                borderWidth: 1,
                borderColor: palette().border,
                backgroundColor: palette().surface,
                boxShadow: "0px 10px 24px rgba(0, 0, 0, 0.18)",
                gap: 8,
              }}
            >
              <Text style={{ fontSize: 13, fontWeight: "600", color: palette().text }}>
                Anchored Popover ({placement()})
              </Text>
              <Text style={{ fontSize: 12, color: palette().muted }}>
                Click outside or press Escape to dismiss.
              </Text>
              <ActionButton label="Dismiss Popover" onClick={() => popoverOpen.set(false)} />
            </Overlay>
          </If>
        </Card>
      </Section>

      <Section title="Toast Queue" description="Trigger info, status, or undoable toasts rendered in the top layer.">
        <Card>
          <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 8 }}>
            <ActionButton
              label="Info Toast"
              onClick={() => pushToast("info", "Sync snapshot queued")}
            />
            <ActionButton
              label="Success Toast"
              variant="primary"
              onClick={() => pushToast("success", "Archive complete")}
            />
            <ActionButton
              label="Warning Toast"
              onClick={() => pushToast("warning", "Frame budget tight at 7.9ms")}
            />
            <ActionButton
              label="Undo Toast"
              variant="danger"
              onClick={() => pushToast("error", "Deleted Draft", true)}
            />
          </View>
          <Text style={{ fontSize: 12, color: palette().muted }}>
            Active toasts: {toasts().length} · Undo actions triggered: {undoneCount()}
          </Text>
        </Card>
      </Section>
    </View>
  );
}
