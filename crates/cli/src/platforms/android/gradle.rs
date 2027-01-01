//! Android Gradle build orchestrator backed by the SDK dual plugins.

use std::collections::BTreeSet;
use std::env;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail, ensure};

use crate::plugins;
use crate::plugins::graph::TargetPlatform;
use crate::plugins::select::{NativeUsage, SelectionInput, select};
use crate::project::app::App;
use crate::project::sdk::{self, ResolvedSdk, SdkOrigin};
use crate::project::toolchain;
use crate::workflow::assemble::PlanStaleError;
use crate::workflow::build::{BuildOptions, PlatformArtifact, with_auto_replan};
use crate::workflow::plan::{
    BuildMode, PlanRef, build_configuration_plan, publish_plan, sdk_fingerprint,
};
use crate::workflow::request::{
    AndroidArtifactKind, ArtifactReceipt, CONTRACT_SCHEMA_VERSION, ScriptMode,
};

/// Build an Android APK, App Bundle, or standalone AAR via the SDK Gradle plugins.
pub fn build_android(
    app: &App,
    options: &BuildOptions,
    artifact: AndroidArtifactKind,
    local_install: bool,
    maven_repo: Option<&Path>,
) -> Result<PlatformArtifact> {
    app.require("android")?;
    crate::project::create::scaffold(app)?;

    let sdk = resolve_sdk()?;
    let mode = if options.debug {
        BuildMode::Debug
    } else {
        BuildMode::Release
    };
    let mode_capital = match mode {
        BuildMode::Debug => "Debug",
        BuildMode::Release => "Release",
    };
    let profile = mode.as_str();
    let project_dir = app.root.join("android");
    let gradle_output = app.build_dir().join("android/gradle");
    let _lock = crate::platforms::ios::lock_directory(&gradle_output)?;

    let step = toolchain::Step::start(format!("Preparing Android {profile} plan"));
    let plan_ref = std::cell::RefCell::new(prepare_and_publish_plan(app, &sdk, mode, options)?);
    step.finish();

    let variant_name = build_variant_name(app, mode_capital);
    let task_name = match artifact {
        AndroidArtifactKind::Apk => format!(":app:assemble{variant_name}"),
        AndroidArtifactKind::Appbundle => format!(":app:bundle{variant_name}"),
        AndroidArtifactKind::Aar if maven_repo.is_some() => {
            format!(":app:publishImpastoMaven{variant_name}")
        }
        AndroidArtifactKind::Aar => format!(":app:impastoPackageAar{variant_name}"),
    };
    let artifact_label = match artifact {
        AndroidArtifactKind::Apk => "APK",
        AndroidArtifactKind::Appbundle => "App Bundle",
        AndroidArtifactKind::Aar if maven_repo.is_some() => "Maven AAR",
        AndroidArtifactKind::Aar => "AAR",
    };

    let receipt_path = with_auto_replan(
        || {
            let current_plan = plan_ref.borrow();
            let step = toolchain::Step::start(format!(
                "Building Android {artifact_label} with Gradle ({variant_name})"
            ));
            let result = run_gradle_build(
                app,
                &sdk,
                &project_dir,
                &gradle_output,
                &current_plan,
                &task_name,
                options,
                local_install,
                maven_repo,
                mode,
            );
            step.finish();
            result?;
            find_receipt_path(&gradle_output, &variant_name, mode.as_str(), artifact)
        },
        |_stale| {
            let step = toolchain::Step::start("Refreshing stale Android plan");
            *plan_ref.borrow_mut() = prepare_and_publish_plan(app, &sdk, mode, options)?;
            step.finish();
            Ok(())
        },
    )?;

    let receipt = load_and_validate_receipt(&receipt_path, &plan_ref.borrow().plan_id)?;
    let variant_dir = receipt_path
        .parent()
        .and_then(Path::file_name)
        .and_then(|name| name.to_str())
        .unwrap_or(profile);
    let assemble_assets_dir = gradle_output
        .join("app/intermediates/impasto/assemble")
        .join(variant_dir)
        .join("assets");

    let artifacts_root = app.build_dir().join("android");
    let published = match artifact {
        AndroidArtifactKind::Apk => publish_primary_from_receipt(
            &receipt,
            "apk",
            &artifacts_root.join("apk").join(profile),
        )?,
        AndroidArtifactKind::Appbundle => publish_primary_from_receipt(
            &receipt,
            "appbundle",
            &artifacts_root.join("appbundle").join(profile),
        )?,
        AndroidArtifactKind::Aar => {
            publish_aars_from_receipt(&receipt, profile, &artifacts_root.join("aar"))?
        }
    };

    ensure!(
        published.is_file(),
        "Gradle did not produce {}",
        published.display()
    );

    let plugin_manifest = {
        let contract = assemble_assets_dir.join("plugins-manifest.json");
        contract
            .is_file()
            .then(|| fs::read(&contract))
            .transpose()?
    };
    let packaged_script = Path::new(&receipt.packaged_script)
        .file_name()
        .map(|name| assemble_assets_dir.join(name))
        .filter(|path| path.is_file());

    if let Some(repo_dir) = maven_repo {
        let maven_receipt_path = find_maven_receipt_path(&gradle_output, &variant_name, profile)?;
        let raw: serde_json::Value = serde_json::from_slice(&fs::read(&maven_receipt_path)?)
            .with_context(|| format!("Parse {}", maven_receipt_path.display()))?;
        let coordinate = raw["coordinate"]
            .as_str()
            .context("Maven receipt is missing 'coordinate'")?;
        eprintln!(
            "impasto: Published {coordinate} to {} (receipt: {})",
            repo_dir.display(),
            maven_receipt_path.display()
        );
        println!("{coordinate}");
    } else {
        println!("{}", published.display());
    }
    Ok(PlatformArtifact {
        path: published,
        plugin_manifest,
        script_mode: receipt.script_mode,
        packaged_script,
    })
}

fn prepare_and_publish_plan(
    app: &App,
    sdk: &ResolvedSdk,
    mode: BuildMode,
    options: &BuildOptions,
) -> Result<PlanRef> {
    let native = plugins::prepare(app, "android", options.verbose)?;
    let fingerprint = sdk_fingerprint(sdk);
    let graph = plugins::graph::resolve_graph(app, &fingerprint, TargetPlatform::Android)?;
    let descriptors = native.descriptor_snapshot(&graph, graph.graph_digest.clone())?;
    let selection = match mode {
        BuildMode::Debug => select(
            &graph,
            &descriptors,
            &app.android.permissions,
            SelectionInput::Debug,
        )?,
        BuildMode::Release => {
            let entry = app.entry_for(Some("android"));
            let linked = javascript::bundler::bundle(javascript::bundler::BundleOptions {
                root: app.root.clone(),
                assets_dir: Some(app.assets().to_path_buf()),
                entry,
                framework: sdk.framework.clone(),
                release: true,
                split: true,
                hot: false,
                plugins: Some(native.linker_manifest()),
                defines: app.defines(&options.defines),
                declared_packages: app.enforce_dependencies.then(|| app.dependencies.clone()),
                ..Default::default()
            })?;
            for warning in &linked.warnings {
                eprintln!("{warning}");
            }
            let usage = NativeUsage::from_bundle(&linked);
            select(
                &graph,
                &descriptors,
                &app.android.permissions,
                SelectionInput::Release(&usage),
            )?
        }
    };
    let plan = build_configuration_plan(
        app,
        sdk,
        &graph,
        &descriptors,
        selection,
        app.flavor.as_deref(),
        mode,
        &options.defines,
    )?;
    // `publish_plan` drops `publication.lock` before returning, so Gradle never runs under it.
    publish_plan(app, sdk, &graph, &descriptors, &plan)
}

#[allow(
    clippy::too_many_arguments,
    reason = "explicit inputs keep Gradle invocation construction transparent"
)]
fn run_gradle_build(
    app: &App,
    sdk: &ResolvedSdk,
    project_dir: &Path,
    gradle_output: &Path,
    plan_ref: &PlanRef,
    task_name: &str,
    options: &BuildOptions,
    local_install: bool,
    maven_repo: Option<&Path>,
    mode: BuildMode,
) -> Result<()> {
    let gradle = locate_gradle(project_dir)?;
    let mut command = Command::new(gradle);
    command
        .arg("-p")
        .arg(project_dir)
        .arg(task_name)
        .arg(gradle_path_property(
            "impastoPlan",
            &plan_ref.path.join("plan.json"),
        ))
        .arg(format!(
            "-PimpastoScriptMode={}",
            script_mode_cli_value(options.script_mode)
        ))
        .arg(gradle_path_property("impastoGradleBuildDir", gradle_output))
        .arg(gradle_path_property("impastoSdk", &sdk.framework));

    if let Ok(cli_exe) = env::current_exe() {
        command.arg(gradle_path_property("impastoCli", &cli_exe));
    }
    if app.flavor.is_some() {
        command
            .arg(gradle_path_property(
                "impastoCargoTargetDir",
                &app.build_dir().join("target"),
            ))
            .arg("--project-cache-dir")
            .arg(app.build_dir().join("android/gradle-cache"));
    }
    if local_install {
        command.arg("-PimpastoLocalSigning=true");
    }
    if let Some(repo_dir) = maven_repo {
        command.arg(gradle_path_property("impastoMavenRepo", repo_dir));
    }
    if options.trace {
        command.arg("-PimpastoTrace=true");
    }
    if options.verbose {
        command.arg("-PimpastoVerbose=true").arg("--info");
    }

    let output = toolchain::run_capture(command, "Build Android application", options.verbose)?;
    if output.status.success() {
        return Ok(());
    }
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    if is_plan_stale_output(&combined) {
        return Err(PlanStaleError {
            plan_id: plan_ref.plan_id.clone(),
            platform: TargetPlatform::Android,
            mode,
            flavor: app.flavor.clone(),
            expected_digest: plan_ref.plan_digest.clone(),
            actual_digest: String::new(),
            command: PlanStaleError::remediation_command(
                TargetPlatform::Android,
                mode,
                app.flavor.as_deref(),
            ),
        }
        .into());
    }
    let tail = combined
        .lines()
        .rev()
        .take(60)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect::<Vec<_>>()
        .join("\n");
    bail!(
        "Build Android application failed ({})\n{tail}",
        output.status
    )
}

fn is_plan_stale_output(text: &str) -> bool {
    text.contains("Configuration plan ") && text.contains(" is stale")
}

fn locate_gradle(project_dir: &Path) -> Result<PathBuf> {
    locate_gradle_in(
        project_dir,
        env::var_os("GRADLE_HOME").as_deref().map(Path::new),
        cfg!(windows),
    )
}

fn locate_gradle_in(
    project_dir: &Path,
    gradle_home: Option<&Path>,
    is_windows: bool,
) -> Result<PathBuf> {
    if let Some(home) = gradle_home {
        let candidates: &[&str] = if is_windows {
            &["bin/gradle.bat", "bin/gradle.cmd", "bin/gradle"]
        } else {
            &["bin/gradle"]
        };
        for rel in candidates {
            let executable = home.join(rel);
            if executable.is_file() {
                return Ok(executable);
            }
        }
        bail!(
            "Missing {} in GRADLE_HOME",
            home.join(candidates[0]).display()
        );
    }
    if is_windows {
        let bat = project_dir.join("gradlew.bat");
        if bat.is_file() {
            return Ok(bat);
        }
        let cmd = project_dir.join("gradlew.cmd");
        if cmd.is_file() {
            return Ok(cmd);
        }
        return Ok(bat);
    }
    Ok(project_dir.join("gradlew"))
}

fn resolve_sdk() -> Result<ResolvedSdk> {
    if let Some(existing) = sdk::locate_existing() {
        return Ok(existing);
    }
    Ok(ResolvedSdk {
        framework: toolchain::framework()?,
        tools: None,
        origin: SdkOrigin::Checkout,
    })
}

fn build_variant_name(_app: &App, mode_capital: &str) -> String {
    mode_capital.to_owned()
}

fn find_receipt_path(
    gradle_output: &Path,
    variant_name: &str,
    mode: &str,
    artifact: AndroidArtifactKind,
) -> Result<PathBuf> {
    let filename = match artifact {
        AndroidArtifactKind::Apk => "apk-receipt.json",
        AndroidArtifactKind::Appbundle => "bundle-receipt.json",
        AndroidArtifactKind::Aar => "aar-receipt.json",
    };
    let lower_variant = variant_name
        .chars()
        .enumerate()
        .map(|(i, ch)| if i == 0 { ch.to_ascii_lowercase() } else { ch })
        .collect::<String>();
    let candidates = [
        gradle_output
            .join("app/outputs/impasto")
            .join(&lower_variant)
            .join(filename),
        gradle_output
            .join("app/outputs/impasto")
            .join(mode)
            .join(filename),
    ];
    for candidate in candidates {
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    bail!(
        "Gradle did not write Android receipt {filename} under {}",
        gradle_output.join("app/outputs/impasto").display()
    )
}

fn find_maven_receipt_path(
    gradle_output: &Path,
    variant_name: &str,
    mode: &str,
) -> Result<PathBuf> {
    let lower_variant = variant_name
        .chars()
        .enumerate()
        .map(|(i, ch)| if i == 0 { ch.to_ascii_lowercase() } else { ch })
        .collect::<String>();
    let candidates = [
        gradle_output
            .join("app/outputs/impasto")
            .join(&lower_variant)
            .join("maven-receipt.json"),
        gradle_output
            .join("app/outputs/impasto")
            .join(mode)
            .join("maven-receipt.json"),
    ];
    for candidate in candidates {
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    bail!(
        "Gradle did not write Maven publish receipt maven-receipt.json under {}",
        gradle_output.join("app/outputs/impasto").display()
    )
}

fn load_and_validate_receipt(path: &Path, expected_plan_id: &str) -> Result<ArtifactReceipt> {
    let bytes = fs::read(path).with_context(|| format!("Read {}", path.display()))?;
    let receipt: ArtifactReceipt =
        serde_json::from_slice(&bytes).with_context(|| format!("Parse {}", path.display()))?;
    ensure!(
        receipt.schema_version == CONTRACT_SCHEMA_VERSION,
        "Unsupported Android receipt schemaVersion {} in {} (expected {CONTRACT_SCHEMA_VERSION})",
        receipt.schema_version,
        path.display()
    );
    ensure!(
        receipt.plan_id == expected_plan_id,
        "Android receipt planId {:?} in {} does not match expected {expected_plan_id:?}",
        receipt.plan_id,
        path.display()
    );
    Ok(receipt)
}

fn publish_primary_from_receipt(
    receipt: &ArtifactReceipt,
    role: &str,
    directory: &Path,
) -> Result<PathBuf> {
    let entry = receipt
        .outputs
        .iter()
        .find(|item| item.role == role)
        .with_context(|| format!("Android receipt is missing output with role {role:?}"))?;
    copy_atomic_to_dir(&entry.path, directory)
}

fn publish_aars_from_receipt(
    receipt: &ArtifactReceipt,
    profile: &str,
    directory: &Path,
) -> Result<PathBuf> {
    fs::create_dir_all(directory)?;
    let primary = receipt
        .outputs
        .iter()
        .find(|item| item.role == "aar")
        .context("Android AAR receipt is missing primary 'aar' output")?;
    let primary_dest = copy_atomic_to_dir(&primary.path, directory)?;

    let mut companions = BTreeSet::new();
    for item in receipt
        .outputs
        .iter()
        .filter(|item| item.role == "pluginAar")
    {
        let dest = copy_atomic_to_dir(&item.path, directory)?;
        if let Some(name) = dest.file_name().and_then(|n| n.to_str()) {
            companions.insert(name.to_owned());
        }
    }
    let suffix = format!("-{profile}.aar");
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if name_str.starts_with("plugin-")
            && name_str.ends_with(&suffix)
            && !companions.contains(name_str)
        {
            fs::remove_file(entry.path())?;
        }
    }
    Ok(primary_dest)
}

fn copy_atomic_to_dir(source: &Path, directory: &Path) -> Result<PathBuf> {
    fs::create_dir_all(directory)?;
    let file_name = source
        .file_name()
        .with_context(|| format!("Artifact path has no file name: {}", source.display()))?;
    let output = directory.join(file_name);
    let mut stage = tempfile::NamedTempFile::new_in(directory)?;
    std::io::copy(&mut fs::File::open(source)?, stage.as_file_mut())?;
    stage.persist(&output)?;
    Ok(output)
}

fn gradle_path_property(name: &str, path: &Path) -> OsString {
    let mut arg = OsString::from(format!("-P{name}="));
    arg.push(path);
    arg
}

fn script_mode_cli_value(mode: ScriptMode) -> &'static str {
    match mode {
        ScriptMode::Development => "development",
        ScriptMode::Debug => "debug",
        ScriptMode::Release => "release",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workflow::request::{ArtifactSpec, ProducedFile};

    #[test]
    fn locates_gradle_with_windows_bat_and_cmd_wrappers() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let project = dir.path().join("android");
        let gradle_home = dir.path().join("gradle-home");
        fs::create_dir_all(&project)?;
        fs::create_dir_all(gradle_home.join("bin"))?;

        assert_eq!(
            locate_gradle_in(&project, None, false)?,
            project.join("gradlew")
        );
        assert_eq!(
            locate_gradle_in(&project, None, true)?,
            project.join("gradlew.bat")
        );
        fs::write(project.join("gradlew.cmd"), "")?;
        assert_eq!(
            locate_gradle_in(&project, None, true)?,
            project.join("gradlew.cmd")
        );
        fs::write(gradle_home.join("bin/gradle.bat"), "")?;
        assert_eq!(
            locate_gradle_in(&project, Some(&gradle_home), true)?,
            gradle_home.join("bin/gradle.bat")
        );
        assert!(locate_gradle_in(&project, Some(&gradle_home), false).is_err());
        Ok(())
    }

    #[test]
    fn detects_plan_stale_error_from_gradle_output() {
        assert!(is_plan_stale_output(
            "Configuration plan android-debug-1234 is stale (expected digest aaa, got bbb)."
        ));
        assert!(!is_plan_stale_output(
            "Execution failed for task ':app:compileDebugKotlin'"
        ));
    }

    #[test]
    fn validates_and_publishes_receipt_outputs() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let src_apk = dir.path().join("app-debug.apk");
        fs::write(&src_apk, b"fake-apk")?;
        let receipt_path = dir.path().join("apk-receipt.json");
        let receipt = ArtifactReceipt {
            schema_version: CONTRACT_SCHEMA_VERSION,
            plan_id: "android-debug-abc".to_owned(),
            target: TargetPlatform::Android,
            artifact: ArtifactSpec::Android(AndroidArtifactKind::Apk),
            script_mode: ScriptMode::Debug,
            application_id: "dev.impasto.test".to_owned(),
            flavor: None,
            archs: vec!["arm64-v8a".to_owned()],
            signed: true,
            packaged_script: PathBuf::from("assets/app.js"),
            installed_contract: PathBuf::from("assets/plugins-manifest.json"),
            symbols_path: None,
            outputs: vec![ProducedFile {
                path: src_apk,
                role: "apk".to_owned(),
                sha256: "00".repeat(32),
                size_bytes: 8,
            }],
        };
        fs::write(&receipt_path, serde_json::to_vec_pretty(&receipt)?)?;
        let loaded = load_and_validate_receipt(&receipt_path, "android-debug-abc")?;
        assert!(load_and_validate_receipt(&receipt_path, "wrong-plan").is_err());
        let published =
            publish_primary_from_receipt(&loaded, "apk", &dir.path().join("published"))?;
        assert_eq!(fs::read(&published)?, b"fake-apk");
        Ok(())
    }
}
