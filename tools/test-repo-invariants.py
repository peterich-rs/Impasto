#!/usr/bin/env python3
"""Unit tests verifying each repo invariant checker catches real violations and passes valid input."""

import importlib.util
import json
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

TOOLS_DIR = Path(__file__).resolve().parent


def load_module(name: str, filename: str):
    spec = importlib.util.spec_from_file_location(name, TOOLS_DIR / filename)
    assert spec is not None and spec.loader is not None
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


boundaries = load_module("check_javascript_boundaries", "check-javascript-boundaries.py")
commit_msg = load_module("check_commit_msg", "check-commit-msg.py")
verify_cross = load_module("verify_cross_artifact", "verify-cross-artifact.py")
bench_regression = load_module("bench_regression", "bench-regression.py")


class RepoInvariantChecksTest(unittest.TestCase):
    def test_javascript_no_networking(self):
        boundaries.check_javascript_no_networking({"quickjs-jit", "url", "reactive"})
        with self.assertRaises(SystemExit) as ctx:
            boundaries.check_javascript_no_networking({"url", "reqwest"})
        self.assertIn("packages/*", str(ctx.exception))

    def test_raster_single_path(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            src = root / "crates/engine/src/raster/compositor"
            src.mkdir(parents=True)
            (src / "good.rs").write_text("pub fn draw() {}\n")
            boundaries.check_raster_single_path(root)

            (src / "bad.rs").write_text("fn cache() { let _ = RenderBundle::default(); }\n")
            with self.assertRaises(SystemExit) as ctx:
                boundaries.check_raster_single_path(root)
            self.assertIn("RenderBundle", str(ctx.exception))

            (src / "bad.rs").unlink()
            (src / "dual.rs").write_text("fn f() { let _ = BlendFactor::Src1Alpha; }\n")
            with self.assertRaises(SystemExit) as ctx:
                boundaries.check_raster_single_path(root)
            self.assertIn("Src1", str(ctx.exception))

    def test_workspace_lints_and_no_deny_warnings(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "crates/foo").mkdir(parents=True)
            manifest = root / "crates/foo/Cargo.toml"
            manifest.write_text('[package]\nname = "foo"\n[lints]\nworkspace = true\n')
            rs = root / "crates/foo/lib.rs"
            rs.write_text("pub fn ok() {}\n")
            boundaries.check_workspace_lints_and_no_deny_warnings(root, [manifest], [rs])

            manifest_bad = root / "crates/foo/Cargo.toml"
            manifest_bad.write_text('[package]\nname = "foo"\n')
            with self.assertRaises(SystemExit):
                boundaries.check_workspace_lints_and_no_deny_warnings(root, [manifest_bad], [rs])

            manifest_bad.write_text('[package]\nname = "foo"\n[lints]\nworkspace = true\n')
            rs.write_text("#![deny(warnings)]\npub fn bad() {}\n")
            with self.assertRaises(SystemExit) as ctx:
                boundaries.check_workspace_lints_and_no_deny_warnings(root, [manifest_bad], [rs])
            self.assertIn("#![deny(warnings)]", str(ctx.exception))

    def test_plugin_conventions(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            manifest = root / "packages/sample-api/rust/Cargo.toml"
            manifest.parent.mkdir(parents=True)
            manifest.write_text(
                '[package]\nname = "impasto-sample-api"\n[dependencies]\n'
                'impasto-file-system = { version = "0.1.0", registry = "impasto" }\n'
            )
            boundaries.check_plugin_conventions(root, {manifest: "impasto-sample-api"})

            manifest.write_text(
                '[package]\nname = "impasto-sample-api"\n[dependencies]\n'
                'impasto-file-system = { workspace = true }\n'
            )
            boundaries.check_plugin_conventions(root, {manifest: "impasto-sample-api"})

            manifest.write_text('[package]\nname = "wrong-name"\n')
            with self.assertRaises(SystemExit) as ctx:
                boundaries.check_plugin_conventions(root, {manifest: "wrong-name"})
            self.assertIn("impasto-sample-api", str(ctx.exception))

            manifest.write_text(
                '[package]\nname = "impasto-sample-api"\n[dependencies]\n'
                'impasto-file-system = { path = "../../file-system/rust" }\n'
            )
            with self.assertRaises(SystemExit) as ctx:
                boundaries.check_plugin_conventions(root, {manifest: "impasto-sample-api"})
            self.assertIn('registry = "impasto"', str(ctx.exception))

    def test_plugin_subcrate_conventions(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "Cargo.toml").write_text('[workspace]\nmembers = ["crates/a"]\n')
            plugin_root = root / "packages/storage"
            rust_ws = plugin_root / "rust"
            entry = rust_ws / "impasto-storage/Cargo.toml"
            sys_manifest = rust_ws / "mmkv-sys/Cargo.toml"
            entry.parent.mkdir(parents=True)
            sys_manifest.parent.mkdir(parents=True)

            (plugin_root / "plugin.toml").write_text(
                '[plugin]\nplatforms = ["macos"]\n[rust]\npath = "rust/impasto-storage"\n'
            )
            sys_manifest.write_text('[package]\nname = "mmkv-sys"\n[lints]\nworkspace = true\n')
            entry.write_text(
                '[package]\nname = "impasto-storage"\n[dependencies]\nmmkv-sys = { path = "../mmkv-sys" }\n[lints]\nworkspace = true\n'
            )
            workspace_crates = {entry: "impasto-storage", sys_manifest: "mmkv-sys"}

            boundaries.check_plugin_conventions(root, workspace_crates)

            # A plugin sibling crate using path instead of registry for impasto-* must fail.
            sys_manifest.write_text(
                '[package]\nname = "mmkv-sys"\n[dependencies]\nimpasto-crypto = { path = "../../../crypto/rust" }\n'
            )
            with self.assertRaises(SystemExit) as ctx:
                boundaries.check_plugin_conventions(root, workspace_crates)
            self.assertIn('registry = "impasto"', str(ctx.exception))

            # A plugin whose entry crate is not a workspace member must fail.
            with self.assertRaises(SystemExit) as ctx:
                boundaries.check_plugin_conventions(root, {sys_manifest: "mmkv-sys"})
            self.assertIn("missing from the workspace", str(ctx.exception))

            # verify_plugin_workspace_membership reports exact relative path without NameError.
            with self.assertRaises(SystemExit) as ctx:
                boundaries.verify_plugin_workspace_membership(root, {sys_manifest.resolve()})
            self.assertIn("packages/storage/rust/impasto-storage/Cargo.toml", str(ctx.exception))
            self.assertIn("missing from the workspace", str(ctx.exception))
            boundaries.verify_plugin_workspace_membership(
                root, {entry.resolve(), sys_manifest.resolve()}
            )

    def test_repo_hygiene(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "Cargo.toml").write_text('[workspace]\nmembers = ["crates/a"]\n')
            boundaries.check_repo_hygiene(root, ["Cargo.toml", "crates/a/src/lib.rs"])

            with self.assertRaises(SystemExit):
                boundaries.check_repo_hygiene(root, ["third_party/foo.rs"])
            with self.assertRaises(SystemExit):
                boundaries.check_repo_hygiene(root, ["examples/app/.impasto/types/index.d.ts"])

            (root / "Cargo.toml").write_text('foo = { path = "/Users/dev/foo" }\n')
            with self.assertRaises(SystemExit):
                boundaries.check_repo_hygiene(root, ["Cargo.toml"])

    def test_directory_shells_and_stale_generated_paths(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "packages/kept/src").mkdir(parents=True)
            (root / "packages/kept/src/index.ts").write_text("export {}\n")
            working_files = ["packages/kept/src/index.ts"]
            boundaries.check_no_directory_shells(root, working_files)

            # A directory holding only untracked residue (`.DS_Store`, node_modules) is a shell.
            (root / "packages/solid-ui").mkdir()
            (root / "packages/solid-ui/.DS_Store").write_text("")
            with self.assertRaises(SystemExit) as ctx:
                boundaries.check_no_directory_shells(root, working_files)
            self.assertIn("packages/solid-ui", str(ctx.exception))

            (root / "examples/showcase/.impasto").mkdir(parents=True)
            generated = root / "examples/showcase/.impasto/tsconfig.generated.json"
            def write_paths(target):
                generated.write_text(json.dumps({"compilerOptions": {"paths": {"@impasto/sample": [str(target)]}}}))

            write_paths(root / "packages/kept/src/index.ts")
            boundaries.check_generated_paths_exist(root)

            write_paths("../../../../external/packages/removed-ui/src/index.ts")
            boundaries.check_generated_paths_exist(root)

            write_paths(root / "packages/removed-ui/src/index.ts")
            with self.assertRaises(SystemExit) as ctx:
                boundaries.check_generated_paths_exist(root)
            self.assertIn("packages/removed-ui", str(ctx.exception))

    def test_vsync_token_api(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            lib_rs = root / "crates/embedder/src/vsync.rs"
            lib_rs.parent.mkdir(parents=True)
            lib_rs.write_text(
                "pub trait Vsync: Send + Sync {\n"
                "    fn cancel_if_token(&self, token: FrameToken);\n"
                "}\n"
            )
            boundaries.check_vsync_token_api(root)

            lib_rs.write_text(
                "pub trait Vsync: Send + Sync {\n"
                "    fn cancel(&self);\n"
                "}\n"
            )
            with self.assertRaises(SystemExit) as ctx:
                boundaries.check_vsync_token_api(root)
            self.assertIn("FrameToken", str(ctx.exception))

    def test_markdown_links(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "docs").mkdir()
            (root / "docs/target.md").write_text("# Target\n")
            (root / "README.md").write_text("[Target](docs/target.md#sec)\n```md\n[Ign](missing.md)\n```\n")
            boundaries.check_markdown_links(root, ["README.md", "docs/target.md"])

            (root / "README.md").write_text("[Broken](docs/nope.md)\n")
            with self.assertRaises(SystemExit):
                boundaries.check_markdown_links(root, ["README.md"])

            # Kept Impasto skills must also pass link checking.
            skill = root / ".agents/skills/verify-impasto/SKILL.md"
            skill.parent.mkdir(parents=True)
            skill.write_text("[Broken](references/missing.md)\n")
            with self.assertRaises(SystemExit):
                boundaries.check_markdown_links(root, [".agents/skills/verify-impasto/SKILL.md"])

    def test_vsync_tla_spec_integrity(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            spec = root / "tools/vsync-ownership"
            spec.mkdir(parents=True)
            check_sh = spec / "check.sh"
            check_sh.write_text("#!/usr/bin/env bash\n")
            check_sh.chmod(0o755)
            tla = spec / "VsyncOwnership.tla"
            cfg = spec / "VsyncOwnership.cfg"
            tla.write_text("VARIABLES schedArmed, schedPending\nTypeOK == TRUE\nSingleVsyncOwner == TRUE\n")
            cfg.write_text("SPECIFICATION Spec\nINVARIANTS\n    TypeOK\nINVARIANT SingleVsyncOwner\n")
            skill = root / ".agents/skills/verify-vsync-ownership/SKILL.md"
            skill.parent.mkdir(parents=True)
            covered = root / "crates/engine/src/host/scheduler.rs"
            covered.parent.mkdir(parents=True)
            covered.write_text("// ok\n")
            skill.write_text("- `crates/engine/src/host/scheduler.rs`\n")

            boundaries.check_vsync_tla_spec_integrity(root)

            cfg.write_text("SPECIFICATION Spec\nINVARIANTS\n    TypeOK\n    BogusInvariant\n")
            with self.assertRaises(SystemExit) as ctx:
                boundaries.check_vsync_tla_spec_integrity(root)
            self.assertIn("BogusInvariant", str(ctx.exception))

            cfg.write_text("SPECIFICATION Spec\nINVARIANTS\n    TypeOK\n")
            tla.write_text("VARIABLES schedArmed\nTypeOK == TRUE\n")
            with self.assertRaises(SystemExit) as ctx:
                boundaries.check_vsync_tla_spec_integrity(root)
            self.assertIn("schedPending", str(ctx.exception))

            tla.write_text("VARIABLES schedArmed, schedPending\nTypeOK == TRUE\n")
            covered.unlink()
            with self.assertRaises(SystemExit) as ctx:
                boundaries.check_vsync_tla_spec_integrity(root)
            self.assertIn("crates/engine/src/host/scheduler.rs", str(ctx.exception))

    def test_vsync_drift_manifest_without_git(self):
        real_check_sh = TOOLS_DIR / "vsync-ownership/check.sh"
        covered_files = [
            "crates/engine/src/host/scheduler.rs",
            "crates/engine/src/host/multi_window/compositor.rs",
            "crates/engine/src/host/multi_window/surface_core.rs",
            "crates/engine/src/host/multi_window/script_core.rs",
            "crates/engine/src/host/multi_window/shared_raster.rs",
            "crates/embedder/src/display_clock.rs",
            "crates/embedder/src/android/vsync.rs",
            "crates/embedder/src/macos/vsync.rs",
            "crates/embedder/src/ios/vsync.rs",
            "crates/embedder/src/ohos/vsync.rs",
        ]
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            spec = root / "tools/vsync-ownership"
            spec.mkdir(parents=True)
            check_sh = spec / "check.sh"
            shutil.copy2(real_check_sh, check_sh)
            check_sh.chmod(0o755)
            for rel in covered_files:
                target = root / rel
                target.parent.mkdir(parents=True, exist_ok=True)
                target.write_text(f"// {rel}\n")

            update = subprocess.run([str(check_sh), "--update-baseline"], capture_output=True, text=True)
            self.assertEqual(update.returncode, 0, update.stderr)
            manifest = spec / "covered.sha256"
            self.assertTrue(manifest.exists())

            ok = subprocess.run([str(check_sh), "--check-drift"], capture_output=True, text=True)
            self.assertEqual(ok.returncode, 0, ok.stderr)
            self.assertIn("no drift across 10 covered files", ok.stdout)

            scheduler = root / "crates/engine/src/host/scheduler.rs"
            scheduler.write_text("// modified\n")
            drift = subprocess.run([str(check_sh), "--check-drift"], capture_output=True, text=True)
            self.assertEqual(drift.returncode, 1)
            self.assertIn("drift detected: crates/engine/src/host/scheduler.rs", drift.stderr)

            scheduler.write_text("// crates/engine/src/host/scheduler.rs\n")
            original_manifest = manifest.read_text()

            manifest.write_text(original_manifest + f"{'0' * 64}  crates/extra.rs\n")
            extra = subprocess.run([str(check_sh), "--check-drift"], capture_output=True, text=True)
            self.assertEqual(extra.returncode, 1)
            self.assertIn("unexpected entry", extra.stderr)
            self.assertIn("crates/extra.rs", extra.stderr)

            first_line = original_manifest.splitlines()[0]
            manifest.write_text(original_manifest + first_line + "\n")
            dup = subprocess.run([str(check_sh), "--check-drift"], capture_output=True, text=True)
            self.assertEqual(dup.returncode, 1)
            self.assertIn("duplicate entry", dup.stderr)

            manifest.write_text("\n".join(original_manifest.splitlines()[1:]) + "\n")
            unrecorded = subprocess.run([str(check_sh), "--check-drift"], capture_output=True, text=True)
            self.assertEqual(unrecorded.returncode, 1)
            self.assertIn("missing baseline hash", unrecorded.stderr)

            manifest.write_text("not-a-valid-line\n")
            malformed = subprocess.run([str(check_sh), "--check-drift"], capture_output=True, text=True)
            self.assertEqual(malformed.returncode, 1)
            self.assertIn("malformed line", malformed.stderr)

            manifest.write_text(original_manifest)
            scheduler.unlink()
            missing_file = subprocess.run([str(check_sh), "--check-drift"], capture_output=True, text=True)
            self.assertEqual(missing_file.returncode, 1)
            self.assertIn("missing covered file: crates/engine/src/host/scheduler.rs", missing_file.stderr)

            old_flag = subprocess.run([str(check_sh), "--check-sync-commit"], capture_output=True, text=True)
            self.assertEqual(old_flag.returncode, 2)
            self.assertIn("unknown flag: --check-sync-commit", old_flag.stderr)

    def test_no_library_env_reads(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            embedder_dir = root / "crates/embedder/src"
            runtime_dir = root / "crates/javascript/src"
            for d in (embedder_dir, runtime_dir):
                d.mkdir(parents=True)
            (embedder_dir / "config.rs").write_text(
                "pub fn ok() {}\n#[cfg(test)]\nmod tests {\n    fn t() { let _ = std::env::var_os(\"IMPASTO_TEST\"); }\n}\n"
            )
            (runtime_dir / "tests.rs").write_text(
                "fn t() { let _ = std::env::var(\"IMPASTO_TEST_LOG\"); }\n"
            )
            boundaries.check_no_library_env_reads(root)

            (embedder_dir / "bad.rs").write_text(
                "pub fn bad() { let _ = std::env::var(\"IMPASTO_FPS\"); }\n"
            )
            with self.assertRaises(SystemExit) as ctx:
                boundaries.check_no_library_env_reads(root)
            self.assertIn("std::env::var", str(ctx.exception))

            (embedder_dir / "bad.rs").unlink()
            (runtime_dir / "bad2.rs").write_text(
                "use std::env;\npub fn bad() { let _ = env::var_os(\"IMPASTO_TRACE\"); }\n"
            )
            with self.assertRaises(SystemExit) as ctx:
                boundaries.check_no_library_env_reads(root)
            self.assertIn("env::var_os", str(ctx.exception))

    def test_engine_tree_boundaries(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            session_dir = root / "crates/engine/src/session"
            raster_dir = root / "crates/engine/src/raster"
            embedder_dir = root / "crates/embedder/src"
            for d in (session_dir, raster_dir, embedder_dir):
                d.mkdir(parents=True)
            (session_dir / "mod.rs").write_text("use crate::scene::LayerTree;\n")
            (raster_dir / "shaper.rs").write_text("use crate::Rect;\n")
            (embedder_dir / "host.rs").write_text("use crate::bridge::Services;\n")
            # Tests (both tests/ dirs and inline #[cfg(test)] modules) may still construct tree::Tree directly.
            (raster_dir / "tests").mkdir()
            (raster_dir / "tests/partial.rs").write_text("use crate::tree::Tree;\n")
            (raster_dir / "shaper.rs").write_text(
                "use crate::Rect;\n#[cfg(test)]\nmod tests {\n    use crate::tree::Tree;\n}\n"
            )
            boundaries.check_engine_tree_boundaries(root)

            (session_dir / "mod.rs").write_text("use crate::tree::PlatformViewPlacement;\n")
            with self.assertRaises(SystemExit) as ctx:
                boundaries.check_engine_tree_boundaries(root)
            self.assertIn("crate::tree", str(ctx.exception))

            (session_dir / "mod.rs").write_text("use crate::scene::PlatformViewPlacement;\n")
            (raster_dir / "shaper.rs").write_text("use crate::tree::Rect;\n")
            with self.assertRaises(SystemExit) as ctx:
                boundaries.check_engine_tree_boundaries(root)
            self.assertIn("crate::tree", str(ctx.exception))

            (raster_dir / "shaper.rs").write_text("use crate::Rect;\n")
            (embedder_dir / "host.rs").write_text("use engine::tree::DevErrorOverlay;\n")
            with self.assertRaises(SystemExit) as ctx:
                boundaries.check_engine_tree_boundaries(root)
            self.assertIn("engine::tree", str(ctx.exception))

    def test_bundled_plugins_complete(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            bundled_dir = root / "crates/dev-host/src"
            bundled_dir.mkdir(parents=True)
            bundled_manifest = root / "crates/dev-host/Cargo.toml"
            bundled_lib = bundled_dir / "lib.rs"

            # Plugin that registers a JS module.
            cam_src = root / "packages/camera/rust/src"
            cam_src.mkdir(parents=True)
            (root / "packages/camera/plugin.toml").write_text('[rust]\npath = "rust"\n')
            (root / "packages/camera/rust/Cargo.toml").write_text('[package]\nname = "impasto-camera"\n')
            (cam_src / "lib.rs").write_text("pub fn register(r: &mut R) { registrar.add(X); }\n")

            # Helper plugin with no registered JS module (like media-session).
            helper_src = root / "packages/media-session/rust/src"
            helper_src.mkdir(parents=True)
            (root / "packages/media-session/plugin.toml").write_text('[rust]\npath = "rust"\n')
            (root / "packages/media-session/rust/Cargo.toml").write_text(
                '[package]\nname = "impasto-media-session"\n'
            )
            (helper_src / "lib.rs").write_text("pub fn register(_: &mut R) {}\n")

            bundled_manifest.write_text(
                '[package]\nname = "impasto-dev-host"\n[dependencies]\nimpasto-camera.workspace = true\n'
            )
            bundled_lib.write_text(
                "pub fn register(registrar: &mut R) { impasto_camera::register(registrar); }\n"
            )
            boundaries.check_bundled_plugins_complete(root)

            # Missing lib.rs registration fails.
            bundled_lib.write_text("pub fn register(_: &mut R) {}\n")
            with self.assertRaises(SystemExit) as ctx:
                boundaries.check_bundled_plugins_complete(root)
            self.assertIn("impasto-camera", str(ctx.exception))

            # Missing Cargo.toml dep fails.
            bundled_manifest.write_text('[package]\nname = "impasto-dev-host"\n[dependencies]\n')
            with self.assertRaises(SystemExit) as ctx:
                boundaries.check_bundled_plugins_complete(root)
            self.assertIn("impasto-camera", str(ctx.exception))

    def test_commit_message_validation(self):
        commit_msg.validate_commit_message(
            "fix(engine): clamp outline corner radii\n\n- pass.rs: clamp negative offset\n"
        )
        with self.assertRaises(ValueError):
            commit_msg.validate_commit_message("Fix(engine): Capitalized summary.")
        with self.assertRaises(ValueError):
            commit_msg.validate_commit_message("fix(engine): " + "x" * 70)
        with self.assertRaises(ValueError):
            commit_msg.validate_commit_message(
                "fix(engine): valid summary\n\nCo-authored-by: Claude <noreply@anthropic.com>\n"
            )
        with self.assertRaises(ValueError):
            commit_msg.validate_commit_message("fix(engine): valid summary\n\nGenerated-by: Cursor\n")

    def test_verify_cross_artifact_headers(self):
        import struct

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)

            # Minimal Mach-O 64-bit arm64 and x86_64 headers.
            macho_arm64 = root / "impasto-arm64"
            macho_arm64.write_bytes(struct.pack("<II", 0xFEEDFACF, 0x0100000C) + b"\x00" * 16)
            self.assertIn("Mach-O aarch64 OK", verify_cross.verify_binary(macho_arm64, "aarch64-apple-darwin"))
            with self.assertRaises(ValueError):
                verify_cross.verify_binary(macho_arm64, "x86_64-apple-darwin")

            # Minimal PE amd64 header.
            pe_x64 = root / "impasto.exe"
            dos = bytearray(64)
            dos[0:2] = b"MZ"
            struct.pack_into("<I", dos, 60, 64)
            pe = b"PE\x00\x00" + struct.pack("<H", 0x8664)
            pe_x64.write_bytes(bytes(dos) + pe)
            self.assertIn("PE x86_64 OK", verify_cross.verify_binary(pe_x64, "x86_64-pc-windows-msvc"))
            with self.assertRaises(ValueError):
                verify_cross.verify_binary(pe_x64, "aarch64-pc-windows-msvc")

            # Minimal static ELF64 aarch64 binary (musl).
            elf_musl = root / "impasto-musl"
            ehdr = bytearray(64)
            ehdr[0:4] = b"\x7fELF"
            ehdr[4] = 2  # 64-bit
            ehdr[5] = 1  # little-endian
            struct.pack_into("<H", ehdr, 18, 183)  # EM_AARCH64
            elf_musl.write_bytes(bytes(ehdr))
            self.assertIn(
                "ELF aarch64 static (musl) OK",
                verify_cross.verify_binary(elf_musl, "aarch64-unknown-linux-musl"),
            )
            with self.assertRaises(ValueError):
                verify_cross.verify_binary(elf_musl, "aarch64-unknown-linux-gnu")

            # Version comparison helper.
            self.assertLess(
                verify_cross.parse_version_tuple("2.28"),
                verify_cross.parse_version_tuple("2.39"),
            )

    def test_cfg_all_test_stripped(self):
        src = (
            '#[cfg(all(test, target_os = "macos"))]\n'
            "mod mac_tests {\n"
            '    fn t() { let _ = std::env::var("IMPASTO_TEST"); }\n'
            "}\n"
            "pub fn keep() {}\n"
        )
        stripped = boundaries._strip_cfg_test_blocks(src)
        self.assertNotIn("mac_tests", stripped)
        self.assertNotIn("IMPASTO_TEST", stripped)
        self.assertIn("pub fn keep() {}", stripped)

    def test_rust_lexer_masks_strings_chars_and_nested_comments(self):
        src = (
            'fn tricky<\'a, \'static>(s: &\'a str) {\n'
            '    let a = "{";\n'
            '    let b = r#"{"#;\n'
            '    let c = br#"}"#;\n'
            '    let d = cr#"{"#;\n'
            "    let e = '{';\n"
            "    let f = '\\'';\n"
            "    let g = b'}';\n"
            "    // {\n"
            "    /* outer /* { */ still comment } */\n"
            '    let h = "https://example.com/{}";\n'
            "    let r#type = 1;\n"
            "    let _ = (s, a, b, c, d, e, f, g, h, r#type);\n"
            "}\n"
            "pub fn after() {}\n"
        )
        masked = boundaries._mask_non_code(src)
        # 1:1 line count preservation.
        self.assertEqual(len(masked.splitlines()), len(src.splitlines()))
        self.assertEqual(len(masked), len(src))
        # Balanced braces on masked stream (only fn tricky{} and pub fn after(){}).
        self.assertEqual(masked.count("{"), 2)
        self.assertEqual(masked.count("}"), 2)
        # Lifetimes and raw identifiers remain code.
        self.assertIn("'a", masked)
        self.assertIn("'static", masked)
        self.assertIn("r#type", masked)
        self.assertIn("pub fn after() {}", masked)

    def test_cfg_test_with_brace_in_string_preserves_impl_tree(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            engine_dir = root / "crates/engine/src/tree"
            engine_dir.mkdir(parents=True)
            sample = (
                "#[cfg(test)]\n"
                "fn test() {\n"
                '    let s = "{";\n'
                "}\n\n"
                "impl Tree {}\n"
                "impl Default for Tree {}\n"
            )
            stripped = boundaries._strip_cfg_test_blocks(sample)
            self.assertNotIn("fn test()", stripped)
            self.assertIn("impl Tree {}", stripped)

            (engine_dir / "mod.rs").write_text(sample)
            self.assertEqual(boundaries.check_impl_tree_budget(root, max_blocks=12), 1)

            # Reject > 1 inherent impl Tree block in a single file.
            (engine_dir / "mod.rs").write_text(sample + "impl Tree {}\n")
            with self.assertRaises(SystemExit) as ctx:
                boundaries.check_impl_tree_budget(root, max_blocks=12)
            self.assertIn("max 1 per file", str(ctx.exception))

            # Reject total exceeding max_blocks across files.
            (engine_dir / "mod.rs").write_text("impl Tree {}\n")
            (engine_dir / "extra.rs").write_text("impl Tree {}\n")
            with self.assertRaises(SystemExit) as ctx:
                boundaries.check_impl_tree_budget(root, max_blocks=1)
            self.assertIn("budget max 1", str(ctx.exception))

    def test_cfg_any_test_or_feature_not_stripped(self):
        src = (
            '#[cfg(any(test, feature = "devtools-server"))]\n'
            "pub fn shared() {}\n"
            "#[cfg(not(test))]\n"
            "pub fn prod_only() {}\n"
        )
        stripped = boundaries._strip_cfg_test_blocks(src)
        self.assertIn("pub fn shared() {}", stripped)
        self.assertIn("pub fn prod_only() {}", stripped)
        self.assertFalse(boundaries._is_test_only_cfg('any(test, feature = "devtools-server")'))
        self.assertFalse(boundaries._is_test_only_cfg("not(test)"))
        self.assertTrue(boundaries._is_test_only_cfg('all(test, target_os = "macos")'))

    def test_embedder_images_boundary_catches_grouped_use(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            images_dir = root / "crates/engine/src/host/images"
            images_dir.mkdir(parents=True)

            # Allowed import.
            (images_dir / "ok.rs").write_text(
                "use crate::host::diagnostics::{DiagnosticsStore, TraceSpan};\n"
                "use crate::host::images::{self, types::AssetId as Id};\n"
            )
            boundaries.check_embedder_images_boundary(root)

            # Verify flattener directly on nested group, self, and alias.
            expanded = boundaries._expand_use_paths(
                "use crate::host::{a, runtime::{self, UiEngine as H, Poster}};\n"
                "use super::{types, runtime};\n"
            )
            self.assertEqual(
                expanded,
                [
                    "crate::host::a",
                    "crate::host::runtime",
                    "crate::host::runtime::UiEngine",
                    "crate::host::runtime::Poster",
                    "super::types",
                    "super::runtime",
                ],
            )

            # Grouped import crossing into crate::host::multi_window or legacy runtime must fail.
            (images_dir / "bad_group.rs").write_text(
                "use crate::host::{diagnostics::DiagnosticsStore, multi_window::RuntimeCore};\n"
            )
            with self.assertRaises(SystemExit) as ctx:
                boundaries.check_embedder_images_boundary(root)
            self.assertIn("crate::host::multi_window::RuntimeCore", str(ctx.exception))

            (images_dir / "bad_group.rs").write_text(
                "use crate::host::{diagnostics::DiagnosticsStore, runtime::UiEngine};\n"
            )
            with self.assertRaises(SystemExit) as ctx:
                boundaries.check_embedder_images_boundary(root)
            self.assertIn("crate::host::runtime::UiEngine", str(ctx.exception))

            # Direct inline path reference must also fail.
            (images_dir / "bad_group.rs").unlink()
            (images_dir / "bad_inline.rs").write_text("fn f() { let _ = super::surface::Id; }\n")
            with self.assertRaises(SystemExit) as ctx:
                boundaries.check_embedder_images_boundary(root)
            self.assertIn("super::surface", str(ctx.exception))

    def test_non_test_file_line_budget(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            legacy_rel = "crates/javascript/src/bundler/jsx.rs"
            legacy_path = root / legacy_rel
            legacy_path.parent.mkdir(parents=True)
            legacy_path.write_text("fn x() {}\n" * 1653)

            # Exact allowlist baseline passes.
            top = boundaries.check_non_test_file_line_budget(
                root, [legacy_rel], ceiling=1500, baseline={legacy_rel: 1653}
            )
            self.assertEqual(top, [(1653, legacy_rel)])

            # Allowlisted file growing by +1 line fails.
            legacy_path.write_text("fn x() {}\n" * 1654)
            with self.assertRaises(SystemExit) as ctx:
                boundaries.check_non_test_file_line_budget(
                    root, [legacy_rel], ceiling=1500, baseline={legacy_rel: 1653}
                )
            self.assertIn("1654", str(ctx.exception))

            # Stale allowlist entry (deleted file) fails.
            with self.assertRaises(SystemExit) as ctx:
                boundaries.check_non_test_file_line_budget(
                    root, [legacy_rel], ceiling=1500, baseline={"crates/gone/src/lib.rs": 1600}
                )
            self.assertIn("stale MONOLITH_BASELINE_ALLOWLIST", str(ctx.exception))

            # Stale allowlist entry (file shrunk <= ceiling) fails.
            legacy_path.write_text("fn x() {}\n" * 1500)
            with self.assertRaises(SystemExit) as ctx:
                boundaries.check_non_test_file_line_budget(
                    root, [legacy_rel], ceiling=1500, baseline={legacy_rel: 1653}
                )
            self.assertIn("stale MONOLITH_BASELINE_ALLOWLIST", str(ctx.exception))

            # New non-allowlisted file at 1,501 lines fails.
            new_rel = "crates/engine/src/huge.rs"
            new_path = root / new_rel
            new_path.parent.mkdir(parents=True)
            new_path.write_text("fn y() {}\n" * 1501)
            with self.assertRaises(SystemExit) as ctx:
                boundaries.check_non_test_file_line_budget(
                    root, [legacy_rel, new_rel], ceiling=1500, baseline={}
                )
            self.assertIn("1501", str(ctx.exception))

    def test_function_line_budgets(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            prod_rel = "crates/demo/src/lib.rs"
            prod = root / prod_rel
            prod.parent.mkdir(parents=True)
            long_fn = "pub fn long_worker() {\n" + "    let _ = 1;\n" * 160 + "}\n"
            prod.write_text(long_fn)

            test_rel = "crates/demo/tests/suite.rs"
            test_path = root / test_rel
            test_path.parent.mkdir(parents=True)
            test_path.write_text("fn t() {}\n" * 100)

            # Long production function returns a warning without raising SystemExit.
            warnings = boundaries.check_function_line_budgets(
                root,
                [prod_rel, test_rel],
                prod_fn_warn_ceiling=150,
                test_file_ceiling=2000,
                test_file_ratchet={},
            )
            self.assertEqual(len(warnings), 1)
            self.assertEqual(warnings[0][1], prod_rel)
            self.assertEqual(warnings[0][2], "long_worker")
            self.assertGreater(warnings[0][0], 150)

            # Oversized test file fails unless covered by frozen ratchet.
            test_path.write_text("fn t() {}\n" * 2001)
            with self.assertRaises(SystemExit) as ctx:
                boundaries.check_function_line_budgets(
                    root,
                    [prod_rel, test_rel],
                    prod_fn_warn_ceiling=150,
                    test_file_ceiling=2000,
                    test_file_ratchet={},
                )
            self.assertIn("2001", str(ctx.exception))

            # Frozen ratchet passes at exact count and fails on +1 growth.
            boundaries.check_function_line_budgets(
                root,
                [prod_rel, test_rel],
                prod_fn_warn_ceiling=150,
                test_file_ceiling=2000,
                test_file_ratchet={test_rel: 2001},
            )
            test_path.write_text("fn t() {}\n" * 2002)
            with self.assertRaises(SystemExit) as ctx:
                boundaries.check_function_line_budgets(
                    root,
                    [prod_rel, test_rel],
                    prod_fn_warn_ceiling=150,
                    test_file_ceiling=2000,
                    test_file_ratchet={test_rel: 2001},
                )
            self.assertIn("frozen test ratchet", str(ctx.exception))

    def test_no_new_thread_locals(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            allowed_rel = "crates/demo/src/allowed.rs"
            allowed = root / allowed_rel
            allowed.parent.mkdir(parents=True)
            allowed.write_text(
                "thread_local! { static X: usize = 0; }\n"
                "#[cfg(test)]\n"
                "thread_local! { static TEST_ONLY: usize = 1; }\n"
            )
            # Exact allowlist passes (test-only thread_local! is stripped).
            boundaries.check_no_new_thread_locals(
                root, [allowed_rel], allowlist={allowed_rel: 1}
            )

            # Adding a new production thread_local! in an unallowlisted file fails.
            bad_rel = "crates/demo/src/new_tls.rs"
            (root / bad_rel).write_text("thread_local! { static Y: usize = 0; }\n")
            with self.assertRaises(SystemExit) as ctx:
                boundaries.check_no_new_thread_locals(
                    root, [allowed_rel, bad_rel], allowlist={allowed_rel: 1}
                )
            self.assertIn(bad_rel, str(ctx.exception))

            # Stale allowlist entry fails when a thread_local! has been removed.
            allowed.write_text("pub fn clean() {}\n")
            with self.assertRaises(SystemExit) as ctx:
                boundaries.check_no_new_thread_locals(
                    root, [allowed_rel], allowlist={allowed_rel: 1}
                )
            self.assertIn("stale THREAD_LOCAL_BASELINE_ALLOWLIST", str(ctx.exception))

    def test_no_ad_hoc_package_path_registries(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            ok_rel = "packages/demo/rust/src/lib.rs"
            ok_path = root / ok_rel
            ok_path.parent.mkdir(parents=True)
            ok_path.write_text(
                "static PATHS: OnceLock<CanonicalPathRegistry<()>> = OnceLock::new();\n"
                "fn registry() -> &'static Registry { &REGISTRY }\n"
                "fn prune(entries: &mut BTreeMap<PathBuf, ()>) { entries.clear(); }\n"
                "static CB: fn(&mut BTreeMap<PathBuf, ()>) = prune;\n"
                "static RET_FN: fn() -> HashMap<PathBuf, u32> = make;\n"
                'static EXTERN_FN: unsafe extern "C" fn(u32) -> HashMap<PathBuf, u32> = make;\n'
                "static OPT_FN: Option<fn() -> (HashMap<PathBuf, u32>, BTreeMap<PathBuf, u32>)> = None;\n"
                "static MAP_OF_FN: HashMap<String, fn() -> HashMap<PathBuf, u32>> = HashMap::new();\n"
                "static USE_STR_MAP: u32 = 0;\n"
                "use std::collections::HashMap as StrMap;\n"
                "static OK_USE_MAP: StrMap<String, u32> = StrMap::new();\n"
                "use std::path::PathBuf as OuterP;\n"
                "mod shadow { type OuterP = u32; static OK_SHADOW: HashMap<OuterP, u32> = HashMap::new(); }\n"
                "type SelfKey = PathBuf;\n"
                "mod self_shadow_inner { type SelfKey = u32; static OK_SELF: HashMap<self::SelfKey, u32> = HashMap::new(); }\n"
                "mod self_missing_inner { static OK_SELF_MISSING: HashMap<self::SelfKey, u32> = HashMap::new(); }\n"
                "mod self_other_mod { type OtherKey = PathBuf; }\n"
                "mod self_peer_mod { static OK_SELF_PEER: HashMap<self::OtherKey, u32> = HashMap::new(); }\n"
                "static TUPLE_KEY_1: HashMap<(PathBuf,), u32> = HashMap::new();\n"
                "static TUPLE_KEY_2: HashMap<(PathBuf, u32), u32> = HashMap::new();\n"
                "static BY_NAME: OnceLock<HashMap<String, PathBuf>> = OnceLock::new();\n"
                "const CONST_MAP: Option<HashMap<PathBuf, ()>> = None;\n"
                "fn uses_raw() { let r#static: HashMap<PathBuf, ()> = HashMap::new(); drop(r#static); }\n"
                "// static COMMENTED: HashMap<PathBuf, ()> = HashMap::new();\n"
                'static DOC: &str = "static IN_STR: HashMap<PathBuf, ()> = HashMap::new();";\n'
                "type Loop = Loop;\n"
                "static LOOP: Option<Loop> = None;\n"
                "type GenericMap<K, V> = HashMap<K, V>;\n"
                "static STR_KEY: Option<GenericMap<String, ()>> = None;\n"
                "mod a { type M = HashMap<PathBuf, ()>; }\n"
                "mod b { type M = u32; static OK_NUM: M = 0; }\n"
                # Malformed declarations are left to rustc without false positives.
                "static : HashMap<PathBuf, u32> = HashMap::new();\n"
                "static mut : HashMap<PathBuf, u32> = HashMap::new();\n"
                "static NO_COLON HashMap<PathBuf, u32> = HashMap::new();\n"
                "static UNCLOSED: HashMap<PathBuf, u32 = HashMap::new();\n"
                "static UNTERMINATED: HashMap<PathBuf, u32>\n"
                "#[cfg(test)]\n"
                "mod tests { static T: OnceLock<HashMap<PathBuf, ()>> = OnceLock::new(); }\n"
            )
            boundaries.check_no_ad_hoc_package_path_registries(root, [ok_rel])

            bad_rel = "packages/demo/rust/src/bad.rs"
            bad_path = root / bad_rel
            bad_cases = [
                "static REG: LazyLock<Mutex<HashMap<PathBuf, u32>>> = LazyLock::new(Default::default);\n",
                "pub(crate) static mut REG: OnceLock<Mutex<BTreeMap<std::path::PathBuf, u32>>> = OnceLock::new();\n",
                "static r#type: OnceLock<HashMap<PathBuf, u32>> = OnceLock::new();\n",
                "static REG: ::std::collections::HashMap<::std::path::PathBuf, u32> = HashMap::new();\n",
                "static REG: std :: collections :: BTreeMap < std :: path :: PathBuf , u32 > = BTreeMap::new();\n",
                "static REG: HashMap<path::PathBuf, u32> = HashMap::new();\n",
                "static REG: HashMap<&'static path::PathBuf, u32> = HashMap::new();\n",
                "type MyMap = HashMap<PathBuf, u32>;\nstatic X: OnceLock<MyMap> = OnceLock::new();\n",
                "static X: MyMap = MyMap::new();\ntype MyMap = std::collections::BTreeMap<path::PathBuf, u32>;\n",
                "type MyMap<K, V> = HashMap<K, V>;\nstatic X: MyMap<path::PathBuf, u32> = HashMap::new();\n",
                "type Key = ::std :: path :: PathBuf;\nstatic X: HashMap<Key, u32> = HashMap::new();\n",
                "type r#map = HashMap<PathBuf, u32>;\nstatic r#type: r#map = HashMap::new();\n",
                "type Outer = HashMap<PathBuf, u32>;\nmod inner { static X: Outer = HashMap::new(); }\n",
                "static NESTED: OnceLock<HashMap<String, BTreeMap<PathBuf, u32>>> = OnceLock::new();\n",
                "static MULTILINE: OnceLock<\n  /* comment */\n  Mutex<HashMap<path::PathBuf, u32>>,\n> = OnceLock::new();\n",
                # `use ... as` aliases (including grouped braces and FxHashMap/IndexMap).
                "use std::path::PathBuf as P;\nstatic X: HashMap<P, u32> = HashMap::new();\n",
                "use std::collections::HashMap as Map;\nstatic X: Map<PathBuf, u32> = Map::new();\n",
                "use std::collections::BTreeMap as Map;\nstatic X: Map<PathBuf, u32> = Map::new();\n",
                "use rustc_hash::FxHashMap as Map;\nstatic X: Map<PathBuf, u32> = Map::new();\n",
                "use indexmap::IndexMap as Map;\nstatic X: Map<PathBuf, u32> = Map::new();\n",
                "use std::collections::{HashMap as Map};\nstatic X: Map<PathBuf, u32> = Map::new();\n",
                "use std::path::{PathBuf as P};\nstatic X: HashMap<P, u32> = HashMap::new();\n",
                "use std::{collections::{HashMap as Map, BTreeMap as BMap}, path::{self, PathBuf as P}};\nstatic X: Map<P, u32> = Map::new();\n",
                "use std::collections as col;\nuse col::FxHashMap as Map;\nuse std::path::PathBuf as P;\nstatic X: Map<P, u32> = Map::new();\n",
                # Parenthesized types.
                "static X: HashMap<(PathBuf), u32> = HashMap::new();\n",
                "static X: Mutex<((HashMap<(PathBuf), u32>))> = Mutex::new(HashMap::new());\n",
                "use std::path::PathBuf as P;\nstatic X: Mutex<((HashMap<(&'static (P)), u32>))> = Mutex::new(HashMap::new());\n",
                "type WrappedPath = (PathBuf);\nstatic X: HashMap<WrappedPath, u32> = HashMap::new();\n",
                # Mixed tuple / map holding fn ptr must still be caught.
                "static R: (fn() -> HashMap<PathBuf, u32>, HashMap<PathBuf, u32>) = (make, HashMap::new());\n",
                "static R: HashMap<PathBuf, fn() -> u32> = HashMap::new();\n",
                # Raw identifiers (`r#`).
                "static X: HashMap<r#PathBuf, u32> = HashMap::new();\n",
                "static X: r#HashMap<r#PathBuf, u32> = HashMap::new();\n",
                "type r#K = r#PathBuf;\nstatic X: HashMap<K, u32> = HashMap::new();\n",
                "use std::path::r#PathBuf as r#P;\nstatic X: HashMap<P, u32> = HashMap::new();\n",
                "use std::collections::r#HashMap as r#Map;\nstatic X: Map<r#PathBuf, u32> = Map::new();\n",
                # Current-scope qualified `self::` aliases.
                "type K = PathBuf;\nstatic X: HashMap<self::K, u32> = HashMap::new();\n",
                "mod inner {\n  type K = PathBuf;\n  static X: HashMap<self::K, u32> = HashMap::new();\n}\n",
                "mod inner {\n  type K = PathBuf;\n  fn init() {\n    static X: HashMap<self::K, u32> = HashMap::new();\n  }\n}\n",
                "mod inner {\n  mod sub { type K = PathBuf; }\n  static X: HashMap<self::sub::K, u32> = HashMap::new();\n}\n",
                "mod inner {\n  type r#K = r#PathBuf;\n  static X: HashMap<self::r#K, u32> = HashMap::new();\n}\n",
            ]
            for idx, snippet in enumerate(bad_cases):
                with self.subTest(case=idx, snippet=snippet):
                    bad_path.write_text(snippet)
                    with self.assertRaises(SystemExit) as ctx:
                        boundaries.check_no_ad_hoc_package_path_registries(root, [ok_rel, bad_rel])
                    self.assertIn("CanonicalPathRegistry", str(ctx.exception))

            # Deep acyclic alias chain (1100 levels) must fail cleanly without RecursionError.
            deep_lines = ["type T0 = u32;"]
            for i in range(1, 1100):
                deep_lines.append(f"type T{i} = T{i - 1};")
            deep_lines.append("static DEEP: T1099 = 0;")
            bad_path.write_text("\n".join(deep_lines) + "\n")
            with self.assertRaises(SystemExit) as ctx:
                boundaries.check_no_ad_hoc_package_path_registries(root, [ok_rel, bad_rel])
            deep_msg = str(ctx.exception)
            self.assertIn(bad_rel, deep_msg)
            self.assertIn("depth limit", deep_msg)
            self.assertRegex(deep_msg, r"type `T\d+`")

            # Deep nested generics (1100 levels of Option<...>) must fail cleanly without RecursionError.
            nested_opt = "Option<" * 1100 + "u32" + ">" * 1100
            bad_path.write_text(f"static DEEP_OPT: {nested_opt} = None;\n")
            with self.assertRaises(SystemExit) as ctx:
                boundaries.check_no_ad_hoc_package_path_registries(root, [ok_rel, bad_rel])
            opt_msg = str(ctx.exception)
            self.assertIn(bad_rel, opt_msg)
            self.assertIn("depth limit", opt_msg)
            self.assertIn("type `Option`", opt_msg)

            # Deep nested parentheses around PathBuf key must also hit budget cleanly.
            nested_parens = "(" * 1100 + "PathBuf" + ")" * 1100
            bad_path.write_text(f"static DEEP_PARENS: HashMap<{nested_parens}, u32> = HashMap::new();\n")
            with self.assertRaises(SystemExit) as ctx:
                boundaries.check_no_ad_hoc_package_path_registries(root, [ok_rel, bad_rel])
            paren_msg = str(ctx.exception)
            self.assertIn(bad_rel, paren_msg)
            self.assertIn("depth limit", paren_msg)

            # Exponential diamond alias graph must hit step limit cleanly without hanging.
            exp_lines = ["type D0 = u32;"]
            for i in range(1, 20):
                exp_lines.append(f"type D{i} = (D{i - 1}, D{i - 1});")
            exp_lines.append("static EXP: D19 = todo!();")
            bad_path.write_text("\n".join(exp_lines) + "\n")
            with self.assertRaises(SystemExit) as ctx:
                boundaries.check_no_ad_hoc_package_path_registries(root, [ok_rel, bad_rel])
            exp_msg = str(ctx.exception)
            self.assertIn(bad_rel, exp_msg)
            self.assertIn("step limit", exp_msg)
            self.assertRegex(exp_msg, r"type `D\d+`")

    def test_no_builtin_plugin_deps(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            app = root / "examples/demo/app.toml"
            plugin = root / "packages/sample/plugin.toml"
            app.parent.mkdir(parents=True)
            plugin.parent.mkdir(parents=True)
            app.write_text('[dependencies]\n"@impasto/http" = { path = "../../packages/http" }\n')
            plugin.write_text('[dependencies]\n"@impasto/file-system" = { path = "../file-system" }\n')
            working = ["examples/demo/app.toml", "packages/sample/plugin.toml"]
            boundaries.check_no_builtin_plugin_deps(root, working)

            app.write_text('[dependencies]\n"@impasto/http" = "builtin"\n')
            with self.assertRaises(SystemExit) as ctx:
                boundaries.check_no_builtin_plugin_deps(root, working)
            self.assertIn("@impasto/http", str(ctx.exception))

    def test_no_legacy_root_impasto_imports(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            ok_file = root / "examples/demo/src/ok.tsx"
            ok_file.parent.mkdir(parents=True)
            ok_file.write_text(
                'import { View, type Path2D } from "impasto";\n'
                'import type { debug } from "impasto";\n'
                '// import { animate } from "impasto";\n'
                'import { animate } from "impasto/motion";\n'
                'import { Path2D } from "impasto/canvas";\n'
                'import { debug } from "impasto/debug";\n'
            )
            working = ["examples/demo/src/ok.tsx"]
            boundaries.check_no_legacy_root_impasto_imports(root, working)

            bad_file = root / "packages/demo/src/bad.tsx"
            bad_file.parent.mkdir(parents=True)
            bad_file.write_text('import { View, Path2D as P } from "impasto";\n')
            with self.assertRaises(SystemExit) as ctx:
                boundaries.check_no_legacy_root_impasto_imports(
                    root, [*working, "packages/demo/src/bad.tsx"]
                )
            self.assertIn("impasto/canvas", str(ctx.exception))

            bad_file.write_text('import { subtract } from "impasto";\n')
            with self.assertRaises(SystemExit) as ctx:
                boundaries.check_no_legacy_root_impasto_imports(
                    root, [*working, "packages/demo/src/bad.tsx"]
                )
            self.assertIn("impasto/motion", str(ctx.exception))

    def test_bench_regression_indexing_percentiles_and_coverage(self):
        self.assertEqual(bench_regression._self_test(), 0)
        true_bin = Path("/usr/bin/true")
        if true_bin.is_file():
            self.assertEqual(
                bench_regression.main(["ab", str(true_bin), str(true_bin), "--rounds", "1"]),
                1,
            )


if __name__ == "__main__":
    suite = unittest.defaultTestLoader.loadTestsFromTestCase(RepoInvariantChecksTest)
    result = unittest.TextTestRunner(verbosity=2).run(suite)
    sys.exit(0 if result.wasSuccessful() else 1)
