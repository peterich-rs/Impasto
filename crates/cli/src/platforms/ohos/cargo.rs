//! Unified Cargo cross-compiler for HarmonyOS NEXT (`ohos`) `libimpasto.so` N-API libraries.

use std::collections::BTreeSet;
use std::env;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail, ensure};

use crate::project::locks::CargoArtifactGuard;
use crate::project::toolchain;
use crate::workflow::plan::sha256_hex;
use crate::workflow::request::ProducedFile;

/// Explicit inputs required to compile OHOS `libimpasto.so` artifacts with Cargo.
#[derive(Clone, Debug)]
pub struct OhosCargoSpec {
    pub manifest_path: PathBuf,
    pub package_name: String,
    pub target_dir: PathBuf,
    pub framework_root: PathBuf,
    pub release: bool,
    pub abis: Vec<String>,
    pub sdk_dir: Option<PathBuf>,
    pub exports_json_path: PathBuf,
    pub native_exports_env: String,
    pub verbose: bool,
}

/// Map an OHOS ABI name to its Rust target triple and LLVM sysroot lib triple.
pub fn rust_target_for_abi(abi: &str) -> Result<(&'static str, &'static str)> {
    match abi {
        "arm64-v8a" => Ok(("aarch64-unknown-linux-ohos", "aarch64-linux-ohos")),
        "x86_64" => Ok(("x86_64-unknown-linux-ohos", "x86_64-linux-ohos")),
        other => bail!("Unsupported OHOS ABI {other:?}; expected arm64-v8a or x86_64"),
    }
}

/// Discover the OpenHarmony / DevEco Studio SDK root containing `native/llvm/bin`.
pub fn locate_ohos_sdk(explicit: Option<&Path>) -> Result<PathBuf> {
    if let Some(dir) = explicit {
        if let Some(found) = normalize_ohos_sdk_root(dir) {
            return Ok(found);
        }
        bail!(
            "OHOS SDK override directory does not contain native/llvm/bin: {}",
            dir.display()
        );
    }
    for var in ["OHOS_NDK_HOME", "OHOS_SDK_HOME", "DEVECO_SDK_HOME"] {
        if let Some(raw) = env::var_os(var).filter(|v| !v.is_empty())
            && let Some(found) = normalize_ohos_sdk_root(Path::new(&raw))
        {
            return Ok(found);
        }
    }
    let mut candidates = Vec::new();
    if cfg!(target_os = "macos") {
        candidates.push(PathBuf::from(
            "/Applications/DevEco-Studio.app/Contents/sdk/default/openharmony",
        ));
        if let Some(home) = env::var_os("HOME") {
            let home = PathBuf::from(home);
            candidates.push(home.join("Library/OpenHarmony/Sdk/6.1.1-LTS"));
            candidates.push(home.join("Library/OpenHarmony/Sdk/5.0.0-Release"));
            candidates.push(home.join("Library/Huawei/Sdk/openharmony"));
        }
    } else if let Some(home) = env::var_os("HOME") {
        let home = PathBuf::from(home);
        candidates.push(home.join("OpenHarmony/Sdk/default/openharmony"));
        candidates.push(home.join("command-line-tools/sdk/default/openharmony"));
    }
    for candidate in candidates {
        if let Some(found) = normalize_ohos_sdk_root(&candidate) {
            return Ok(found);
        }
    }
    bail!(
        "HarmonyOS / OpenHarmony SDK not found. Install DevEco Studio or set OHOS_NDK_HOME / DEVECO_SDK_HOME."
    )
}

fn normalize_ohos_sdk_root(path: &Path) -> Option<PathBuf> {
    if path.join("native/llvm/bin").is_dir() {
        return Some(path.to_path_buf());
    }
    if path.join("llvm/bin").is_dir()
        && let Some(parent) = path.parent()
    {
        return Some(parent.to_path_buf());
    }
    for suffix in ["default/openharmony", "openharmony"] {
        let candidate = path.join(suffix);
        if candidate.join("native/llvm/bin").is_dir() {
            return Some(candidate);
        }
    }
    None
}

/// Compile `libimpasto.so` and copy `libc++_shared.so` into `libs_out/<abi>/`.
pub fn compile_ohos_napi_libs(spec: &OhosCargoSpec, libs_out: &Path) -> Result<Vec<ProducedFile>> {
    ensure!(
        !spec.abis.is_empty(),
        "At least one OHOS ABI is required to compile N-API libraries"
    );
    let sdk = locate_ohos_sdk(spec.sdk_dir.as_deref())?;
    let llvm_bin = sdk.join("native/llvm/bin");
    let sysroot = sdk.join("native/sysroot");
    ensure!(
        sysroot.is_dir(),
        "OHOS NDK sysroot is missing under {}",
        sysroot.display()
    );
    let workspace_root = spec
        .manifest_path
        .parent()
        .context("Cargo manifest path has no parent directory")?;

    let mut targets = Vec::with_capacity(spec.abis.len());
    let mut active_abis = BTreeSet::new();
    for abi in &spec.abis {
        let (target, llvm_triple) = rust_target_for_abi(abi)?;
        if active_abis.insert(abi.clone()) {
            targets.push((abi.clone(), target, llvm_triple));
        }
    }

    fs::create_dir_all(&spec.target_dir)?;
    fs::create_dir_all(libs_out)?;

    let _guard = CargoArtifactGuard::acquire(&spec.target_dir)?;
    let profile = if spec.release { "release" } else { "debug" };
    let mut produced = Vec::new();

    for (abi, target, llvm_triple) in targets {
        let command = build_cargo_command(spec, workspace_root, &sdk, &llvm_bin, &sysroot, target)?;
        toolchain::run_verbose(
            command,
            &format!("Compile OHOS Rust library ({abi}, {profile})"),
            spec.verbose,
        )?;
        let built = spec
            .target_dir
            .join(target)
            .join(profile)
            .join("libimpasto.so");
        ensure!(
            built.is_file(),
            "Cargo did not produce expected OHOS library at {}",
            built.display()
        );
        let abi_dir = libs_out.join(&abi);
        fs::create_dir_all(&abi_dir)?;
        let dst = abi_dir.join("libimpasto.so");
        let bytes = fs::read(&built).with_context(|| format!("Read {}", built.display()))?;
        let sha256 = sha256_hex(&bytes);
        let size_bytes = bytes.len() as u64;
        write_atomic(&dst, &bytes)?;
        produced.push(ProducedFile {
            path: dst,
            role: "ohosNapiLib".to_owned(),
            sha256,
            size_bytes,
        });

        let cxx_shared = sdk
            .join("native/llvm/lib")
            .join(llvm_triple)
            .join("libc++_shared.so");
        if cxx_shared.is_file() {
            let cxx_dst = abi_dir.join("libc++_shared.so");
            let cxx_bytes =
                fs::read(&cxx_shared).with_context(|| format!("Read {}", cxx_shared.display()))?;
            let cxx_sha = sha256_hex(&cxx_bytes);
            let cxx_size = cxx_bytes.len() as u64;
            write_atomic(&cxx_dst, &cxx_bytes)?;
            produced.push(ProducedFile {
                path: cxx_dst,
                role: "ohosCxxRuntime".to_owned(),
                sha256: cxx_sha,
                size_bytes: cxx_size,
            });
        }
    }

    Ok(produced)
}

fn build_cargo_command(
    spec: &OhosCargoSpec,
    workspace_root: &Path,
    sdk: &Path,
    llvm_bin: &Path,
    sysroot: &Path,
    target: &str,
) -> Result<Command> {
    let clang_suffix = if cfg!(windows) { ".exe" } else { "" };
    let clang = llvm_bin.join(format!("{target}-clang{clang_suffix}"));
    let cxx = llvm_bin.join(format!("{target}-clang++{clang_suffix}"));
    let ar = llvm_bin.join(format!("llvm-ar{clang_suffix}"));
    ensure!(clang.is_file(), "Missing OHOS clang {}", clang.display());
    ensure!(cxx.is_file(), "Missing OHOS clang++ {}", cxx.display());
    ensure!(ar.is_file(), "Missing OHOS llvm-ar {}", ar.display());

    let target_key = target.replace('-', "_");
    let linker_env = format!(
        "CARGO_TARGET_{}_LINKER",
        target.to_ascii_uppercase().replace('-', "_")
    );
    let sysroot_str = sysroot.to_string_lossy().replace('\\', "/");
    let skia_dir = spec.framework_root.join("tools/ohos-skia");
    let skia_url = format!(
        "file://{}/{{tag}}/skia-binaries-{{key}}.tar.gz",
        skia_dir.to_string_lossy().replace('\\', "/")
    );

    let mut command = Command::new("cargo");
    command
        .current_dir(workspace_root)
        .args(["build", "--locked", "--manifest-path"])
        .arg(&spec.manifest_path)
        .args(["--target", target, "--target-dir"])
        .arg(&spec.target_dir)
        .args(["-p", &spec.package_name]);
    if spec.release {
        command.arg("--release");
        command.env("CARGO_PROFILE_RELEASE_DEBUG", "line-tables-only");
    }
    command
        .env("IMPASTO_EXPORTS_JSON_PATH", &spec.exports_json_path)
        .env("IMPASTO_NATIVE_EXPORTS", &spec.native_exports_env)
        .env("OHOS_NDK_HOME", sdk)
        .env(format!("CC_{target_key}"), &clang)
        .env(format!("CXX_{target_key}"), &cxx)
        .env(format!("AR_{target_key}"), &ar)
        .env(
            format!("BINDGEN_EXTRA_CLANG_ARGS_{target_key}"),
            format!("--sysroot={sysroot_str}"),
        )
        .env(linker_env, &clang);
    if skia_dir.is_dir() && env::var_os("SKIA_BINARIES_URL").is_none() {
        command.env("SKIA_BINARIES_URL", skia_url);
    } else if target == "aarch64-unknown-linux-ohos" && env::var_os("SKIA_BINARIES_URL").is_none() {
        bail!(
            "HarmonyOS NEXT (ohos) is experimental and tools/ohos-skia is not bundled in this SDK. \
             Build from a full source checkout containing tools/ohos-skia or set SKIA_BINARIES_URL."
        );
    }
    toolchain::apply_offline_flag(&mut command);
    Ok(command)
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .with_context(|| format!("Missing parent directory for {}", path.display()))?;
    fs::create_dir_all(parent)?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    tmp.write_all(bytes)?;
    tmp.persist(path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_ohos_abis_and_rejects_unknown() -> Result<()> {
        assert_eq!(
            rust_target_for_abi("arm64-v8a")?,
            ("aarch64-unknown-linux-ohos", "aarch64-linux-ohos")
        );
        assert_eq!(
            rust_target_for_abi("x86_64")?,
            ("x86_64-unknown-linux-ohos", "x86_64-linux-ohos")
        );
        assert!(rust_target_for_abi("armeabi-v7a").is_err());
        Ok(())
    }

    #[test]
    fn normalizes_sdk_and_builds_expected_cargo_env() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let sdk = dir.path().join("sdk/default/openharmony");
        let bin = sdk.join("native/llvm/bin");
        let sysroot = sdk.join("native/sysroot");
        let framework = dir.path().join("framework");
        fs::create_dir_all(&bin)?;
        fs::create_dir_all(&sysroot)?;
        fs::create_dir_all(framework.join("tools/ohos-skia"))?;

        let suffix = if cfg!(windows) { ".exe" } else { "" };
        let clang = bin.join(format!("aarch64-unknown-linux-ohos-clang{suffix}"));
        let cxx = bin.join(format!("aarch64-unknown-linux-ohos-clang++{suffix}"));
        let ar = bin.join(format!("llvm-ar{suffix}"));
        fs::write(&clang, "")?;
        fs::write(&cxx, "")?;
        fs::write(&ar, "")?;

        assert_eq!(locate_ohos_sdk(Some(&dir.path().join("sdk")))?, sdk);
        let spec = OhosCargoSpec {
            manifest_path: dir.path().join("cargo/Cargo.toml"),
            package_name: "impasto-app-ohos".to_owned(),
            target_dir: dir.path().join("target"),
            framework_root: framework,
            release: true,
            abis: vec!["arm64-v8a".to_owned()],
            sdk_dir: Some(sdk.clone()),
            exports_json_path: dir.path().join("exports.json"),
            native_exports_env: "mod\tfn\n".to_owned(),
            verbose: false,
        };
        let cmd = build_cargo_command(
            &spec,
            dir.path(),
            &sdk,
            &bin,
            &sysroot,
            "aarch64-unknown-linux-ohos",
        )?;
        let envs = cmd
            .get_envs()
            .filter_map(|(k, v)| Some((k.to_str()?.to_owned(), v?.to_str()?.to_owned())))
            .collect::<std::collections::BTreeMap<_, _>>();
        assert_eq!(
            envs.get("CARGO_TARGET_AARCH64_UNKNOWN_LINUX_OHOS_LINKER")
                .map(String::as_str),
            Some(clang.to_string_lossy().as_ref())
        );
        assert!(
            envs.get("BINDGEN_EXTRA_CLANG_ARGS_aarch64_unknown_linux_ohos")
                .is_some_and(|v| v.starts_with("--sysroot="))
        );
        Ok(())
    }
}
