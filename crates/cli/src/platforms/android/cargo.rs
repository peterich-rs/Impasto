//! Unified Cargo cross-compiler for Android `libimpasto.so` JNI libraries.

use std::collections::BTreeSet;
use std::env;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail, ensure};

use crate::project::compat::CompatibilityManifest;
use crate::project::host_tools;
use crate::project::locks::CargoArtifactGuard;
use crate::project::toolchain;
use crate::workflow::plan::sha256_hex;
use crate::workflow::request::ProducedFile;

/// Explicit inputs required to compile Android `libimpasto.so` artifacts with Cargo.
#[derive(Clone, Debug)]
pub struct AndroidCargoSpec {
    pub manifest_path: PathBuf,
    pub package_name: String,
    pub target_dir: PathBuf,
    pub release: bool,
    pub min_sdk: u32,
    pub abis: Vec<String>,
    pub ndk_dir: Option<PathBuf>,
    pub exports_json_path: PathBuf,
    pub native_exports_env: String,
    pub verbose: bool,
}

/// Map an Android ABI name to its Rust target triple.
pub fn rust_target_for_abi(abi: &str) -> Result<&'static str> {
    match abi {
        "arm64-v8a" => Ok("aarch64-linux-android"),
        "x86_64" => Ok("x86_64-linux-android"),
        other => bail!("Unsupported Android ABI {other:?}; expected arm64-v8a or x86_64"),
    }
}

/// Resolve the Android NDK directory from an explicit override, environment variables,
/// or the discovered Android SDK matching `compat.android.ndk`.
pub fn resolve_ndk(explicit: Option<&Path>, compat: &CompatibilityManifest) -> Result<PathBuf> {
    if let Some(dir) = explicit {
        ensure!(
            dir.is_dir(),
            "Android NDK override directory does not exist: {}",
            dir.display()
        );
        return Ok(dir.to_path_buf());
    }
    for var in ["ANDROID_NDK_HOME", "ANDROID_NDK_ROOT"] {
        if let Some(raw) = env::var_os(var).filter(|value| !value.is_empty()) {
            let candidate = PathBuf::from(raw);
            if candidate.is_dir() {
                return Ok(candidate);
            }
        }
    }
    let sdk = host_tools::locate_android_sdk().context(
        "Android SDK not found. Set ANDROID_HOME or ANDROID_SDK_ROOT, or pass --android-ndk.",
    )?;
    host_tools::locate_android_ndk(&sdk, compat).with_context(|| {
        format!(
            "Android NDK {} is missing under {}",
            compat.android.ndk,
            sdk.join("ndk").display()
        )
    })
}

/// Locate the host LLVM prebuilt `bin` directory inside an Android NDK installation.
pub fn resolve_llvm_bin(ndk: &Path) -> Result<PathBuf> {
    let prebuilt = ndk.join("toolchains/llvm/prebuilt");
    let preferred_host = match (env::consts::OS, env::consts::ARCH) {
        ("macos", "aarch64") => "darwin-arm64",
        ("macos", _) => "darwin-x86_64",
        ("linux", "aarch64") => "linux-aarch64",
        ("windows", _) => "windows-x86_64",
        _ => "linux-x86_64",
    };
    let preferred = prebuilt.join(preferred_host).join("bin");
    if preferred.is_dir() {
        return Ok(preferred);
    }
    if let Ok(entries) = fs::read_dir(&prebuilt) {
        let mut candidates = entries
            .flatten()
            .map(|entry| entry.path().join("bin"))
            .filter(|bin| bin.is_dir())
            .collect::<Vec<_>>();
        candidates.sort();
        if let Some(bin) = candidates.into_iter().next() {
            return Ok(bin);
        }
    }
    bail!(
        "No LLVM prebuilt directory found under {}",
        prebuilt.display()
    )
}

/// Compile `libimpasto.so` for all requested ABIs while holding `CargoArtifactGuard`
/// across `cargo build --locked` and atomic copies into `jni_libs_out/<abi>/libimpasto.so`.
pub fn compile_android_jni_libs(
    spec: &AndroidCargoSpec,
    jni_libs_out: &Path,
) -> Result<Vec<ProducedFile>> {
    ensure!(
        !spec.abis.is_empty(),
        "At least one Android ABI is required to compile JNI libraries"
    );
    let compat = CompatibilityManifest::embedded()?;
    let ndk = resolve_ndk(spec.ndk_dir.as_deref(), &compat)?;
    let llvm_bin = resolve_llvm_bin(&ndk)?;
    let sysroot = llvm_bin
        .parent()
        .context("NDK LLVM bin directory has no parent")?
        .join("sysroot");
    let sysroot_str = sysroot.to_string_lossy().replace('\\', "/");
    let workspace_root = spec
        .manifest_path
        .parent()
        .context("Cargo manifest path has no parent directory")?;

    let mut targets = Vec::with_capacity(spec.abis.len());
    let mut active_abis = BTreeSet::new();
    for abi in &spec.abis {
        let target = rust_target_for_abi(abi)?;
        if active_abis.insert(abi.clone()) {
            targets.push((abi.clone(), target));
        }
    }

    fs::create_dir_all(&spec.target_dir)?;
    fs::create_dir_all(jni_libs_out)?;
    remove_stale_abi_dirs(jni_libs_out, &active_abis)?;

    let _guard = CargoArtifactGuard::acquire(&spec.target_dir)?;
    let profile = if spec.release { "release" } else { "debug" };
    let mut produced = Vec::with_capacity(targets.len());

    for (abi, target) in targets {
        let command =
            build_cargo_command(spec, workspace_root, &ndk, &llvm_bin, &sysroot_str, target)?;
        toolchain::run_verbose(
            command,
            &format!("Compile Android Rust library ({abi}, {profile})"),
            spec.verbose,
        )?;
        let built = spec
            .target_dir
            .join(target)
            .join(profile)
            .join("libimpasto.so");
        ensure!(
            built.is_file(),
            "Cargo did not produce expected Android library at {}",
            built.display()
        );
        let abi_dir = jni_libs_out.join(&abi);
        fs::create_dir_all(&abi_dir)?;
        let dst = abi_dir.join("libimpasto.so");
        let bytes = fs::read(&built).with_context(|| format!("Read {}", built.display()))?;
        let sha256 = sha256_hex(&bytes);
        let size_bytes = bytes.len() as u64;
        write_atomic(&dst, &bytes)?;
        produced.push(ProducedFile {
            path: dst,
            role: "jniLib".to_owned(),
            sha256,
            size_bytes,
        });
    }

    Ok(produced)
}

fn build_cargo_command(
    spec: &AndroidCargoSpec,
    workspace_root: &Path,
    ndk: &Path,
    llvm_bin: &Path,
    sysroot: &str,
    target: &str,
) -> Result<Command> {
    let api = spec.min_sdk;
    let clang_suffix = if cfg!(windows) { ".cmd" } else { "" };
    let ar_name = if cfg!(windows) {
        "llvm-ar.exe"
    } else {
        "llvm-ar"
    };
    let linker = llvm_bin.join(format!("{target}{api}-clang{clang_suffix}"));
    let cxx = llvm_bin.join(format!("{target}{api}-clang++{clang_suffix}"));
    let ar = llvm_bin.join(ar_name);
    ensure!(
        linker.is_file(),
        "Missing Android linker {}",
        linker.display()
    );
    ensure!(
        cxx.is_file(),
        "Missing Android C++ compiler {}",
        cxx.display()
    );
    ensure!(ar.is_file(), "Missing Android archiver {}", ar.display());

    let target_key = target.replace('-', "_");
    let linker_env = format!(
        "CARGO_TARGET_{}_LINKER",
        target.to_ascii_uppercase().replace('-', "_")
    );
    let existing_path = env::var_os("PATH").unwrap_or_default();
    let mut path_entries = vec![llvm_bin.to_path_buf()];
    path_entries.extend(env::split_paths(&existing_path));
    let combined_path = env::join_paths(path_entries).context("Join NDK LLVM bin into PATH")?;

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
        .env("ANDROID_NDK_HOME", ndk)
        .env("ANDROID_NDK", ndk)
        .env(format!("CC_{target_key}"), &linker)
        .env(format!("CXX_{target_key}"), &cxx)
        .env(format!("AR_{target_key}"), &ar)
        .env("CARGO_NDK_PLATFORM", api.to_string())
        .env("CARGO_NDK_SYSROOT_PATH", sysroot)
        .env(
            format!("BINDGEN_EXTRA_CLANG_ARGS_{target_key}"),
            format!("--sysroot=\"{sysroot}\""),
        )
        .env(linker_env, &linker)
        .env("PATH", combined_path);
    toolchain::apply_offline_flag(&mut command);
    Ok(command)
}

fn remove_stale_abi_dirs(jni_libs_out: &Path, active_abis: &BTreeSet<String>) -> Result<()> {
    for entry in fs::read_dir(jni_libs_out)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if active_abis.contains(name_str) {
            continue;
        }
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            fs::remove_dir_all(&path)
                .with_context(|| format!("Remove stale ABI directory {}", path.display()))?;
        } else {
            fs::remove_file(&path)
                .with_context(|| format!("Remove stale JNI output {}", path.display()))?;
        }
    }
    Ok(())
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
    fn maps_supported_abis_and_rejects_unknown() -> Result<()> {
        assert_eq!(rust_target_for_abi("arm64-v8a")?, "aarch64-linux-android");
        assert_eq!(rust_target_for_abi("x86_64")?, "x86_64-linux-android");
        assert!(rust_target_for_abi("armeabi-v7a").is_err());
        Ok(())
    }

    #[test]
    fn resolves_llvm_bin_and_builds_expected_env() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let bin = dir.path().join("toolchains/llvm/prebuilt/test-host/bin");
        fs::create_dir_all(&bin)?;
        let sysroot = dir
            .path()
            .join("toolchains/llvm/prebuilt/test-host/sysroot");
        fs::create_dir_all(&sysroot)?;

        let clang_suffix = if cfg!(windows) { ".cmd" } else { "" };
        let ar_name = if cfg!(windows) {
            "llvm-ar.exe"
        } else {
            "llvm-ar"
        };
        let linker = bin.join(format!("aarch64-linux-android26-clang{clang_suffix}"));
        let cxx = bin.join(format!("aarch64-linux-android26-clang++{clang_suffix}"));
        let ar = bin.join(ar_name);
        fs::write(&linker, "")?;
        fs::write(&cxx, "")?;
        fs::write(&ar, "")?;

        assert_eq!(resolve_llvm_bin(dir.path())?, bin);

        let spec = AndroidCargoSpec {
            manifest_path: dir.path().join("cargo/Cargo.toml"),
            package_name: "impasto-app-android".to_owned(),
            target_dir: dir.path().join("target"),
            release: true,
            min_sdk: 26,
            abis: vec!["arm64-v8a".to_owned()],
            ndk_dir: Some(dir.path().to_path_buf()),
            exports_json_path: dir.path().join("exports.json"),
            native_exports_env: "mod\tfn\n".to_owned(),
            verbose: false,
        };
        let cmd = build_cargo_command(
            &spec,
            dir.path(),
            dir.path(),
            &bin,
            &sysroot.to_string_lossy().replace('\\', "/"),
            "aarch64-linux-android",
        )?;
        let envs = cmd
            .get_envs()
            .filter_map(|(k, v)| Some((k.to_str()?.to_owned(), v?.to_str()?.to_owned())))
            .collect::<std::collections::BTreeMap<_, _>>();
        assert_eq!(
            envs.get("IMPASTO_EXPORTS_JSON_PATH").map(String::as_str),
            Some(spec.exports_json_path.to_string_lossy().as_ref())
        );
        assert_eq!(
            envs.get("IMPASTO_NATIVE_EXPORTS").map(String::as_str),
            Some("mod\tfn\n")
        );
        assert_eq!(
            envs.get("CARGO_NDK_PLATFORM").map(String::as_str),
            Some("26")
        );
        assert_eq!(
            envs.get("CARGO_PROFILE_RELEASE_DEBUG").map(String::as_str),
            Some("line-tables-only")
        );
        assert_eq!(
            envs.get("CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER")
                .map(String::as_str),
            Some(linker.to_string_lossy().as_ref())
        );
        assert!(
            envs.get("BINDGEN_EXTRA_CLANG_ARGS_aarch64_linux_android")
                .is_some_and(|val| val.starts_with("--sysroot=\""))
        );
        Ok(())
    }
}
