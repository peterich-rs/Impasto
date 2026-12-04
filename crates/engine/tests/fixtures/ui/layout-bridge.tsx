import { scene } from "scene";
import { boot, onLayout, scene as typedScene } from "@impasto/solid-renderer";
import { View } from "@impasto/solid-renderer/host";
import { createRenderEffect, createSignal } from "solid-js";

const api = scene as typeof typedScene & {
  queueText(node: number, value: string): void;
};
const native = api.onLayout;
const registrations: number[] = [];
api.onLayout = (callback, nodes) => {
  registrations.push(callback ? nodes?.length ?? -1 : 0);
  native(callback, nodes);
};

let setWatching = (_active: boolean) => {};
let setFailNext = (_fail: boolean) => {};
let triggerEmptyBatch = () => {};
boot(() => {
  const [watching, watch] = createSignal(false);
  const [failNext, fail] = createSignal(false);
  const [pulse, setPulse] = createSignal(0);
  setWatching = watch;
  setFailNext = fail;
  triggerEmptyBatch = () => setPulse(value => value + 1);
  const nodes = Array.from({ length: 100 }, () => api.createElement("view"));
  createRenderEffect(pulse, () => {});
  createRenderEffect(
    () => ({ active: watching(), fail: failNext() }),
    ({ active, fail }) => {
      if (!active) return;
      const remove = nodes.map(node => onLayout(() => {}, [node]));
      if (fail) api.queueText(0, "fail-commit");
      return () => remove.forEach(stop => stop());
    },
  );
  return <View>{nodes}</View>;
});
let turn = 0;
const stop = setInterval(() => {
  if (++turn === 1) {
    setWatching(true);
  } else if (turn === 2) {
    if (registrations.join() !== "100") throw new Error(`layout mount: ${registrations}`);
    setWatching(false);
  } else if (turn === 3) {
    if (registrations.join() !== "100,0") throw new Error(`layout cleanup: ${registrations}`);
    setFailNext(true);
    setWatching(true);
  } else if (turn === 4) {
    if (registrations.join() !== "100,0") throw new Error(`failed batch leaked registration: ${registrations}`);
    triggerEmptyBatch();
  } else {
    if (registrations.join() !== "100,0,100") throw new Error(`layout recovery: ${registrations}`);
    console.log("layout bridge verified");
    clearInterval(stop);
  }
}, 10);
