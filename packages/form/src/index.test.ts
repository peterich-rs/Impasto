import { advanceFrames, assert, test } from "impasto:test";
import { createForm } from "./index.ts";

test("src index", async () => {
  let asyncRuns = 0;
  const form = createForm({
    initial: { name: "", city: "" },
    validate: (values) => ({
      name: values.name.length < 2 ? "short" : null,
      city: values.city.length === 0 ? "required" : null,
    }),
    validateAsync: async (values) => {
      asyncRuns += 1;
      return { name: values.name === "abcd" ? null : "stale" };
    },
    debounceMs: 30,
  });

  form.setField("name", "a");
  form.setField("name", "ab");
  form.setField("name", "abcd");
  await advanceFrames();
  assert.equal(form.errors().name, undefined);
  await advanceFrames(6);
  await advanceFrames();
  assert.equal(asyncRuns, 1);
  assert.equal(form.errors().name, undefined);

  form.setField("name", "");
  await advanceFrames();
  let focused = "";
  const accepted = await form.submit(() => {}, {
    name: {
      focus() {
        focused = "name";
      },
    },
    city: {
      focus() {
        focused = "city";
      },
    },
  });
  assert.equal(accepted, false);
  assert.equal(focused, "name");
});

test("nested fields and async submit observe the same revision", async () => {
  const form = createForm({
    initial: { contact: { name: "Alice" }, agreed: false },
    validate: (values) => ({ agreed: values.agreed ? null : "required" }),
  });
  const name = form.field(["contact", "name"]);
  const agreed = form.field("agreed");
  agreed.setValue(true);
  name.setValue("Bob");
  name.setTouched();
  assert.equal(name.dirty(), true);
  assert.equal(name.touched(), true);
  let submitted = "";
  const first = form.submit(async (values) => { submitted = values.contact.name; });
  const second = form.submit(() => { throw new Error("Duplicate submit"); });
  assert.equal(first, second);
  assert.equal(await first, true);
  assert.equal(submitted, "Bob");
  form.reset();
  assert.equal(name.value(), "Alice");
  assert.equal(name.touched(), false);
});

test("coalesces concurrent submits on the same revision and launches a fresh submit after edit without stale finally clearing isSubmitting", async () => {
  const checks = new Map<string, () => void>();
  const form = createForm({
    initial: { email: "first" },
    validate: () => ({}),
    validateAsync: ({ email }) => new Promise(resolve => {
      checks.set(email, () => resolve({}));
    }),
  });
  const submitted: string[] = [];
  const submit = () => form.submit(values => { submitted.push(values.email); });
  const first = submit();
  assert.equal(submit(), first);
  await Promise.resolve();
  form.setField("email", "second");
  const second = submit();
  assert.notEqual(second, first);
  assert.equal(submit(), second);
  await Promise.resolve();
  checks.get("first")!();
  assert.equal(await first, false);
  assert.equal(form.isSubmitting(), true);
  checks.get("second")!();
  assert.equal(await second, true);
  assert.equal(form.isSubmitting(), false);
  assert.deepEqual(submitted, ["second"]);

  const retired = submit();
  await Promise.resolve();
  form.reset({ email: "third" });
  assert.equal(form.isSubmitting(), false);
  const latest = submit();
  await Promise.resolve();
  checks.get("second")!();
  assert.equal(await retired, false);
  assert.equal(form.isSubmitting(), true);
  checks.get("third")!();
  assert.equal(await latest, true);
});

test("deeply compares dirty for nested objects/arrays and isolates baseline from external mutation", () => {
  const initial = { contact: { name: "Alice" }, items: [{ count: 1 }], tags: new Set(["a"]), date: new Date(10) };
  const form = createForm({ initial, validate: () => ({}) });
  initial.contact.name = "External";
  initial.items[0]!.count = 8;
  initial.tags.add("external");
  initial.date.setTime(20);
  assert.equal(form.values().contact.name, "Alice");
  assert.equal(form.values().items[0]?.count, 1);
  assert.equal(form.isDirty(), false);
  form.field(["contact", "name"]).setValue("Bob");
  form.field(["items", 0, "count"]).setValue(2);
  assert.equal(form.isDirty(), true);
  form.field(["contact", "name"]).setValue("Alice");
  form.field(["items", 0, "count"]).setValue(1);
  assert.equal(form.isDirty(), false);
  assert.equal(form.field("items").dirty(), false);
  const contact = { name: "New baseline" };
  form.reset({ contact });
  contact.name = "Changed outside";
  assert.equal(form.values().contact.name, "New baseline");
  form.reset();
  assert.equal(form.values().contact.name, "Alice");
  assert.equal(form.isDirty(), false);
});

test("rejects array length path reads and updates", () => {
  const form = createForm({ initial: { items: [1, 2] }, validate: () => ({}) });
  for (const invalid of ["length", "01", -1, 2]) {
    const field = form.field<readonly ["items", string | number]>(["items", invalid]);
    assert.throws(() => field.value(), RangeError);
    assert.throws(() => field.setValue(1 as never), RangeError);
  }
  form.field(["items", 1]).setValue(3);
  assert.deepEqual(form.values().items, [1, 3]);
});
