import { effect, flush } from "impasto";
import { assert, test } from "impasto:test";
import { appendCapped } from "./cursor.ts";
import {
  frames,
  network,
  reconcileFrameSamples,
  reconcileNetworkEntries,
  type FrameSample,
  type NetEntry,
} from "./store.ts";

test("append keeps the tail and ignores an empty page", () => {
  assert.deepEqual(appendCapped([1, 2], [], 4), [1, 2]);
  assert.deepEqual(appendCapped([1, 2], [3, 4, 5], 4), [2, 3, 4, 5]);
});

test("the first page is not copied when it already fits", () => {
  const page = [1, 2];
  assert.equal(appendCapped([], page, 4), page);
});

function makeNet(seq: number, status: number | null): NetEntry {
  return {
    seq,
    at: 100,
    kind: "http",
    method: "GET",
    url: `https://example.test/${seq}`,
    status,
    doneAt: status === null ? null : 140,
    requestHeaders: [],
    responseHeaders: [],
    requestBody: null,
    responseBytes: status === null ? null : 256,
    responsePreview: null,
    error: null,
  };
}

function makeFrame(seq: number, gpuStatus: FrameSample["gpuStatus"]): FrameSample {
  return {
    seq,
    number: seq,
    trigger: "vsync",
    presented: true,
    skipReason: null,
    uiMs: 2,
    rasterMs: 3,
    gpuSpanMs: gpuStatus === "ready" ? 1.5 : null,
    e2eMs: 5,
    budgetMs: 16.67,
    targetLeadMs: 0,
    deadlineOverrunMs: 0,
    queueMs: 0.5,
    draws: 10,
    passes: 1,
    gpuStatus,
    sessionMs: 0.2,
    gestureMs: 0.1,
    scriptMs: 0.5,
    layoutMs: 0.4,
    recordMs: 0.8,
    submitMs: 0.3,
    presentMs: 0.2,
    layers: 2,
    atlasEntries: 12,
    pictures: 4,
    textures: 2,
    compositorOnly: false,
    compositorBlock: null,
    compositorBlockNode: null,
    layoutCause: null,
    phases: null,
  };
}

test("reconcileNetworkEntries updates changed fields by seq without notifying unchanged siblings", () => {
  flush(() => reconcileNetworkEntries([makeNet(1, 200), makeNet(2, null)]));

  let firstStatusRuns = 0;
  let secondUrlRuns = 0;
  let secondStatusRuns = 0;

  effect(() => {
    network()[0]?.status;
    firstStatusRuns++;
  });
  effect(() => {
    network()[1]?.url;
    secondUrlRuns++;
  });
  effect(() => {
    network()[1]?.status;
    secondStatusRuns++;
  });
  flush();
  assert.equal(firstStatusRuns, 1);
  assert.equal(secondUrlRuns, 1);
  assert.equal(secondStatusRuns, 1);

  // Complete request #2 in place; request #1 and request #2's url are untouched.
  flush(() => reconcileNetworkEntries([makeNet(2, 201)]));

  assert.equal(firstStatusRuns, 1, "sibling network entry must not re-run");
  assert.equal(secondUrlRuns, 1, "unchanged field on updated entry must not re-run");
  assert.equal(secondStatusRuns, 2, "updated status field must notify");
  assert.equal(network()[1]?.status, 201);
});

test("reconcileFrameSamples updates gpuStatus in place by seq", () => {
  flush(() => reconcileFrameSamples([makeFrame(10, "ready"), makeFrame(11, "pending")]));

  let frame10Runs = 0;
  let frame11DrawsRuns = 0;
  let frame11GpuRuns = 0;

  effect(() => {
    frames()[0]?.gpuStatus;
    frame10Runs++;
  });
  effect(() => {
    frames()[1]?.draws;
    frame11DrawsRuns++;
  });
  effect(() => {
    frames()[1]?.gpuStatus;
    frame11GpuRuns++;
  });
  flush();
  assert.equal(frame10Runs, 1);
  assert.equal(frame11DrawsRuns, 1);
  assert.equal(frame11GpuRuns, 1);

  flush(() => reconcileFrameSamples([makeFrame(10, "ready"), makeFrame(11, "ready")]));

  assert.equal(frame10Runs, 1, "unchanged sibling frame must not re-run");
  assert.equal(frame11DrawsRuns, 1, "unchanged draws field must not re-run");
  assert.equal(frame11GpuRuns, 2, "updated gpuStatus must notify");
});

