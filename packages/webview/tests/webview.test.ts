import { signal } from "impasto";
import { assert, screen, test } from "impasto:test";
import { WebView } from "../src/index";
import { createWebViewController } from "../src/controller";
import { mockWebView } from "../src/testing";

test("controller checks application navigation and closes the resource once", async () => {
  const mock = mockWebView();
  try {
    const controller = createWebViewController({
      onShouldStartLoad: (req) =>
        req.url.startsWith("https://trusted.example/"),
    });
    await controller.ready;
    await controller.loadUrl("https://other.example/");
    await controller.loadUrl("https://trusted.example/login");
    assert.equal(mock.urls.length, 1);
    assert.equal(mock.urls[0], "https://trusted.example/login");
    controller.close();
    controller.close();
    await Promise.resolve();
    assert.equal(mock.closed, 1);
  } finally {
    mock.restore();
  }
});

test("a newer programmatic URL load supersedes a pending preflight", async () => {
  const mock = mockWebView();
  let resume = () => {};
  const slow = new Promise<boolean>((resolve) => {
    resume = () => resolve(true);
  });
  const controller = createWebViewController({
    onShouldStartLoad: (req) => (req.url.endsWith("/old") ? slow : true),
  });
  try {
    await controller.ready;
    const first = controller.loadUrl("https://trusted.example/old");
    await controller.loadUrl("https://trusted.example/new");
    resume();
    await first;
    assert.equal(mock.urls.length, 1);
    assert.equal(mock.urls[0], "https://trusted.example/new");
  } finally {
    controller.close();
    mock.restore();
  }
});

test("unmounting releases subscriptions and navigation handling on a supplied controller", async () => {
  const mock = mockWebView();
  const controller = createWebViewController();
  const visible = signal(true);
  const events: string[] = [];
  try {
    await controller.ready;
    await screen.mount(() => () => visible() ? WebView({
      controller,
      onShouldStartLoad: () => false,
      onLoadEnd: ({ url }) => events.push(url),
    }) : null);

    await controller.loadUrl("https://example.com/blocked");
    assert.deepEqual(mock.urls, []);
    mock.emit({ kind: "loadEnd", url: "https://example.com/mounted" });
    await screen.advanceFrames();
    assert.deepEqual(events, ["https://example.com/mounted"]);

    visible.set(false);
    await screen.advanceFrames();
    mock.emit({ kind: "loadEnd", url: "https://example.com/unmounted" });
    await controller.loadUrl("https://example.com/allowed");
    assert.deepEqual(events, ["https://example.com/mounted"]);
    assert.deepEqual(mock.urls, ["https://example.com/allowed"]);
    assert.equal(mock.closed, 0);
  } finally {
    controller.close();
    mock.restore();
  }
});
