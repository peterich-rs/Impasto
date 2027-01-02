#[allow(clippy::expect_used, reason = "integration test assertions")]
mod tests {
    use std::fs;
    use std::path::Path;
    use std::process::{Command, Output};

    use serde_json::Value;

    fn run_impasto(cwd: &Path, args: &[&str], env: &[(&str, &str)]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_impasto"));
        command.current_dir(cwd).args(args);
        for (key, value) in env {
            command.env(key, value);
        }
        command.output().expect("spawn impasto")
    }

    fn assert_success(output: &Output) {
        assert!(
            output.status.success(),
            "stdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn write_app(root: &Path, toml_extra: &str, main_tsx: &str) {
        fs::create_dir_all(root.join("src")).expect("create src");
        fs::write(root.join("src/main.tsx"), main_tsx).expect("write main.tsx");
        fs::write(
            root.join("app.toml"),
            format!(
                r#"
name = "assemble-fixture"
version = "1.0.0"
targets = ["android"]
{toml_extra}
"#
            ),
        )
        .expect("write app.toml");
    }

    #[test]
    fn reentrancy_guard_rejects_sync_and_build_inside_assemble() {
        let dir = tempfile::tempdir().expect("tempdir");
        write_app(dir.path(), "", "export default () => null;\n");

        let sync = run_impasto(
            dir.path(),
            &["sync", "--platform", "android"],
            &[("IMPASTO_IN_ASSEMBLE", "1")],
        );
        assert!(!sync.status.success());
        assert!(
            String::from_utf8_lossy(&sync.stderr).contains("IMPASTO_IN_ASSEMBLE"),
            "stderr: {}",
            String::from_utf8_lossy(&sync.stderr)
        );

        let build = run_impasto(
            dir.path(),
            &["build", "bundle", "--platform", "android"],
            &[("IMPASTO_IN_ASSEMBLE", "1")],
        );
        assert!(!build.status.success());
        assert!(
            String::from_utf8_lossy(&build.stderr).contains("IMPASTO_IN_ASSEMBLE"),
            "stderr: {}",
            String::from_utf8_lossy(&build.stderr)
        );
    }

    #[test]
    fn sync_and_assemble_skip_native_produce_debug_dev_and_release_outputs() {
        let dir = tempfile::tempdir().expect("tempdir");
        // Include a space in a subfolder path to verify Make depfile escaping.
        let app_dir = dir.path().join("my app");
        fs::create_dir_all(&app_dir).expect("create app dir");
        write_app(
            &app_dir,
            "",
            r#"import { Text, mount } from "impasto";
mount(<Text>hello assemble</Text>);
"#,
        );

        // Sync Debug -> assemble Debug & Development
        let sync_debug = run_impasto(&app_dir, &["sync", "--platform", "android"], &[]);
        assert_success(&sync_debug);

        let debug_view = app_dir.join(".impasto/views/android/default/debug.json");
        assert!(debug_view.is_file());

        for (script_mode, expected_script) in [("debug", "app.js"), ("development", "app.js")] {
            let out_dir = dir.path().join(format!("out-{script_mode}"));
            let depfile = out_dir.join("deps.d");
            let inputs_file = out_dir.join("inputs.txt");
            let outputs_file = out_dir.join("outputs.txt");
            let perf_json = out_dir.join("perf.json");
            let assemble = run_impasto(
                &app_dir,
                &[
                    "assemble",
                    "--plan",
                    debug_view.to_str().expect("utf8"),
                    "--platform",
                    "android",
                    "--mode",
                    "debug",
                    "--script-mode",
                    script_mode,
                    "--output",
                    out_dir.to_str().expect("utf8"),
                    "--depfile",
                    depfile.to_str().expect("utf8"),
                    "--inputs-file",
                    inputs_file.to_str().expect("utf8"),
                    "--outputs-file",
                    outputs_file.to_str().expect("utf8"),
                    "--perf-json",
                    perf_json.to_str().expect("utf8"),
                    "--skip-native",
                ],
                &[],
            );
            assert_success(&assemble);

            assert!(out_dir.join("assets").join(expected_script).is_file());
            assert!(out_dir.join("assets/plugins-manifest.json").is_file());
            assert!(out_dir.join("framework-outputs.json").is_file());
            assert!(inputs_file.is_file());
            assert!(outputs_file.is_file());
            assert!(perf_json.is_file());
            let telemetry: Value =
                serde_json::from_slice(&fs::read(&perf_json).expect("read perf"))
                    .expect("parse perf");
            assert_eq!(telemetry["schemaVersion"], 1);
            assert_eq!(telemetry["platform"], "android");
            assert_eq!(telemetry["scriptMode"], script_mode);
            assert!(telemetry["planId"].is_string());
            assert!(telemetry["assemblyId"].is_string());
            assert!(telemetry["totalMs"].is_u64());
            let stages = telemetry["stages"].as_array().expect("stages array");
            let stage_names: Vec<&str> = stages
                .iter()
                .map(|s| s["name"].as_str().expect("stage name"))
                .collect();
            assert_eq!(
                stage_names,
                vec![
                    "open_plan",
                    "link_bundle",
                    "select_and_verify",
                    "publish_assembly",
                    "compile_native",
                    "stage_outputs",
                ]
            );
            assert_eq!(stages[3]["cacheHit"], false);
            assert_eq!(stages[3]["invalidationReason"], "assembly_changed");
            assert_eq!(stages[4]["cacheHit"], false);
            assert_eq!(stages[4]["invalidationReason"], "skip_native");

            let dep_text = fs::read_to_string(&depfile).expect("read depfile");
            assert!(
                dep_text.contains("my\\ app"),
                "expected escaped space in depfile, got: {dep_text}"
            );

            let fw_outputs: Value = serde_json::from_slice(
                &fs::read(out_dir.join("framework-outputs.json")).expect("read"),
            )
            .expect("parse framework-outputs");
            assert_eq!(fw_outputs["schemaVersion"], 1);
            assert_eq!(fw_outputs["scriptMode"], script_mode);
            assert_eq!(fw_outputs["target"], "android");

            // Re-running keeps identical inputs list mtime (write_list_if_changed).
            let mtime_before = fs::metadata(&inputs_file)
                .expect("meta")
                .modified()
                .expect("mtime");
            std::thread::sleep(std::time::Duration::from_millis(20));
            let assemble_again = run_impasto(
                &app_dir,
                &[
                    "assemble",
                    "--plan",
                    debug_view.to_str().expect("utf8"),
                    "--platform",
                    "android",
                    "--mode",
                    "debug",
                    "--script-mode",
                    script_mode,
                    "--output",
                    out_dir.to_str().expect("utf8"),
                    "--inputs-file",
                    inputs_file.to_str().expect("utf8"),
                    "--perf-json",
                    perf_json.to_str().expect("utf8"),
                    "--skip-native",
                ],
                &[],
            );
            assert_success(&assemble_again);
            let telemetry_again: Value =
                serde_json::from_slice(&fs::read(&perf_json).expect("read perf again"))
                    .expect("parse perf again");
            let stages_again = telemetry_again["stages"].as_array().expect("stages again");
            assert_eq!(stages_again[3]["name"], "publish_assembly");
            assert_eq!(stages_again[3]["cacheHit"], true);
            assert!(stages_again[3]["invalidationReason"].is_null());
            let mtime_after = fs::metadata(&inputs_file)
                .expect("meta")
                .modified()
                .expect("mtime");
            assert_eq!(mtime_before, mtime_after);
        }

        // Sync Release -> assemble Release produces app.bin + app.sym
        let sync_release = run_impasto(
            &app_dir,
            &["sync", "--release", "--platform", "android"],
            &[],
        );
        assert_success(&sync_release);

        let release_view = app_dir.join(".impasto/views/android/default/release.json");
        assert!(release_view.is_file());
        let rel_out = dir.path().join("out-release");
        let assemble_release = run_impasto(
            &app_dir,
            &[
                "assemble",
                "--plan",
                release_view.to_str().expect("utf8"),
                "--platform",
                "android",
                "--mode",
                "release",
                "--output",
                rel_out.to_str().expect("utf8"),
                "--skip-native",
            ],
            &[],
        );
        assert_success(&assemble_release);
        assert!(rel_out.join("assets/app.bin").is_file());
        assert!(rel_out.join("symbols/app.sym").is_file());
        assert!(rel_out.join("assets/plugins-manifest.json").is_file());
        assert!(rel_out.join("framework-outputs.json").is_file());
    }

    #[test]
    fn sync_release_prunes_unused_plugin_and_assemble_detects_drift() {
        let dir = tempfile::tempdir().expect("tempdir");
        let clipboard_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packages/clipboard");
        write_app(
            dir.path(),
            &format!(
                r#"
[dependencies]
"@impasto/clipboard" = {{ path = {:?} }}
"#,
                clipboard_path.display(),
            ),
            r#"import { Text, mount } from "impasto";
mount(<Text>no plugin yet</Text>);
"#,
        );

        let sync = run_impasto(
            dir.path(),
            &["sync", "--release", "--platform", "android"],
            &[],
        );
        assert_success(&sync);

        let release_view = dir
            .path()
            .join(".impasto/views/android/default/release.json");
        let pointer: Value = serde_json::from_slice(&fs::read(&release_view).expect("read view"))
            .expect("parse view");
        let plan_path = Path::new(pointer["path"].as_str().expect("plan path"));
        let plan_json: Value =
            serde_json::from_slice(&fs::read(plan_path.join("plan.json")).expect("read plan"))
                .expect("parse plan");
        let retained = plan_json["selection"]["retainedCrates"]
            .as_array()
            .expect("retainedCrates");
        assert!(
            !retained.iter().any(|item| item == "impasto-clipboard"),
            "expected unused @impasto/clipboard to be pruned in release plan: {retained:?}"
        );

        // Now edit src/main.tsx to import the previously unused plugin!
        fs::write(
            dir.path().join("src/main.tsx"),
            r#"import { Clipboard } from "@impasto/clipboard";
import { Text, mount } from "impasto";
void Clipboard.getString;
mount(<Text>now uses clipboard</Text>);
"#,
        )
        .expect("update main.tsx");

        let out_dir = dir.path().join("out-drift");
        let assemble = run_impasto(
            dir.path(),
            &[
                "assemble",
                "--plan",
                release_view.to_str().expect("utf8"),
                "--platform",
                "android",
                "--mode",
                "release",
                "--output",
                out_dir.to_str().expect("utf8"),
                "--skip-native",
            ],
            &[],
        );
        assert!(!assemble.status.success());
        let stderr = String::from_utf8_lossy(&assemble.stderr);
        assert!(
            stderr.contains("impasto sync --release --platform android"),
            "expected remediation command in stderr, got: {stderr}"
        );
    }
}
