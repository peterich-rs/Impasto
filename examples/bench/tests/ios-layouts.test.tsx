import { assert, fire, screen, test } from "impasto:test";
import { BenchApp } from "../src/ios/app";
import {
  dragVelocityToNormalizedPerSec,
  dragVelocityToPerSec,
  getTargetNode,
  getTargetRect,
} from "../src/ios/gestures";
import { FULL_JOURNEY } from "../src/ios/journey";
import { createBenchStore } from "../src/ios/store";
import { datasetCountsFor } from "../src/ios/types";

test("velocity helpers convert engine pt/ms to MotionTimeline units/s", () => {
  assert.equal(dragVelocityToPerSec(0.35), 350);
  assert.equal(dragVelocityToNormalizedPerSec(0.4, 400, 1), 1);
  assert.equal(dragVelocityToNormalizedPerSec(0.4, 400, -1), -1);
});

test("Heavy stress scales datasets explicitly without uniform multiplication bugs", () => {
  const std = datasetCountsFor("standard");
  const heavy = datasetCountsFor("heavy");
  assert.equal(std.mailCount, 1500);
  assert.equal(heavy.mailCount, 4500);
  assert.equal(std.bentoCards, 8);
  assert.equal(heavy.bentoCards, 18);
  assert.equal(std.stickySections, 24);
  assert.equal(heavy.stickySections, 48);
});

test("Unified BenchApp completes the full 12-layout cross-page user journey with real inputs", async () => {
  await screen.viewport(1220, 920);
  const store = createBenchStore({ stress: "standard", seed: 42, benchmarkMode: true });
  await screen.mount(() => <BenchApp store={store} />);
  await screen.advanceFrames(4, 16);

  const visitedPages = new Set<string>([store.currentPage()]);

  for (const step of FULL_JOURNEY) {
    visitedPages.add(store.currentPage());
    const ready = store.evaluateAssertion(step.readyWhen as never);
    assert.ok(ready.ok, `Step ${step.id} readyWhen(${step.readyWhen}) failed: ${ready.detail}`);

    const targetNode = getTargetNode(step.target);
    assert.ok(targetNode !== null, `Step ${step.id} target ${step.target} not registered`);
    const rect = getTargetRect(step.target) ?? screen.rect(targetNode);
    assert.ok(rect !== null, `Step ${step.id} target ${step.target} missing live rect`);

    const inp = step.input;
    if (inp.kind === "tap") {
      const cx = rect.x + rect.width * (inp.rx ?? 0.5);
      const cy = rect.y + rect.height * (inp.ry ?? 0.5);
      await fire.pointer("down", { x: cx, y: cy });
      await screen.advanceFrames(1, 16);
      await fire.pointer("up", { x: cx, y: cy });
    } else if (inp.kind === "doubleTap") {
      const cx = rect.x + rect.width * (inp.rx ?? 0.5);
      const cy = rect.y + rect.height * (inp.ry ?? 0.5);
      await fire.pointer("down", { x: cx, y: cy });
      await fire.pointer("up", { x: cx, y: cy });
      await screen.advanceFrames(2, 16);
      await fire.pointer("down", { x: cx, y: cy });
      await fire.pointer("up", { x: cx, y: cy });
    } else if (inp.kind === "text") {
      await fire.focus(targetNode);
      await fire.replaceText(targetNode, inp.text);
    } else if (inp.kind === "wheel") {
      const scrolls = await screen.nodes("scroll");
      assert.ok(scrolls.length > 0, `Step ${step.id} expected a mounted scroll node`);
      const scrollId = scrolls[scrolls.length - 1]!.id;
      const steps = inp.steps ?? 1;
      for (let i = 0; i < steps; i++) {
        await fire.wheel(scrollId, inp.dxPt, inp.dyPt);
        await screen.advanceFrames(2, 16);
      }
      if (inp.phased && inp.momentum) {
        const mSteps = inp.momentumSteps ?? 14;
        const decay = inp.momentumDecay ?? 0.84;
        let curDx = inp.dxPt * 0.7;
        let curDy = inp.dyPt * 0.7;
        for (let i = 0; i < mSteps; i++) {
          curDx *= decay;
          curDy *= decay;
          if (Math.abs(curDx) < 0.5 && Math.abs(curDy) < 0.5) break;
          await fire.wheel(scrollId, curDx, curDy);
          await screen.advanceFrames(1, 16);
        }
      }
    } else if (inp.kind === "drag") {
      let prevMs = 0;
      for (let i = 0; i < inp.samples.length; i++) {
        const s = inp.samples[i]!;
        const dt = Math.max(0, s.elapsedMs - prevMs);
        if (i > 0 && dt > 0) {
          await screen.advanceFrames(1, dt);
        }
        prevMs = s.elapsedMs;
        const px = rect.x + rect.width * s.rx;
        const py = rect.y + rect.height * s.ry;
        await fire.pointer(s.phase, { x: px, y: py });
      }
      await screen.advanceFrames(1, 16);
    }

    const settleFrames = Math.max(18, Math.ceil((step.settleMs ?? 240) / 16) + 8);
    await screen.advanceFrames(settleFrames, 16);
    visitedPages.add(store.currentPage());

    const post = store.evaluateAssertion(step.expect);
    assert.ok(post.ok, `Step ${step.id} expect(${step.expect}) failed: ${post.detail}`);
  }

  for (const required of [
    "overview",
    "list",
    "grid",
    "carousel",
    "tab-bar",
    "sheet",
    "push",
    "sticky-header",
    "paging-feed",
    "bento",
    "form",
    "card-stack",
    "stretchy-header",
  ]) {
    assert.ok(visitedPages.has(required), `Journey missed required page: ${required}`);
  }

  assert.ok(store.favoriteMediaIds().length > 0, "Media favorites must persist across pages");
  assert.equal(store.theme(), "dark", "Dark theme set in Form must persist to Bento and Overview");
  assert.equal(store.albumPlayingTrackId(), 2, "Selected track from Stretchy Header must persist");
  assert.equal(store.currentPage(), "overview");
});
