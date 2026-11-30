import { assert } from "impasto:test";
import { readText } from "impasto:test/fixtures";

function source(name: string): string {
  return readText(`./${name}`);
}

const button = source("Button.tsx");
const row = source("Row.tsx");
const field = source("field/shell.tsx");

assert.match(button, /fontSize: theme\(\)\.typography\.label\.size/);
assert.match(button, /labelProps\?\.style/);
assert.doesNotMatch(button, /writingDirection/);
assert.match(row, /flexDirection: "row"/);
assert.doesNotMatch(row, /layoutDirection/);
assert.match(field, /inputRef/);
assert.match(field, /controlProps/);
assert.match(field, /errorProps/);

assert.match(source("focus.ts"), /createStyleSource\(node, "component"\)/);
const image = readText("../../solid-renderer/runtime/image.ts");
assert.match(image, /intrinsicSize/);
assert.doesNotMatch(image, /props\.w/);

console.log("components.test.ts ok");
