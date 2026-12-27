use std::{fs, path::Path};

#[test]
fn links_shader_uniforms_and_draws_build_time_svg_paths() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let entry = root.join("test.ts");
    fs::write(
        root.join("effect.sksl"),
        r#"
      uniform float opacity;
      uniform float3 tint;
      half4 main(float2 coord) {
        return half4(tint * opacity, opacity);
      }
    "#,
    )
    .unwrap();
    fs::write(root.join("icon.svg"), r##"
      <svg viewBox="0 0 24 24" xmlns="http://www.w3.org/2000/svg">
        <defs><linearGradient id="paint"><stop stop-color="red"/><stop offset="1" stop-color="blue"/></linearGradient></defs>
        <path transform="translate(2 3)" color="#0197e3" fill="currentColor" d="M0 0L12 0L12 12Z"/>
        <path fill="currentColor" d="M17 0L19 0L19 2Z"/>
        <path fill="currentColor" d="M5 5L8 5L8 8Z"/>
        <path fill="currentColor" d="M6 5L9 5L9 8Z"/>
        <path fill="url(#paint)" d="M20 0L24 0L24 12Z"/>
      </svg>
    "##).unwrap();
    fs::write(
        root.join("stroke.svg"),
        r#"<svg viewBox="0 0 24 24" xmlns="http://www.w3.org/2000/svg" fill="none" stroke="currentColor" stroke-linecap="round">
          <path d="M2 2L9 9"/><path d="M18 6L21 9"/>
        </svg>"#,
    )
    .unwrap();
    fs::write(
        &entry,
        r#"
      import { assert, screen, test } from "impasto:test";
      import { Canvas } from "impasto";
      import icon from "./icon.svg";
      import stroke from "./stroke.svg";
      import shader, { uniformIndex, packUniforms } from "./effect.sksl";

      test("uses generated Canvas paths and f32 slots", async () => {
        const packed = packUniforms({ opacity: 0.5, tint: [1, 0.5, 0] });
        const values = new DataView(packed.buffer);
        assert.equal(uniformIndex.tint, 1);
        assert.equal(values.getFloat32(0, true), 0.5);
        assert.equal(values.getFloat32(4, true), 1);
        assert.match(shader, /main/);
        assert.equal(icon.width, 24);
        let draws = 0;
        await screen.mount(() => Canvas({
          style: { width: 24, height: 24 },
          draw(ctx) {
            icon.draw(ctx, { color: [255, 0, 0, 255] });
            stroke.draw(ctx, { color: "red", opacity: 0.5 });
            draws++;
          },
        }));
        assert.ok(draws > 0);
      });
    "#,
    )
    .unwrap();
    let mut options = javascript::bundler::BundleOptions {
        root: root.to_path_buf(),
        entry,
        framework: Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."),
        ..Default::default()
    };
    impasto_cli::testing::install(&mut options);
    let bundle = javascript::bundler::bundle(options).unwrap();
    assert!(bundle.code.contains("\"M2 3L14 3L14 15Z\""));
    assert!(bundle.code.contains("[\"#0197e3\"]"));
    assert!(bundle.code.contains("\"M17 0L19 0L19 2ZM5 5L8 5L8 8Z\""));
    assert!(bundle.code.contains("\"M6 5L9 5L9 8Z\""));
    assert!(bundle.code.contains("rgba(255,0,0,1)"));
    assert!(bundle.code.contains("rgba(0,0,255,1)"));
    assert!(bundle.code.contains(r#"["M2 2L9 9", "M18 6L21 9"]"#));
    let report = impasto_cli::testing::run(&bundle.code, "test.js", Vec::new(), None).unwrap();
    assert_eq!(report.passed, 1);
}

#[test]
fn imported_fonts_use_the_packaged_asset_reader() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let framework = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let entry = root.join("test.ts");
    let assets = root.join("assets");
    fs::create_dir_all(assets.join("fonts")).unwrap();
    fs::copy(
        framework.join("crates/engine/assets/fonts/Sans.ttf"),
        assets.join("fonts/Sans.ttf"),
    )
    .unwrap();
    fs::write(
        &entry,
        r#"
      import { assert, test } from "impasto:test";
      import { font as registerFont } from "impasto:rt";
      import font from "./assets/fonts/Sans.ttf";
      test("uses a native font asset", () => {
        assert.ok(font.family.length > 0);
        assert.ok(font.weight > 0);
        assert.throws(() => registerFont(font.family, "asset:../Sans.ttf"));
      });
    "#,
    )
    .unwrap();
    let mut options = javascript::bundler::BundleOptions {
        root: root.to_path_buf(),
        entry,
        framework,
        ..Default::default()
    };
    impasto_cli::testing::install(&mut options);
    let bundle = javascript::bundler::bundle(options).unwrap();
    assert!(bundle.code.contains("asset:fonts/Sans.ttf"));
    assert!(bundle.code.len() < 100_000, "font bytes were embedded");
    let report = impasto_cli::testing::run_with_assets(
        &bundle.code,
        "test.js",
        Vec::new(),
        None,
        Some(assets),
    )
    .unwrap();
    assert_eq!(report.passed, 1);
}

#[test]
fn resolves_reexported_style_constants_across_components() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let entry = root.join("main.tsx");
    fs::write(
        root.join("palette.ts"),
        r##"
        export const palette = { color: { accent: { ink: "#224466" } } } as const;
        export const spacing = 4;
    "##,
    )
    .unwrap();
    fs::create_dir(root.join("theme")).unwrap();
    fs::write(
        root.join("theme/index.ts"),
        "export { palette, spacing } from '../palette';",
    )
    .unwrap();
    for name in ["one", "two"] {
        fs::write(
            root.join(format!("{name}.tsx")),
            r#"
          import { View, Text } from "impasto";
          import { palette, spacing } from "./theme";
          export const render = () => <View style={{ padding: spacing }} class="w-24">
            <Text style={{ color: palette.color.accent.ink }}>Shared</Text>
          </View>;
        "#,
        )
        .unwrap();
    }
    fs::write(
        &entry,
        r#"
      import { View } from "impasto";
      import { assert, screen, test } from "impasto:test";
      import { render as One } from "./one.tsx";
      import { render as Two } from "./two.tsx";
      test("both consumers render their text with the imported padding", async () => {
        await screen.mount(() => <View><One /><Two /></View>);
        const rows = await screen.nodes("text", "Shared");
        assert.equal(rows.length, 2);
        for (const { id } of rows) assert.equal(screen.rect(id)?.x, 4);
      });
    "#,
    )
    .unwrap();
    let mut options = javascript::bundler::BundleOptions {
        root: root.to_path_buf(),
        entry,
        framework: Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."),
        ..Default::default()
    };
    impasto_cli::testing::install(&mut options);
    let bundle = javascript::bundler::bundle(options).unwrap();
    let report = impasto_cli::testing::run(&bundle.code, "test.js", Vec::new(), None).unwrap();
    assert_eq!(report.passed, 1);
}

#[test]
fn browser_global_guard_maps_plain_javascript_and_allows_local_bindings() {
    let folder = tempfile::tempdir().unwrap();
    let root = folder.path();
    let entry = root.join("main.ts");
    let dep = root.join("dependency.js");
    fs::write(
        &entry,
        "import { read } from './dependency.js'; console.log(read());",
    )
    .unwrap();
    let options = || javascript::bundler::BundleOptions {
        root: root.to_path_buf(),
        entry: entry.clone(),
        framework: Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."),
        ..Default::default()
    };
    fs::write(
        &dep,
        "\nexport function read() { return globalThis[\"localStorage\"]; }",
    )
    .unwrap();
    let error = javascript::bundler::bundle(options())
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("dependency.js:2:") && error.contains("localStorage"),
        "{error}"
    );
    fs::write(
        &dep,
        "export function read() { const localStorage = 1; return typeof window + localStorage; }",
    )
    .unwrap();
    assert!(javascript::bundler::bundle(options()).is_ok());
}
