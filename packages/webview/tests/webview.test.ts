import { assert, test } from "impasto:test";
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
