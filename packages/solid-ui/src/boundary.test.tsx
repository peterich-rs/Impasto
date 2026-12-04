import { assert, screen, test } from "impasto:test";
import { Errored, createSignal } from "solid-js";
import { Text } from "@impasto/solid-renderer";
import { View } from "@impasto/solid-renderer/host";

function Fault(props: { read: () => boolean }) {
  if (props.read()) throw new Error("boom");
  return <Text>healthy</Text>;
}

test("the error boundary replaces its content in the live scene", async () => {
  const [fault, setFault] = createSignal(true);
  await screen.mount(() => (
    <View><Errored fallback={() => <Text>fallback</Text>}>
      <Fault read={fault} />
    </Errored></View>
  ));
  assert.equal((await screen.nodes("text", "fallback")).length, 1);
  setFault(false);
  await screen.mount(() => (
    <View><Errored fallback={() => <Text>fallback</Text>}>
      <Fault read={fault} />
    </Errored></View>
  ));
  assert.equal((await screen.nodes("text", "healthy")).length, 1);
  assert.equal((await screen.nodes("text", "fallback")).length, 0);
});


test("the error boundary catches undefined and functions and resets in place", async () => {
  const [failure, setFailure] = createSignal<"undefined" | "function" | "ok">("undefined");
  let functionCalls = 0;
  const thrown = () => { functionCalls++; };
  const caught: unknown[] = [];
  let reset = () => {};
  function Content() {
    if (failure() === "undefined") throw undefined;
    if (failure() === "function") throw thrown;
    return <Text>healthy after reset</Text>;
  }
  await screen.mount(() => <View>
    <Errored fallback={(error, retry) => {
      caught.push(error);
      reset = retry;
      return <Text>caught</Text>;
    }}>
      <Content />
    </Errored>
  </View>);
  assert.ok(await screen.byText("caught"));
  assert.deepEqual(caught, [undefined]);
  setFailure("function");
  reset();
  await screen.advanceFrames();
  await screen.advanceFrames();
  assert.ok(await screen.byText("caught"));
  assert.deepEqual(caught, [undefined, thrown]);
  assert.equal(functionCalls, 0);
  setFailure("ok");
  reset();
  await screen.advanceFrames();
  assert.ok(await screen.byText("healthy after reset"));
  assert.equal((await screen.nodes("text", "caught")).length, 0);
});
