import { cleanup, effect, signal, Text, View, type AnimationHandle, type Node } from "impasto";
import { bindMotion, decay, motionValue, parallel, play, spring } from "impasto/motion";
import { ActionButton, Card, MonoLabel, PageHeader, Section, usePalette } from "../components/chrome";

export function GesturesDemo() {
  const palette = usePalette();
  const puckNode = signal<Node | null>(null);
  const puckX = signal(0);
  const puckY = signal(0);
  const puckXMV = motionValue(0);
  const puckYMV = motionValue(0);
  const wheelScale = signal(1);
  const wheelOffset = signal({ x: 0, y: 0 });
  const hovered = signal(false);
  const hitSlopCount = signal(0);
  const events = signal<readonly { id: number; text: string }[]>([]);
  let nextId = 1;
  let puckHandle: AnimationHandle | null = null;

  const stopPuck = () => {
    puckHandle?.stop();
    puckHandle = null;
  };

  effect(() => {
    const node = puckNode();
    if (!node) return;
    return bindMotion(node, { translateX: puckXMV, translateY: puckYMV });
  });

  cleanup(() => {
    stopPuck();
    puckXMV.dispose();
    puckYMV.dispose();
  });

  const logEvent = (text: string) => {
    const id = nextId++;
    events.update((list) => [{ id, text }, ...list].slice(0, 8));
  };

  return (
    <View style={{ gap: 18 }}>
      <PageHeader
        title="Gestures & Hit Testing"
        subtitle="Multi-recognizer drag/tap/double-tap/long-press/swipe, decay fling bounce, hitSlop expansion, and pointer hover/wheel."
        badge="Interaction"
      />

      <Section title="Draggable Puck & Multi-Gesture Target">
        <Card>
          <View style={{ flexDirection: "row", justifyContent: "space-between", alignItems: "center" }}>
            <Text style={{ fontSize: 12, color: palette().muted }}>
              Offset: ({Math.round(puckX())}, {Math.round(puckY())})
            </Text>
            <ActionButton
              label="Center Puck"
              onClick={() => {
                stopPuck();
                puckX.set(0);
                puckY.set(0);
                puckHandle = play(
                  parallel(
                    spring(puckXMV, 0, { stiffness: 320, damping: 24 }),
                    spring(puckYMV, 0, { stiffness: 320, damping: 24 }),
                  ),
                );
                logEvent("reset puck");
              }}
            />
          </View>
          <View
            style={{
              height: 180,
              borderRadius: 10,
              borderWidth: 1,
              borderColor: palette().border,
              backgroundColor: palette().surfaceAlt,
              alignItems: "center",
              justifyContent: "center",
              overflow: "hidden",
            }}
          >
            <View
              ref={puckNode}
              role="button"
              accessibilityLabel="Gesture Puck"
              dragClaim="free"
              recognizers={{
                tap: true,
                doubleTapMs: 300,
                longPress: true,
                drag: "free",
                swipe: true,
              }}
              onClick={() => logEvent("tap")}
              onDoubleTap={() => logEvent("doubleTap")}
              onLongPress={() => logEvent("longPress")}
              onSwipe={(e) => logEvent(`swipe ${e.direction} (vx=${Math.round(e.vx)})`)}
              onDragBegin={() => {
                stopPuck();
                logEvent("dragBegin");
              }}
              onDragBy={(dx, dy) => {
                const nx = Math.max(-110, Math.min(110, puckXMV.get() + dx));
                const ny = Math.max(-48, Math.min(48, puckYMV.get() + dy));
                puckXMV.set(nx);
                puckYMV.set(ny);
                puckX.set(nx);
                puckY.set(ny);
              }}
              onDragEnd={(vx, vy) => {
                logEvent("dragEnd");
                if (Math.hypot(vx, vy) > 80) {
                  stopPuck();
                  const handle = play(
                    parallel(
                      decay(puckXMV, { velocity: vx, deceleration: 0.994, clamp: [-110, 110], bounce: true }),
                      decay(puckYMV, { velocity: vy, deceleration: 0.994, clamp: [-48, 48], bounce: true }),
                    ),
                  );
                  puckHandle = handle;
                  void handle.finished.then(() => {
                    if (puckHandle === handle) puckHandle = null;
                    puckX.set(puckXMV.get());
                    puckY.set(puckYMV.get());
                  });
                }
              }}
              style={{
                width: 96,
                height: 54,
                borderRadius: 12,
                backgroundColor: palette().accent,
                alignItems: "center",
                justifyContent: "center",
              }}
            >
              <Text style={{ fontSize: 12, fontWeight: "700", color: palette().accentText }}>
                Drag / Tap Me
              </Text>
            </View>
          </View>
        </Card>
      </Section>

      <View style={{ flexDirection: "row", flexWrap: "wrap", gap: 12 }}>
        <Card style={{ flex: 1, minWidth: 260 }}>
          <Text style={{ fontSize: 14, fontWeight: "600", color: palette().text }}>
            hitSlop Target (+18pt Margin)
          </Text>
          <Text style={{ fontSize: 12, color: palette().muted }}>
            Clicks within 18pt outside the visible pill still hit the button: {hitSlopCount()}
          </Text>
          <View
            style={{
              height: 92,
              alignItems: "center",
              justifyContent: "center",
              borderRadius: 8,
              borderWidth: 1,
              borderColor: palette().border,
            }}
          >
            <View
              role="button"
              focusable
              accessibilityLabel="Expanded Hit Target"
              hitSlop={18}
              onClick={() => {
                hitSlopCount.update((n) => n + 1);
                logEvent("hitSlop press");
              }}
              style={{
                paddingHorizontal: 14,
                paddingVertical: 6,
                borderRadius: 6,
                backgroundColor: palette().accent,
              }}
            >
              <Text style={{ fontSize: 12, fontWeight: "600", color: palette().accentText }}>
                Small Visual Pill
              </Text>
            </View>
          </View>
        </Card>

        <Card style={{ flex: 1, minWidth: 260 }}>
          <Text style={{ fontSize: 14, fontWeight: "600", color: palette().text }}>
            Hover & Wheel Pad
          </Text>
          <Text style={{ fontSize: 12, color: palette().muted }}>
            Hovered: {hovered() ? "yes" : "no"} · Scale: {wheelScale().toFixed(2)} · Pan: (
            {Math.round(wheelOffset().x)}, {Math.round(wheelOffset().y)})
          </Text>
          <View
            onPointerEnter={() => hovered.set(true)}
            onPointerLeave={() => hovered.set(false)}
            onWheel={(dx, dy, e) => {
              e.stopPropagation();
              if ("ctrlKey" in e && e.ctrlKey) {
                wheelScale.update((s) => Math.max(0.5, Math.min(2.5, s - dy * 0.01)));
              } else {
                wheelOffset.update((pos) => ({
                  x: pos.x + dx * 0.4,
                  y: pos.y + dy * 0.4,
                }));
              }
            }}
            style={{
              height: 92,
              borderRadius: 8,
              borderWidth: 1,
              borderColor: hovered() ? palette().accent : palette().border,
              backgroundColor: hovered() ? palette().accentSoft : palette().surfaceAlt,
              alignItems: "center",
              justifyContent: "center",
            }}
          >
            <Text style={{ fontSize: 12, color: palette().text }}>
              Hover or Wheel (Ctrl+Wheel Zooms)
            </Text>
          </View>
        </Card>
      </View>

      <Section title="Gesture Trace">
        <Card>
          <If
            when={events().length > 0}
            else={<Text style={{ fontSize: 12, color: palette().muted }}>No gestures yet.</Text>}
          >
            <Each of={events()} key={(item) => item.id}>
              {(item) => <MonoLabel>{item().text}</MonoLabel>}
            </Each>
          </If>
        </Card>
      </Section>
    </View>
  );
}
