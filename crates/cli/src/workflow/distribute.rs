//! Package the CLI executable, its framework sources, and the native checker.
use std::{env, fs, path::Path, process::Command};

use anyhow::{Context, Result, bail};

const SOURCE_DIRS: [&str; 3] = ["crates", "packages", "examples/devtools-desktop"];
const SKIP_ENTRIES: [&str; 14] = [
    ".DS_Store",
    ".cargo",
    "node_modules",
    "target",
    "build",
    "dist",
    ".impasto",
    ".build",
    ".swiftpm",
    ".gradle",
    ".kotlin",
    ".git",
    "local.properties",
    "xcuserdata",
];

pub(crate) fn write(output: &Path) -> Result<()> {
    let framework = crate::project::toolchain::framework()?;
    let cwd = env::current_dir()?;
    let output = cwd.join(output);
    let parent = output
        .parent()
        .context("distribution needs a parent directory")?;
    fs::create_dir_all(parent)?;
    let parent = parent.canonicalize()?;
    let output = parent.join(output.file_name().context("invalid distribution path")?);
    if framework.starts_with(&output)
        || SOURCE_DIRS
            .iter()
            .any(|directory| output.starts_with(framework.join(directory)))
    {
        bail!("distribution cannot replace the framework source");
    }
    let staging = tempfile::tempdir_in(parent)?;
    let root = staging.path().join("dist");
    fs::create_dir_all(root.join("impasto-tools"))?;
    crate::quality::typescript::write_archive(&root.join("impasto-tools/typescript.tgz"))?;
    let exe = env::current_exe()?;
    let (binary, cargo_binary) = if cfg!(windows) {
        ("impasto.exe", "cargo-impasto.exe")
    } else {
        ("impasto", "cargo-impasto")
    };
    fs::copy(&exe, root.join(binary))?;
    #[cfg(unix)]
    std::os::unix::fs::symlink(binary, root.join(cargo_binary))?;
    #[cfg(windows)]
    fs::copy(&exe, root.join(cargo_binary))?;
    stage_sdk_tools(&framework, &root.join("impasto-tools"), staging.path())?;
    let previous = staging.path().join("previous");
    if output.exists() {
        if !output.join(binary).is_file() || !output.join("impasto-tools").is_dir() {
            bail!("{} is not an existing Impasto SDK", output.display());
        }
        fs::rename(&output, &previous)?;
    }
    if let Err(error) = fs::rename(&root, &output) {
        if previous.exists() {
            fs::rename(previous, &output)?;
        }
        return Err(error.into());
    }
    println!("{}", output.display());
    Ok(())
}

/// Write a platform-independent `.tar.gz` archive containing `impasto-tools/framework`
/// and `impasto-tools/compiler` for release distribution and `cargo impasto sdk install`.
pub(crate) fn write_sdk_archive(output: &Path) -> Result<()> {
    let framework = crate::project::toolchain::framework()?;
    let cwd = env::current_dir()?;
    let output = cwd.join(output);
    let parent = output
        .parent()
        .context("SDK archive needs a parent directory")?;
    fs::create_dir_all(parent)?;
    let parent = parent.canonicalize()?;
    let output = parent.join(output.file_name().context("invalid SDK archive path")?);

    let staging = tempfile::tempdir_in(parent)?;
    let tools_dir = staging.path().join("impasto-tools");
    fs::create_dir_all(&tools_dir)?;
    stage_sdk_tools(&framework, &tools_dir, staging.path())?;

    let tmp_archive = staging.path().join("sdk.tar.gz");
    {
        let file = fs::File::create(&tmp_archive)?;
        let encoder = flate2::write::GzEncoder::new(file, flate2::Compression::best());
        let mut tar = tar::Builder::new(encoder);
        tar.follow_symlinks(false);
        tar.append_dir_all("impasto-tools", &tools_dir)?;
        let encoder = tar.into_inner()?;
        encoder.finish()?;
    }
    fs::rename(&tmp_archive, &output)?;
    println!("{}", output.display());
    Ok(())
}

fn stage_sdk_tools(framework: &Path, tools_dir: &Path, staging: &Path) -> Result<()> {
    let destination = tools_dir.join("framework");
    fs::create_dir_all(&destination)?;
    for directory in SOURCE_DIRS {
        copy_sources(
            framework,
            &framework.join(directory),
            &destination.join(directory),
            &SKIP_ENTRIES,
        )?;
    }
    for file in [
        "Cargo.toml",
        "Cargo.lock",
        "rust-toolchain.toml",
        "LICENSE",
        "NOTICE",
    ] {
        fs::copy(framework.join(file), destination.join(file))?;
    }
    let compiler = tools_dir.join("compiler");
    package_compiler(framework, &compiler, staging)
}

fn package_compiler(framework: &Path, output: &Path, staging: &Path) -> Result<()> {
    const TARGET: &str = "wasm32-unknown-unknown";
    let status = Command::new("rustc")
        .current_dir(framework)
        .args(["--print", "target-libdir", "--target", TARGET])
        .output()?;
    if !status.status.success() {
        bail!("Could not inspect the Rust toolchain for {TARGET}");
    }
    if !Path::new(std::str::from_utf8(&status.stdout)?.trim()).is_dir() {
        let mut install = Command::new("rustup");
        install
            .current_dir(framework)
            .args(["target", "add", TARGET]);
        crate::project::toolchain::run(install, "Install the SDK's Rust Wasm target")?;
    }
    let target_dir = crate::project::toolchain::target_dir(&framework.join("target"))?;
    let mut cargo = Command::new("cargo");
    cargo
        .current_dir(framework)
        .args([
            "rustc",
            "--locked",
            "-p",
            "impasto-bundler",
            "--lib",
            "--crate-type",
            "cdylib",
            "--no-default-features",
            "--features",
            "wasm,sksl",
            "--release",
            "--target",
            TARGET,
            "--target-dir",
        ])
        .arg(&target_dir);
    crate::project::toolchain::run(cargo, "Build the DevTools Wasm compiler")?;

    let lock: toml::Value = toml::from_str(&fs::read_to_string(framework.join("Cargo.lock"))?)?;
    let version = lock
        .get("package")
        .and_then(toml::Value::as_array)
        .into_iter()
        .flatten()
        .find(|package| package.get("name").and_then(toml::Value::as_str) == Some("wasm-bindgen"))
        .and_then(|package| package.get("version"))
        .and_then(toml::Value::as_str)
        .context("Cargo.lock is missing the wasm-bindgen version")?;
    let available = Command::new("wasm-bindgen")
        .arg("--version")
        .output()
        .ok()
        .is_some_and(|output| {
            output.status.success()
                && String::from_utf8_lossy(&output.stdout).trim()
                    == format!("wasm-bindgen {version}")
        });
    let mut bindgen = if available {
        Command::new("wasm-bindgen")
    } else {
        let root = staging.join("wasm-bindgen");
        let mut install = Command::new("cargo");
        install
            .args(["install", "--locked", "--version", version, "--root"])
            .arg(&root)
            .arg("wasm-bindgen-cli");
        crate::project::toolchain::run(install, "Install the SDK's wasm-bindgen")?;
        Command::new(root.join("bin").join(if cfg!(windows) {
            "wasm-bindgen.exe"
        } else {
            "wasm-bindgen"
        }))
    };
    fs::create_dir_all(output)?;
    bindgen
        .args([
            "--target",
            "web",
            "--no-typescript",
            "--out-name",
            "bundler",
            "--out-dir",
        ])
        .arg(output)
        .arg(target_dir.join(TARGET).join("release/impasto_bundler.wasm"));
    crate::project::toolchain::run(bindgen, "Generate DevTools browser bindings")
}

fn copy_sources(framework: &Path, source: &Path, destination: &Path, skip: &[&str]) -> Result<()> {
    fs::create_dir_all(destination)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let name = entry.file_name();
        if skip.iter().any(|excluded| name == *excluded) {
            continue;
        }
        let path = entry.path();
        let target = destination.join(name);
        let kind = entry.file_type()?;
        if kind.is_symlink() {
            let link = fs::read_link(&path)?;
            if link.is_absolute() || !path.canonicalize()?.starts_with(framework) {
                bail!(
                    "SDK source link must stay inside the framework: {}",
                    path.display()
                );
            }
            #[cfg(unix)]
            std::os::unix::fs::symlink(link, target)?;
            #[cfg(windows)]
            if path.is_dir() {
                std::os::windows::fs::symlink_dir(link, target)?;
            } else {
                std::os::windows::fs::symlink_file(link, target)?;
            }
        } else if kind.is_dir() {
            copy_sources(framework, &path, &target, skip)?;
        } else {
            fs::copy(&path, target).with_context(|| format!("copy {}", path.display()))?;
        }
    }
    Ok(())
}
