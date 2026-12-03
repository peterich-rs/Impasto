import { assert } from "impasto:test";
import { matchPath, parseRouteUrl, routePath } from "./path.ts";

assert.equal(routePath("https://example.test/nav/2?x=1"), "/nav/2");
assert.equal(routePath("schedule"), "/schedule");
assert.deepEqual(matchPath("/schedule", "/schedule"), {});
assert.equal(matchPath("/schedule", "/list"), null);
assert.deepEqual(matchPath("/nav/:depth", "/nav/3"), { depth: "3" });
assert.equal(matchPath("/nav/:depth", "/nav"), null);
assert.deepEqual(matchPath("/files/*", "/files/a/b"), { "*": "a/b" });
assert.deepEqual(matchPath("/files/*", "/files"), { "*": "" });
assert.equal(matchPath("/files/*/tail", "/files/a/tail"), null);

console.log("path.test.ts ok");

const deepLink = parseRouteUrl("app://example.test/nav/a%2Fb?label=One+two&label=3#review")!;
assert.equal(deepLink.pathname, "/nav/a%2Fb");
assert.equal(deepLink.search, "?label=One+two&label=3");
assert.deepEqual(deepLink.getAll("label"), ["One two", "3"]);
assert.equal(deepLink.hash, "#review");
assert.deepEqual(matchPath("/nav/:id", deepLink.pathname), { id: "a/b" });
assert.equal(parseRouteUrl("/nav/%E0"), null);
