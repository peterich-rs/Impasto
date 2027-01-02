//! Invokes `ohpm` and `hvigorw` to assemble HarmonyOS NEXT HAP, APP, and HAR artifacts.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail, ensure};

use crate::project::app::App;
use crate::project::toolchain;
use crate::workflow::build::{BuildOptions, PlatformArtifact};

use super::cargo::{OhosCargoSpec, compile_ohos_napi_libs, locate_ohos_sdk};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OhosArtifactKind {
    Hap,
    App,
    Har,
}

impl OhosArtifactKind {
    pub(crate) fn hvigor_task(self) -> &'static str {
        match self {
            Self::Hap => "assembleHap",
            Self::App => "assembleApp",
            Self::Har => "assembleHar",
        }
    }

    pub(crate) fn mode(self) -> &'static str {
        match self {
            Self::Hap | Self::Har => "module",
            Self::App => "project",
        }
    }

    pub(crate) fn extension(self) -> &'static str {
        match self {
            Self::Hap => "hap",
            Self::App => "app",
            Self::Har => "har",
        }
    }
}

/// Locate the DevEco Studio or Command Line Tools root containing `hvigor` and `ohpm`.
pub fn locate_hvigorw() -> Option<PathBuf> {
    if let Some(raw) = env::var_os("HVIGORW_PATH").filter(|v| !v.is_empty()) {
        let p = PathBuf::from(raw);
        if p.is_file() {
            return Some(p);
        }
    }
    let candidates = if cfg!(target_os = "macos") {
        vec![PathBuf::from(
            "/Applications/DevEco-Studio.app/Contents/tools/hvigor/bin/hvigorw",
        )]
    } else {
        vec![]
    };
    candidates
        .into_iter()
        .find(|p| p.is_file())
        .or_else(|| which_in_path_candidates(tool_candidates("hvigorw", cfg!(windows))))
}

pub fn locate_ohpm() -> Option<PathBuf> {
    if let Some(raw) = env::var_os("OHPM_PATH").filter(|v| !v.is_empty()) {
        let p = PathBuf::from(raw);
        if p.is_file() {
            return Some(p);
        }
    }
    let candidates = if cfg!(target_os = "macos") {
        vec![PathBuf::from(
            "/Applications/DevEco-Studio.app/Contents/tools/ohpm/bin/ohpm",
        )]
    } else {
        vec![]
    };
    candidates
        .into_iter()
        .find(|p| p.is_file())
        .or_else(|| which_in_path_candidates(tool_candidates("ohpm", cfg!(windows))))
}

fn tool_candidates(name: &str, is_windows: bool) -> &'static [&'static str] {
    match (name, is_windows) {
        ("hvigorw", true) => &["hvigorw.bat", "hvigorw.cmd", "hvigorw"],
        ("hvigorw", false) => &["hvigorw"],
        ("ohpm", true) => &["ohpm.bat", "ohpm.cmd", "ohpm"],
        ("ohpm", false) => &["ohpm"],
        _ => &[],
    }
}

fn deveco_node_bin() -> Option<PathBuf> {
    if cfg!(target_os = "macos") {
        let node_bin = PathBuf::from("/Applications/DevEco-Studio.app/Contents/tools/node/bin");
        if node_bin.is_dir() {
            return Some(node_bin);
        }
    }
    None
}

fn deveco_sdk_home() -> Option<PathBuf> {
    if let Some(raw) = env::var_os("DEVECO_SDK_HOME").filter(|v| !v.is_empty()) {
        let p = PathBuf::from(raw);
        if p.is_dir() {
            return Some(p);
        }
    }
    if cfg!(target_os = "macos") {
        let p = PathBuf::from("/Applications/DevEco-Studio.app/Contents/sdk");
        if p.is_dir() {
            return Some(p);
        }
    }
    locate_ohos_sdk(None)
        .ok()
        .and_then(|sdk| sdk.parent()?.parent().map(Path::to_path_buf))
}

fn augmented_path() -> std::ffi::OsString {
    let mut dirs = Vec::new();
    if let Some(node) = deveco_node_bin() {
        dirs.push(node);
    }
    if let Some(ohpm) = locate_ohpm().and_then(|p| p.parent().map(Path::to_path_buf)) {
        dirs.push(ohpm);
    }
    if let Some(hvigor) = locate_hvigorw().and_then(|p| p.parent().map(Path::to_path_buf)) {
        dirs.push(hvigor);
    }
    if let Some(existing) = env::var_os("PATH") {
        dirs.extend(env::split_paths(&existing));
    }
    env::join_paths(dirs).unwrap_or_default()
}

fn which_in_path_candidates(names: &[&str]) -> Option<PathBuf> {
    let path = env::var_os("PATH")?;
    which_in_paths(&path, names)
}

fn which_in_paths(path: &std::ffi::OsStr, names: &[&str]) -> Option<PathBuf> {
    for dir in env::split_paths(path) {
        for name in names {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Build an OHOS HAP, APP, or HAR for `app`.
pub(crate) fn build(
    app: &App,
    options: &BuildOptions,
    kind: OhosArtifactKind,
) -> Result<PlatformArtifact> {
    app.require("ohos")?;
    let ohos_dir = app.root.join("ohos");
    ensure!(
        ohos_dir.is_dir(),
        "Missing HarmonyOS project at {}. Run `impasto sync --platform ohos` first.",
        ohos_dir.display()
    );
    let framework = toolchain::framework()?;
    let native = crate::plugins::prepare(app, "ohos", options.verbose)?;
    let abis = if app.ohos.abis.is_empty() {
        vec!["arm64-v8a".to_owned()]
    } else {
        app.ohos.abis.clone()
    };

    // 1. Bundle JavaScript (debug: app.js; release: IQJS bytecode app.bin, cleaning stale counterpart)
    let entry_rawfile = ohos_dir.join("entry/src/main/resources/rawfile");
    fs::create_dir_all(&entry_rawfile)?;
    let manifest = native.linker_manifest();
    let bundle_options = javascript::bundler::BundleOptions {
        root: app.root.clone(),
        assets_dir: Some(app.assets().to_path_buf()),
        entry: app.entry_for(Some("ohos")),
        framework: framework.clone(),
        release: !options.debug,
        split: false,
        hot: options.hot.is_some(),
        plugins: Some(manifest.clone()),
        defines: app.defines(&options.defines),
        declared_packages: app.enforce_dependencies.then(|| app.dependencies.clone()),
        ..Default::default()
    };
    let linked = javascript::bundler::bundle(bundle_options)?;
    let contract = native.snapshot_for(&linked)?;
    let exports = crate::workflow::build::owned_exports(manifest);
    let packaged_script = crate::workflow::build::write_bundle(
        options,
        Some("ohos"),
        &entry_rawfile,
        exports,
        linked,
        None,
    )?;
    if app.assets().is_dir() {
        crate::workflow::build::copy_tree(app.assets(), &entry_rawfile.join("images"), &[])?;
    }

    // 2. Compile libimpasto.so (+ libc++_shared.so) into entry/libs/<abi>/
    let cargo_workspace = app.generated_dir().join("cargo");
    let exports_json = cargo_workspace.join("registry-ohos/exports.json");
    let cargo_spec = OhosCargoSpec {
        manifest_path: cargo_workspace.join("Cargo.toml"),
        package_name: "impasto-app-ohos".to_owned(),
        target_dir: app.shared_generated_dir().join("target"),
        framework_root: framework,
        release: !options.debug,
        abis,
        sdk_dir: None,
        exports_json_path: exports_json,
        native_exports_env: String::new(),
        verbose: options.verbose,
    };
    let libs_out = ohos_dir.join("entry/libs");
    compile_ohos_napi_libs(&cargo_spec, &libs_out)?;

    // 3. Install ArkTS packages with ohpm and assemble with hvigorw
    let ohpm = locate_ohpm()
        .context("ohpm not found. Install DevEco Studio or add ohpm to PATH / OHPM_PATH.")?;
    let hvigorw = locate_hvigorw().context(
        "hvigorw not found. Install DevEco Studio or add hvigorw to PATH / HVIGORW_PATH.",
    )?;
    let path_env = augmented_path();
    let sdk_home = deveco_sdk_home();

    let mut install = Command::new(&ohpm);
    install
        .current_dir(&ohos_dir)
        .arg("install")
        .env("PATH", &path_env);
    if let Some(sdk) = &sdk_home {
        install.env("DEVECO_SDK_HOME", sdk);
    }
    toolchain::run_verbose(install, "Install OHOS packages (ohpm)", options.verbose)?;

    let build_mode = if options.debug { "debug" } else { "release" };
    let mut hvigor = Command::new(&hvigorw);
    hvigor
        .current_dir(&ohos_dir)
        .args([
            kind.hvigor_task(),
            "--mode",
            kind.mode(),
            "-p",
            "product=default",
            "-p",
            &format!("buildMode={build_mode}"),
            "--no-daemon",
        ])
        .env("PATH", &path_env);
    if let Some(sdk) = &sdk_home {
        hvigor.env("DEVECO_SDK_HOME", sdk);
    }
    toolchain::run_verbose(
        hvigor,
        &format!("Assemble OHOS {} ({build_mode})", kind.extension()),
        options.verbose,
    )?;

    let artifact = find_output_artifact(&ohos_dir, kind)?;
    Ok(PlatformArtifact {
        path: artifact,
        plugin_manifest: Some(contract),
        script_mode: options.script_mode,
        packaged_script: Some(packaged_script),
    })
}

fn find_output_artifact(ohos_dir: &Path, kind: OhosArtifactKind) -> Result<PathBuf> {
    let search_root = match kind {
        OhosArtifactKind::Hap | OhosArtifactKind::Har => {
            ohos_dir.join("entry/build/default/outputs/default")
        }
        OhosArtifactKind::App => ohos_dir.join("build/outputs/default"),
    };
    let ext = kind.extension();
    let mut candidates = Vec::new();
    if let Ok(entries) = fs::read_dir(&search_root) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|s| s.to_str()) == Some(ext) {
                candidates.push(path);
            }
        }
    }
    // Prefer signed artifacts over unsigned artifacts.
    candidates.sort_by_key(|p| {
        let name = p.file_name().and_then(|s| s.to_str()).unwrap_or_default();
        if name.contains("signed") && !name.contains("unsigned") {
            0
        } else {
            1
        }
    });
    if let Some(found) = candidates.into_iter().next() {
        return Ok(found);
    }
    bail!(
        "hvigorw succeeded but no .{ext} artifact was found under {}",
        search_root.display()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locates_windows_bat_and_cmd_wrappers_for_hvigorw_and_ohpm() -> Result<()> {
        let dir = tempfile::tempdir()?;
        fs::write(dir.path().join("hvigorw.bat"), "")?;
        fs::write(dir.path().join("ohpm.cmd"), "")?;
        let path_env = env::join_paths([dir.path()])?;
        assert_eq!(
            which_in_paths(&path_env, tool_candidates("hvigorw", true)),
            Some(dir.path().join("hvigorw.bat"))
        );
        assert_eq!(
            which_in_paths(&path_env, tool_candidates("ohpm", true)),
            Some(dir.path().join("ohpm.cmd"))
        );
        assert_eq!(
            which_in_paths(&path_env, tool_candidates("hvigorw", false)),
            None
        );
        assert_eq!(
            which_in_paths(&path_env, tool_candidates("ohpm", false)),
            None
        );
        Ok(())
    }
}
