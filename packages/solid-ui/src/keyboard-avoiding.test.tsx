import { advanceFrames, assert, screen, test } from "impasto:test";
import { scene, type NodeHandle } from "@impasto/solid-renderer";
import { KeyboardAvoidingView, ScrollArea, View } from "./index.tsx";

test("keyboard avoidance scrolls only its own focused subtree", async () => {
  let first: NodeHandle = 0;
  let second: NodeHandle = 0;
  let outside: NodeHandle = 0;
  let insideScroll: NodeHandle = 0;
  let outsideScroll: NodeHandle = 0;
  await screen.viewport(360, 640, 1, { keyboardBottom: 340 });
  await screen.mount(() => (
    <View style={{ flexDirection: "row", height: 400 }}>
      <KeyboardAvoidingView behavior="scroll" style={{ width: 180 }}>
        <ScrollArea ref={node => { insideScroll = node ?? 0; }}>
          <View focusable ref={node => { first = node ?? 0; }} style={{ height: 40, flexShrink: 0 }} />
          <View style={{ height: 330, flexShrink: 0 }} />
          <View focusable ref={node => { second = node ?? 0; }} style={{ height: 40, flexShrink: 0 }} />
          <View style={{ height: 100, flexShrink: 0 }} />
        </ScrollArea>
      </KeyboardAvoidingView>
      <ScrollArea ref={node => { outsideScroll = node ?? 0; }} style={{ width: 180 }}>
        <View style={{ height: 330, flexShrink: 0 }} />
        <View focusable ref={node => { outside = node ?? 0; }} style={{ height: 40, flexShrink: 0 }} />
        <View style={{ height: 100, flexShrink: 0 }} />
      </ScrollArea>
    </View>
  ));
  scene.focus(outside);
  await advanceFrames(20);
  assert.equal(scene.scrollOffset(outsideScroll).y, 0);
  scene.focus(first);
  await advanceFrames(20);
  assert.equal(scene.scrollOffset(insideScroll).y, 0);
  scene.focus(second);
  await advanceFrames(20);
  assert.ok(scene.scrollOffset(insideScroll).y > 0);
  await screen.viewport(360, 640);
});

test("translate keyboard avoidance animates with keyboardAnimation without double-translating on settle", async () => {
  let target: NodeHandle = 0;
  let metricsListener: ((next: ReturnType<typeof scene.windowMetrics>) => void) | undefined;
  const origOnMetrics = scene.onWindowMetrics;
  const origWindowMetrics = scene.windowMetrics;
  const origAnimateTiming = scene.animateTiming;
  let currentMetrics = {
    ...origWindowMetrics(),
    width: 360,
    height: 640,
    viewInsets: { top: 0, right: 0, bottom: 0, left: 0 },
  };
  const calls: Array<{ prop: string; from: number; to: number; durationMs: number; easing: unknown }> = [];
  (scene as { windowMetrics: typeof scene.windowMetrics }).windowMetrics = () => currentMetrics;
  (scene as { onWindowMetrics: typeof scene.onWindowMetrics }).onWindowMetrics = cb => {
    metricsListener = cb;
    return origOnMetrics(cb);
  };
  (scene as { animateTiming: typeof scene.animateTiming }).animateTiming = (
    id, prop, from, to, durationMs, easing, delayMs, onDone,
  ) => {
    calls.push({ prop, from, to, durationMs, easing });
    return origAnimateTiming(id, prop, from, to, durationMs, easing, delayMs, onDone);
  };
  try {
    await screen.mount(() => (
      <KeyboardAvoidingView behavior="translate" style={{ width: 360, height: 640 }}>
        <View ref={node => { target = node ?? 0; }} style={{ height: 40 }} />
      </KeyboardAvoidingView>
    ));
    const baseY = scene.sceneRect(target).y;
    currentMetrics = {
      ...currentMetrics,
      viewInsets: { top: 0, right: 0, bottom: 240, left: 0 },
      keyboardAnimation: { durationMs: 80, curve: "ios-keyboard" },
    };
    metricsListener?.(currentMetrics);
    await advanceFrames(1);
    assert.equal(calls.length, 1);
    assert.equal(calls[0]!.prop, "translateY");
    assert.equal(calls[0]!.from, 0);
    assert.equal(calls[0]!.to, -240);
    assert.equal(calls[0]!.durationMs, 80);
    await advanceFrames(12);
    assert.equal(scene.sceneRect(target).y, baseY - 240);
  } finally {
    (scene as { windowMetrics: typeof scene.windowMetrics }).windowMetrics = origWindowMetrics;
    (scene as { onWindowMetrics: typeof scene.onWindowMetrics }).onWindowMetrics = origOnMetrics;
    (scene as { animateTiming: typeof scene.animateTiming }).animateTiming = origAnimateTiming;
  }
});
