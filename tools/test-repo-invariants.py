#!/usr/bin/env python3
"""Unit tests verifying each repo invariant checker catches real violations and passes valid input."""

import importlib.util
import json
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


class RepoInvariantChecksTest(unittest.TestCase):
    def test_javascript_no_networking(self):
        boundaries.check_javascript_no_networking({"quickjs-jit", "url", "reactive"})
        with self.assertRaises(SystemExit) as ctx:
            boundaries.check_javascript_no_networking({"url", "reqwest"})
        self.assertIn("packages/*", str(ctx.exception))

    def test_raster_single_path(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            src = root / "crates/raster/src/compositor"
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
            lib_rs = root / "crates/embedder/common/src/lib.rs"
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

            # Kept coding skills must also pass link checking.
            skill = root / ".agents/skills/rust-best-practice/SKILL.md"
            skill.parent.mkdir(parents=True)
            skill.write_text("[Broken](references/missing.md)\n")
            with self.assertRaises(SystemExit):
                boundaries.check_markdown_links(root, [".agents/skills/rust-best-practice/SKILL.md"])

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
            covered = root / "crates/embedder/common/src/scheduler.rs"
            covered.parent.mkdir(parents=True)
            covered.write_text("// ok\n")
            skill.write_text("- `crates/embedder/common/src/scheduler.rs`\n")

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
            self.assertIn("crates/embedder/common/src/scheduler.rs", str(ctx.exception))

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


if __name__ == "__main__":
    suite = unittest.defaultTestLoader.loadTestsFromTestCase(RepoInvariantChecksTest)
    result = unittest.TextTestRunner(verbosity=2).run(suite)
    sys.exit(0 if result.wasSuccessful() else 1)
