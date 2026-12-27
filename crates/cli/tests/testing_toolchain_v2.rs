use std::{collections::BTreeMap, fs, path::Path};

use impasto::session::{FrameTime, Metrics, ModuleConfig, ModuleRegistry};
use impasto::ui::text::MonoShaper;
use javascript::session::{compile_archive, open_compiled};

fn framework() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[test]
fn release_archive_runs_a_lazy_chunk_only_after_dynamic_import() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    let entry = root.join("main.tsx");
    fs::write(
        &entry,
        r#"
        import { mount, signal, Text } from "impasto";
        const label = signal("entry");
        mount(() => <Text>{label()}</Text>);
        setTimeout(async () => {
          globalThis.allowed = true;
          const lazy = await import("./lazy.ts");
          label.set(lazy.value);
        }, 30);
    "#,
    )
    .unwrap();
    fs::write(
        root.join("lazy.ts"),
        r#"
        if (!globalThis.allowed) throw new Error("lazy chunk initialized early");
        export const value = "lazy loaded";
    "#,
    )
    .unwrap();
    let linked = javascript::bundler::bundle(javascript::bundler::BundleOptions {
        root: root.to_owned(),
        entry,
        framework: framework(),
        release: true,
        split: true,
        ..Default::default()
    })
    .unwrap();
    assert_eq!(linked.chunks.len(), 1);
    let sources = BTreeMap::from_iter(
        std::iter::once(("app.js".to_owned(), linked.code)).chain(
            linked
                .chunks
                .into_iter()
                .map(|(name, chunk)| (name, chunk.code)),
        ),
    );
    let compiled =
        compile_archive("app.js", sources, ModuleRegistry::new(Vec::new()), &[]).unwrap();
    assert_eq!(&compiled.as_bytes()[..4], b"IQJB");
    assert_eq!(compiled.module_sizes().len(), 2);
    let mut session = open_compiled(
        &compiled,
        "app.js",
        MonoShaper::default(),
        Box::new(|_, _| {}),
        ModuleConfig::disconnected(),
    )
    .unwrap();
    session.metrics(&Metrics::new(360., 640., 1.));
    session.frame(FrameTime::at(0.));
    assert!(session.inspector_snapshot().unwrap().contains("entry"));
    session.frame(FrameTime::at(32.));
    session.frame(FrameTime::at(48.));
    let faults = session.take_faults();
    assert!(faults.is_empty(), "{faults:?}");
    assert!(
        session
            .inspector_snapshot()
            .unwrap()
            .contains("lazy loaded")
    );
}

#[test]
fn released_tests_render_reactive_jsx_and_clear_the_screen_between_cases() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    let entry = root.join("main.test.tsx");
    fs::write(
        &entry,
        r#"
        import { cleanup, Input, signal, Text, View, type Node } from "impasto";
        import { assert, expect, fire, screen, test } from "impasto:test";

        let disposed = false;
        test("mounts reactive JSX and drives an editor by ID and handle", async () => {
          const items = signal(["A", "B"]);
          const field = signal<Node | null>(null);
          const value = signal("");
          await screen.mount(() => {
            cleanup(() => { disposed = true; });
            return (
              <View class="p-4">
                <If when={items().length > 0} else={<Text>Empty</Text>}>
                  <Each of={items()}>{item => <Text>{item()}</Text>}</Each>
                </If>
                <Input ref={field} class="w-32 h-12" accessibilityLabel="Editor"
                  onChange={value.set} />
              </View>
            );
          });
          expect(await screen.byText("A")).toBeVisible();
          const id = await screen.byRole("textbox", { name: "Editor" });
          const node = field();
          assert.ok(node);
          assert.deepEqual(screen.rect(id), screen.rect(node));
          assert.equal(screen.rect(id)?.width, 128);
          await fire.replaceText(id, "one");
          assert.equal(value(), "one");
          node.blur();
          await fire.imeCompose(node, "two", 0, 3);
          assert.equal(value(), "two");

          items.set([]);
          await screen.advanceFrames();
          expect(await screen.byText("Empty")).toBeVisible();
        });
        test("disposes the previous render scope", async () => {
          assert.ok(disposed);
          assert.deepEqual(await screen.nodes("textbox"), []);
        });
    "#,
    )
    .unwrap();
    let mut options = javascript::bundler::BundleOptions {
        root: root.to_owned(),
        entry,
        framework: framework(),
        release: true,
        ..Default::default()
    };
    impasto_cli::testing::install(&mut options);
    let bundle = javascript::bundler::bundle(options).unwrap();
    let report = impasto_cli::testing::run(&bundle.code, "test.js", Vec::new(), None).unwrap();
    assert_eq!(report.passed, 2);
}

#[test]
fn filtered_tests_and_virtual_clock_run_without_wall_clock_waits() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    let entry = root.join("test.ts");
    fs::write(
        &entry,
        r#"
        import { assert, clock, describe, test } from "impasto:test";
        test("skip me", () => assert.fail());
        describe("matching", () => test("virtual timer", async () => {
          await clock.install();
          const before = performance.now();
          let ticks = 0;
          const interval = setInterval(() => ticks++, 700);
          let fired = false;
          setTimeout(() => { fired = true; }, 2200);
          await clock.advance(2100);
          assert.equal(ticks, 3);
          assert.equal(fired, false);
          assert.equal(performance.now() - before, 2100);
          await clock.advance(100);
          clearInterval(interval);
          assert.equal(fired, true);
        }));
    "#,
    )
    .unwrap();
    let mut options = javascript::bundler::BundleOptions {
        root: root.to_owned(),
        entry,
        framework: framework(),
        ..Default::default()
    };
    impasto_cli::testing::install(&mut options);
    let bundle = javascript::bundler::bundle(options).unwrap();
    let report = impasto_cli::testing::run_filtered(
        &bundle.code,
        "test.js",
        Vec::new(),
        None,
        None,
        Some("matching / virtual".to_owned()),
    )
    .unwrap();
    assert_eq!(report.passed, 1);
}

#[test]
fn rotate_caps_the_number_of_pointer_moves() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    let entry = root.join("test.tsx");
    fs::write(
        &entry,
        r#"
        import { View } from "impasto";
        import { assert, fire, screen, test, trace } from "impasto:test";
        test("rotate steps", async () => {
          await screen.mount(() => <View class="w-32 h-32" accessibilityLabel="dial" />);
          const dial = await screen.byLabel("dial");
          const counts = await trace(() => fire.rotate(dial, Math.PI, 601));
          assert.equal(counts.pointers, 1204);
        });
        "#,
    )
    .unwrap();
    let mut options = javascript::bundler::BundleOptions {
        root: root.to_owned(),
        entry,
        framework: framework(),
        ..Default::default()
    };
    impasto_cli::testing::install(&mut options);
    let bundle = javascript::bundler::bundle(options).unwrap();
    let report = impasto_cli::testing::run(&bundle.code, "test.js", Vec::new(), None).unwrap();
    assert_eq!(report.passed, 1);
}
