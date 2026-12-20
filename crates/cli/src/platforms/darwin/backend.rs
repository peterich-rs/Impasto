//! Hidden `impasto xcode-backend <prepare|assemble|embed> <ios|macos>` command.

use std::collections::BTreeSet;
use std::env;
use std::ffi::OsString;
use std::fs;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, bail};

use super::cargo::write_linker_response_file;
use super::{DarwinPlatform, DarwinSdk};
use crate::workflow::assemble::{self, AssembleArgs};
use crate::workflow::plan::{BuildMode, write_json_atomic};

pub(crate) const OWNED_RESOURCES_FILE: &str = ".impasto-owned-resources.json";

/// Xcode build phase actions handled by `impasto xcode-backend`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum XcodeAction {
    Prepare,
    Assemble,
    Embed,
}

impl XcodeAction {
    pub(crate) fn parse(raw: &str) -> Result<Self> {
        match raw {
            "prepare" => Ok(Self::Prepare),
            "assemble" => Ok(Self::Assemble),
            "embed" => Ok(Self::Embed),
            _ => {
                bail!("Unknown xcode-backend action {raw:?}; expected prepare, assemble, or embed")
            }
        }
    }
}

/// Environment snapshot passed by Xcode into Run Script build phases.
#[derive(Clone, Debug)]
pub(crate) struct XcodeBuildContext {
    pub(crate) action: String,
    pub(crate) configuration: String,
    pub(crate) sdk: DarwinSdk,
    pub(crate) archs: Vec<String>,
    pub(crate) min_os: String,
    pub(crate) app_root: PathBuf,
    pub(crate) flavor: Option<String>,
    pub(crate) plan_view: PathBuf,
    pub(crate) build_out: PathBuf,
    pub(crate) resources_dir: PathBuf,
    pub(crate) target_resources_dir: Option<PathBuf>,
    pub(crate) toolchain_path: Option<String>,
    pub(crate) script_mode: Option<String>,
    pub(crate) trace: bool,
    pub(crate) verbose: bool,
}

impl XcodeBuildContext {
    pub(crate) fn from_env(platform: DarwinPlatform) -> Result<Self> {
        let action = env::var("ACTION").unwrap_or_else(|_| "build".to_owned());
        let configuration = env::var("CONFIGURATION").unwrap_or_else(|_| "Release".to_owned());
        let sdk_raw = env::var("PLATFORM_NAME")
            .ok()
            .filter(|value| !value.is_empty())
            .or_else(|| env::var("SDK_NAME").ok().filter(|value| !value.is_empty()))
            .unwrap_or_else(|| platform.default_sdk().as_str().to_owned());
        let sdk = DarwinSdk::parse(&sdk_raw)?;
        let archs = env::var("ARCHS")
            .unwrap_or_default()
            .split_whitespace()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let archs = if archs.is_empty() {
            match platform {
                DarwinPlatform::Ios => vec!["arm64".to_owned()],
                DarwinPlatform::Macos => vec![super::host_macos_arch()?.to_owned()],
            }
        } else {
            archs
        };
        let min_os = env::var(platform.deployment_target_env())
            .ok()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| platform.min_os_default().to_owned());
        let app_root = env::var_os("IMPASTO_APP_ROOT")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                env::var_os("SRCROOT")
                    .filter(|value| !value.is_empty())
                    .and_then(|srcroot| PathBuf::from(srcroot).parent().map(Path::to_path_buf))
            })
            .context("IMPASTO_APP_ROOT is unset; run `impasto sync` before building in Xcode")?;

        let flavor_raw = env::var("IMPASTO_FLAVOR")
            .ok()
            .filter(|value| !value.is_empty());
        let flavor = flavor_raw.filter(|value| value != "default");
        let flavor_slug = flavor.as_deref().unwrap_or("default");

        let mode = build_mode_for_configuration(&configuration);
        let plan_view = env::var_os("IMPASTO_PLAN_VIEW")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                crate::workflow::plan::view_pointer_path(
                    &app_root.join(".impasto"),
                    platform.target_platform(),
                    flavor.as_deref(),
                    mode,
                )
            });

        let build_out = env::var_os("IMPASTO_BUILD_OUT")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                app_root
                    .join("build/darwin")
                    .join(platform.as_str())
                    .join(flavor_slug)
                    .join(format!("{configuration}-{}", sdk.as_str()))
            });
        let resources_dir = env::var_os("IMPASTO_RESOURCES")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| build_out.join("resources"));

        let target_resources_dir = match (
            env::var_os("TARGET_BUILD_DIR").filter(|value| !value.is_empty()),
            env::var_os("UNLOCALIZED_RESOURCES_FOLDER_PATH").filter(|value| !value.is_empty()),
        ) {
            (Some(target_dir), Some(rel)) => Some(PathBuf::from(target_dir).join(rel)),
            _ => None,
        };

        let toolchain_path = env::var("IMPASTO_TOOLCHAIN_PATH")
            .ok()
            .filter(|value| !value.is_empty());
        let script_mode = env::var("IMPASTO_SCRIPT_MODE")
            .ok()
            .filter(|value| !value.is_empty());
        let trace = env::var("IMPASTO_TRACE").is_ok_and(|value| value == "1" || value == "true");
        let verbose =
            env::var("IMPASTO_VERBOSE").is_ok_and(|value| value == "1" || value == "true");

        Ok(Self {
            action,
            configuration,
            sdk,
            archs,
            min_os,
            app_root,
            flavor,
            plan_view,
            build_out,
            resources_dir,
            target_resources_dir,
            toolchain_path,
            script_mode,
            trace,
            verbose,
        })
    }
}

/// Entry point invoked from `Command::XcodeBackend`.
///
/// Formats errors with Xcode's `error: ` prefix on stderr so Xcode surfaces failures clearly.
pub(crate) fn run(action_raw: &str, platform_raw: &str) -> Result<()> {
    let result = run_inner(action_raw, platform_raw);
    if let Err(ref error) = result {
        eprintln!("error: {error:#}");
    }
    result
}

fn run_inner(action_raw: &str, platform_raw: &str) -> Result<()> {
    let action = XcodeAction::parse(action_raw)?;
    let platform = DarwinPlatform::parse(platform_raw)?;
    let ctx = XcodeBuildContext::from_env(platform)?;

    match action {
        XcodeAction::Prepare | XcodeAction::Assemble => run_assemble(platform, &ctx),
        XcodeAction::Embed => run_embed(&ctx),
    }
}

/// Combine `toolchain_path` in front of the current `PATH` for child tool invocations.
pub(crate) fn combined_toolchain_path(toolchain_path: Option<&str>) -> Option<OsString> {
    let prefix = toolchain_path?.trim();
    if prefix.is_empty() {
        return None;
    }
    let current = env::var_os("PATH").unwrap_or_default();
    let sep = if cfg!(windows) { ";" } else { ":" };
    let mut combined = OsString::from(prefix);
    if !current.is_empty() {
        combined.push(sep);
        combined.push(current);
    }
    Some(combined)
}

fn run_assemble(platform: DarwinPlatform, ctx: &XcodeBuildContext) -> Result<()> {
    if ctx.action == "clean" {
        return Ok(());
    }
    if !ctx.app_root.is_dir() {
        bail!(
            "IMPASTO_APP_ROOT ({}) does not exist; run `impasto sync` first.",
            ctx.app_root.display()
        );
    }
    if ctx.verbose
        && let Some(path) = &ctx.toolchain_path
    {
        eprintln!("impasto: xcode-backend toolchain PATH prefix: {path}");
    }
    let mode = build_mode_for_configuration(&ctx.configuration);
    if ctx.action == "install" && mode == BuildMode::Debug {
        eprintln!(
            "warning: Archiving a Debug build of Impasto. Switch the scheme's Archive Build Configuration to Release."
        );
    }
    if !ctx.plan_view.exists() {
        let flavor_flag = ctx
            .flavor
            .as_deref()
            .map_or_else(String::new, |name| format!(" --flavor {name}"));
        let release_flag = if mode == BuildMode::Release {
            " --release"
        } else {
            ""
        };
        bail!(
            "Missing Impasto plan view at {}. Run `impasto sync --platform {}{release_flag}{flavor_flag}` first.",
            ctx.plan_view.display(),
            platform.as_str()
        );
    }

    fs::create_dir_all(&ctx.build_out)?;
    let inputs_file = ctx.build_out.join("inputs.xcfilelist");
    let outputs_file = ctx.build_out.join("outputs.xcfilelist");

    let outputs = assemble::run_cli(AssembleArgs {
        plan: ctx.plan_view.clone(),
        platform: platform.as_str().to_owned(),
        mode: mode.as_str().to_owned(),
        script_mode: ctx.script_mode.clone(),
        variant: None,
        flavor: ctx.flavor.clone(),
        abis: Vec::new(),
        darwin_sdk: Some(ctx.sdk.as_str().to_owned()),
        archs: ctx.archs.clone(),
        min_os: Some(ctx.min_os.clone()),
        android_sdk: None,
        android_ndk: None,
        output: ctx.build_out.clone(),
        depfile: Some(ctx.build_out.join("impasto.d")),
        inputs_file: Some(inputs_file),
        outputs_file: Some(outputs_file),
        perf_json: None,
        defines: Vec::new(),
        trace: ctx.trace,
        verbose: ctx.verbose,
        skip_native: false,
    })?;

    // Ensure `libimpasto_app.a` and `linker.rsp` exist directly inside `build_out`
    // where `OTHER_LDFLAGS` in the sync-time xcconfig expects them.
    let link_lib = ctx.build_out.join("link/libimpasto_app.a");
    let dst_lib = ctx.build_out.join("libimpasto_app.a");
    if link_lib.is_file() && link_lib != dst_lib {
        fs::copy(&link_lib, &dst_lib).with_context(|| {
            format!(
                "Copy static library {} to {}",
                link_lib.display(),
                dst_lib.display()
            )
        })?;
    }
    let link_rsp = ctx.build_out.join("link/linker.rsp");
    let dst_rsp = ctx.build_out.join("linker.rsp");
    if link_rsp.is_file() && link_rsp != dst_rsp {
        fs::copy(&link_rsp, &dst_rsp).with_context(|| {
            format!(
                "Copy linker response file {} to {}",
                link_rsp.display(),
                dst_rsp.display()
            )
        })?;
    } else if !dst_rsp.is_file() {
        write_linker_response_file(&dst_rsp, &outputs.linker_flags)?;
    }

    stage_branding_resources(&ctx.build_out.join("branding"), &ctx.resources_dir)?;
    write_owned_resources_manifest(&ctx.resources_dir)?;
    Ok(())
}

fn run_embed(ctx: &XcodeBuildContext) -> Result<()> {
    if ctx.action == "clean" {
        return Ok(());
    }
    if !ctx.app_root.is_dir() {
        bail!(
            "IMPASTO_APP_ROOT ({}) does not exist; run `impasto sync` first.",
            ctx.app_root.display()
        );
    }
    if ctx.verbose
        && let Some(path) = &ctx.toolchain_path
    {
        eprintln!("impasto: xcode-backend toolchain PATH prefix: {path}");
    }
    let dest_dir = ctx
        .target_resources_dir
        .as_deref()
        .context("TARGET_BUILD_DIR and UNLOCALIZED_RESOURCES_FOLDER_PATH must be set for embed")?;
    if !ctx.resources_dir.is_dir() {
        bail!(
            "IMPASTO_RESOURCES is unset or not a directory ({}). Run the Impasto Assemble phase first.",
            ctx.resources_dir.display()
        );
    }
    embed_resources(&ctx.resources_dir, dest_dir)
}

/// Copy compiled branding assets staged in `branding_dir` into `resources_dir`.
pub(crate) fn stage_branding_resources(branding_dir: &Path, resources_dir: &Path) -> Result<()> {
    if !branding_dir.is_dir() {
        return Ok(());
    }
    fs::create_dir_all(resources_dir)?;
    crate::workflow::build::copy_tree(branding_dir, resources_dir, &[])
}

/// Record all relative file paths staged under `resources_dir` into `.impasto-owned-resources.json`.
pub(crate) fn write_owned_resources_manifest(resources_dir: &Path) -> Result<Vec<String>> {
    let mut files = Vec::new();
    collect_relative_files(resources_dir, resources_dir, &mut files)?;
    files.sort();
    write_json_atomic(&resources_dir.join(OWNED_RESOURCES_FILE), &files)?;
    Ok(files)
}

/// Embed Impasto-owned resources from `source_dir` into `dest_dir`:
/// - removes ONLY files recorded as owned by the previous Impasto embed;
/// - fails loudly with both paths if a new Impasto file would overwrite a non-owned file;
/// - copies all owned files and updates `dest_dir/.impasto-owned-resources.json`.
pub(crate) fn embed_resources(source_dir: &Path, dest_dir: &Path) -> Result<()> {
    fs::create_dir_all(dest_dir)?;
    let manifest_path = source_dir.join(OWNED_RESOURCES_FILE);
    let owned: Vec<String> = if manifest_path.is_file() {
        let bytes = fs::read(&manifest_path)
            .with_context(|| format!("Read {}", manifest_path.display()))?;
        serde_json::from_slice(&bytes)
            .with_context(|| format!("Parse {}", manifest_path.display()))?
    } else {
        let mut files = Vec::new();
        collect_relative_files(source_dir, source_dir, &mut files)?;
        files.sort();
        files
    };

    for rel in &owned {
        validate_relative_owned_path(rel)?;
    }

    let prev_marker = dest_dir.join(OWNED_RESOURCES_FILE);
    let previously_owned: BTreeSet<String> = if prev_marker.is_file() {
        let bytes =
            fs::read(&prev_marker).with_context(|| format!("Read {}", prev_marker.display()))?;
        serde_json::from_slice::<Vec<String>>(&bytes)
            .with_context(|| format!("Parse {}", prev_marker.display()))?
            .into_iter()
            .collect()
    } else {
        BTreeSet::new()
    };
    for rel in &previously_owned {
        validate_relative_owned_path(rel)?;
    }

    // Check collisions BEFORE removing or copying anything so failures leave dest intact.
    for rel in &owned {
        let src = source_dir.join(rel);
        let dst = dest_dir.join(rel);
        if !previously_owned.contains(rel) && fs::symlink_metadata(&dst).is_ok() {
            bail!(
                "Impasto resource collision: {} would overwrite user-owned file {}",
                src.display(),
                dst.display()
            );
        }
        // Also guard against an existing non-directory blocking a required parent directory.
        let mut parent = dst.parent();
        while let Some(dir) = parent {
            if dir == dest_dir {
                break;
            }
            if let Ok(meta) = fs::symlink_metadata(dir)
                && !meta.file_type().is_dir()
            {
                bail!(
                    "Impasto resource collision: {} requires directory, blocked by user-owned file {}",
                    src.display(),
                    dir.display()
                );
            }
            parent = dir.parent();
        }
    }

    let new_set: BTreeSet<&str> = owned.iter().map(String::as_str).collect();
    for old_rel in &previously_owned {
        let old_path = dest_dir.join(old_rel);
        if let Ok(meta) = fs::symlink_metadata(&old_path) {
            if meta.file_type().is_dir() && !meta.file_type().is_symlink() {
                fs::remove_dir_all(&old_path)?;
            } else {
                fs::remove_file(&old_path)?;
            }
        }
        if !new_set.contains(old_rel.as_str()) {
            prune_empty_parents(old_path.parent(), dest_dir);
        }
    }

    for rel in &owned {
        let src = source_dir.join(rel);
        let dst = dest_dir.join(rel);
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(&src, &dst)
            .with_context(|| format!("Copy resource {} to {}", src.display(), dst.display()))?;
    }

    write_json_atomic(&prev_marker, &owned)
}

fn collect_relative_files(root: &Path, dir: &Path, out: &mut Vec<String>) -> Result<()> {
    for entry in fs::read_dir(dir).with_context(|| format!("Read {}", dir.display()))? {
        let entry = entry?;
        let name = entry.file_name();
        if name == OWNED_RESOURCES_FILE || name == ".impasto-brand-files" {
            continue;
        }
        let path = entry.path();
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            collect_relative_files(root, &path, out)?;
        } else {
            let rel = path.strip_prefix(root).with_context(|| {
                format!("Strip prefix {} from {}", root.display(), path.display())
            })?;
            let normalized = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            out.push(normalized);
        }
    }
    Ok(())
}

fn validate_relative_owned_path(rel: &str) -> Result<()> {
    let path = Path::new(rel);
    if rel.is_empty()
        || path
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        bail!("Invalid path in {OWNED_RESOURCES_FILE}: {rel:?}");
    }
    Ok(())
}

fn prune_empty_parents(mut current: Option<&Path>, stop_at: &Path) {
    while let Some(dir) = current {
        if dir == stop_at {
            break;
        }
        if fs::read_dir(dir).is_ok_and(|mut entries| entries.next().is_none()) {
            let _ = fs::remove_dir(dir);
            current = dir.parent();
        } else {
            break;
        }
    }
}

fn build_mode_for_configuration(configuration: &str) -> BuildMode {
    if configuration.eq_ignore_ascii_case("debug") {
        BuildMode::Debug
    } else {
        BuildMode::Release
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embed_cleans_only_owned_files_and_fails_on_user_collision() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let src = dir.path().join("resources");
        let dst = dir.path().join("App.app");
        fs::create_dir_all(src.join("assets"))?;
        fs::create_dir_all(&dst)?;

        // Seed a user-owned file in the app bundle.
        fs::write(dst.join("UserAsset.txt"), "keep-me")?;

        // First embed stages app.js + assets/logo.png.
        fs::write(src.join("app.js"), "v1")?;
        fs::write(src.join("assets/logo.png"), "logo-v1")?;
        write_owned_resources_manifest(&src)?;
        embed_resources(&src, &dst)?;

        assert_eq!(fs::read_to_string(dst.join("app.js"))?, "v1");
        assert_eq!(fs::read_to_string(dst.join("assets/logo.png"))?, "logo-v1");
        assert_eq!(fs::read_to_string(dst.join("UserAsset.txt"))?, "keep-me");

        // Second embed replaces app.js with app.bin and removes old owned app.js, keeping UserAsset.txt.
        fs::remove_file(src.join("app.js"))?;
        fs::remove_file(src.join("assets/logo.png"))?;
        fs::write(src.join("app.bin"), "v2")?;
        write_owned_resources_manifest(&src)?;
        embed_resources(&src, &dst)?;

        assert!(!dst.join("app.js").exists());
        assert!(!dst.join("assets/logo.png").exists());
        assert!(!dst.join("assets").exists());
        assert_eq!(fs::read_to_string(dst.join("app.bin"))?, "v2");
        assert_eq!(fs::read_to_string(dst.join("UserAsset.txt"))?, "keep-me");

        // Introducing a resource with the same path as UserAsset.txt fails loudly with both paths.
        fs::write(src.join("UserAsset.txt"), "impasto-overwrite")?;
        write_owned_resources_manifest(&src)?;
        let err = embed_resources(&src, &dst)
            .expect_err("expected collision error")
            .to_string();
        assert!(err.contains("Impasto resource collision"), "got: {err}");
        assert!(
            err.contains(&src.join("UserAsset.txt").display().to_string()),
            "missing source path in: {err}"
        );
        assert!(
            err.contains(&dst.join("UserAsset.txt").display().to_string()),
            "missing destination path in: {err}"
        );
        assert_eq!(fs::read_to_string(dst.join("UserAsset.txt"))?, "keep-me");
        Ok(())
    }

    #[test]
    fn stage_branding_resources_merges_and_tracks_branding_assets() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let branding = dir.path().join("branding");
        let resources = dir.path().join("resources");
        let bundle = dir.path().join("App.app");
        fs::create_dir_all(&branding)?;
        fs::create_dir_all(&resources)?;
        fs::create_dir_all(&bundle)?;

        fs::write(branding.join("ImpastoBrand.icns"), "icns-bytes")?;
        fs::write(branding.join(".impasto-brand-files"), "ImpastoBrand.icns\n")?;
        fs::write(resources.join("app.bin"), "script-bytes")?;

        stage_branding_resources(&branding, &resources)?;
        write_owned_resources_manifest(&resources)?;
        embed_resources(&resources, &bundle)?;

        assert_eq!(fs::read_to_string(bundle.join("app.bin"))?, "script-bytes");
        assert_eq!(
            fs::read_to_string(bundle.join("ImpastoBrand.icns"))?,
            "icns-bytes"
        );
        assert!(!bundle.join(".impasto-brand-files").exists());
        Ok(())
    }
}
