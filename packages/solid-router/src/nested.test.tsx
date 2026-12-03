import { advanceFrames, assert, fire, screen, test } from "impasto:test";
import { createSignal } from "solid-js";
import { scene, Text, type NodeHandle } from "@impasto/solid-renderer";
import { View } from "@impasto/solid-renderer/host";
import { createRouter, type RouteDef } from "./stack.ts";
import { Outlet, RouterView, StackTransition } from "./view.tsx";

function childCount(parent: NodeHandle): number {
  let count = 0;
  let child = scene.firstChild(parent);
  while (child !== 0) {
    count += 1;
    child = scene.nextSibling(child);
  }
  return count;
}

test("nested Outlet single-mount, LCA guard ordering, transparentModal and modal predictive back", async () => {
  const order: string[] = [];
  let outerMounts = 0;
  let middleMounts = 0;
  const innerMounts: string[] = [];
  let outerFocusBtn = 0;
  let modalFocusBtn = 0;
  let rootClicks = 0;
  let modalRoot: NodeHandle = 0;

  const Outer = () => {
    outerMounts += 1;
    return <View style={{ width: "100%", height: "100%" }}><Outlet /></View>;
  };
  const Middle = () => {
    middleMounts += 1;
    return <View style={{ width: "100%", height: "100%" }}><Outlet /></View>;
  };
  const Leaf = (name: string) => () => {
    innerMounts.push(name);
    return (
      <View
        focusable
        ref={(node) => {
          if (node && name === "a1") outerFocusBtn = node;
        }}
        onClick={() => { rootClicks += 1; }}
        style={{ width: 120, height: 48 }}
      >
        <Text>{name}</Text>
      </View>
    );
  };
  const ModalPage = () => (
    <View
      ref={(node) => {
        if (node) modalRoot = node;
      }}
      style={{ width: "100%", height: "100%" }}
    >
      <View
        focusable
        ref={(node) => {
          if (node) modalFocusBtn = node;
        }}
        style={{ width: 100, height: 44 }}
      >
        <Text>modal-btn</Text>
      </View>
    </View>
  );

  const nestedDefs: RouteDef[] = [
    {
      path: "/app",
      component: Outer,
      beforeLeave: () => { order.push("leave:app"); },
      beforeEnter: () => { order.push("enter:app"); },
      children: [
        {
          path: "section",
          component: Middle,
          beforeLeave: () => { order.push("leave:section"); },
          beforeEnter: () => { order.push("enter:section"); },
          children: [
            {
              path: "a1",
              component: Leaf("a1"),
              beforeLeave: () => { order.push("leave:a1"); },
              beforeEnter: () => { order.push("enter:a1"); },
            },
            {
              path: "a2",
              component: Leaf("a2"),
              beforeLeave: () => { order.push("leave:a2"); },
              beforeEnter: () => { order.push("enter:a2"); },
            },
          ],
        },
        {
          path: "other",
          component: Leaf("other"),
          beforeLeave: () => { order.push("leave:other"); },
          beforeEnter: () => { order.push("enter:other"); },
        },
      ],
    },
    {
      path: "/sheet",
      presentation: "transparentModal",
      component: ModalPage,
    },
  ];

  const router = createRouter(nestedDefs, { initial: "/app/section/a1", linking: false });
  await screen.mount(() => <RouterView router={router} />);
  await advanceFrames();
  assert.equal(outerMounts, 1);
  assert.equal(middleMounts, 1);
  assert.deepEqual(innerMounts, ["a1"]);

  // Sibling navigation under common ancestors: single mount + leaf-only guards.
  order.length = 0;
  assert.equal(await router.push("/app/section/a2"), "committed");
  await advanceFrames();
  assert.equal(outerMounts, 1);
  assert.equal(middleMounts, 1);
  assert.deepEqual(innerMounts, ["a1", "a2"]);
  assert.deepEqual(order, ["leave:a1", "enter:a2"]);
  assert.equal(router.depth(), 2);

  // Navigate to a sibling branch sharing only `/app`: leaves section & a2 leaf->LCA, enters other.
  order.length = 0;
  assert.equal(await router.push("/app/other"), "committed");
  await advanceFrames();
  assert.equal(outerMounts, 1);
  assert.deepEqual(order, ["leave:a2", "leave:section", "enter:other"]);
  assert.equal(router.depth(), 3);

  // Pop back to `a2` -> `a1` keeping Outer mounted once.
  order.length = 0;
  assert.equal(await router.pop(), "committed");
  await advanceFrames();
  assert.deepEqual(order, ["leave:other", "enter:section", "enter:a2"]);
  order.length = 0;
  assert.equal(await router.pop(), "committed");
  await advanceFrames();
  assert.deepEqual(order, ["leave:a2", "enter:a1"]);
  assert.equal(outerMounts, 1);

  // Focus button in `a1` and verify it is clickable before modal opens.
  scene.focus(outerFocusBtn);
  assert.equal(scene.focused(), outerFocusBtn);
  await fire.click(outerFocusBtn);
  assert.equal(rootClicks, 1);

  assert.equal(await router.push("/sheet"), "committed");
  await advanceFrames();
  for (const entry of router.stack()) router.complete(entry);
  await advanceFrames();

  assert.equal(router.stack().length, 2);
  assert.equal(router.stack()[0]?.phase, "live");
  const firstRect = scene.rect(outerFocusBtn);
  assert.ok(firstRect.w > 0, "underlying page remains rendered under transparentModal");
  // Underlying page cannot receive pointer clicks while transparentModal is active.
  let blocked = false;
  try {
    await fire.click(outerFocusBtn);
  } catch {
    blocked = true;
  }
  assert.equal(blocked, true, "transparentModal blocks pointer hits to underlying page");
  assert.equal(rootClicks, 1);

  // Modal focus & vertical predictive back without back scrim on underlying page.
  scene.focus(modalFocusBtn);
  assert.equal(scene.focused(), modalFocusBtn);
  const restModalY = scene.sceneRect(modalRoot).y;
  const routerStackNode = scene.parent(scene.parent(scene.parent(modalRoot)));
  const cardHost = scene.firstChild(routerStackNode);
  const cardHostChildrenBefore = childCount(cardHost);
  await fire.back("start", 1);
  await fire.back("progress", 0.5);
  await advanceFrames();
  assert.ok(scene.sceneRect(modalRoot).y > restModalY, "modal translates vertically during predictive back");
  assert.equal(childCount(cardHost), cardHostChildrenBefore, "no back scrim added for modal preview");
  await fire.back("cancel");
  await advanceFrames();
  assert.equal(scene.sceneRect(modalRoot).y, restModalY, "modal translation resets on cancel");
  assert.equal(scene.focused(), modalFocusBtn, "focus restored on modal after predictive back cancel");

  // Dismiss transparentModal and restore focus to underlying page's last focused node.
  assert.equal(await router.pop(), "committed");
  await advanceFrames();
  for (const entry of router.stack()) router.complete(entry);
  await advanceFrames();
  assert.equal(scene.focused(), outerFocusBtn);
});

test("StackTransition invokes onCancel when interrupted before onDone", async () => {
  let cancels = 0;
  const [phase, setPhase] = createSignal<"enter" | "exit">("enter");
  await screen.mount(() => (
    <StackTransition
      phase={phase()}
      onDone={() => {}}
      onCancel={() => { cancels += 1; }}
    >
      <View style={{ width: 100, height: 100 }} />
    </StackTransition>
  ));
  await advanceFrames();
  setPhase("exit");
  await advanceFrames();
  assert.ok(cancels >= 1, "StackTransition invokes onCancel when interrupted");
});
