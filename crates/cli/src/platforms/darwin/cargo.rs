//! Unified Darwin static library compilation (`cargo rustc --locked` + `lipo` + `@linker.rsp`).

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

use super::{DarwinTarget, host_macos_triple};
use crate::project::locks::CargoArtifactGuard;
use crate::project::toolchain;

/// Explicit inputs for compiling a Darwin Rust static library.
#[derive(Clone, Debug)]
pub(crate) struct DarwinRustRequest {
    pub(crate) workspace: PathBuf,
    pub(crate) target_dir: PathBuf,
    pub(crate) target: DarwinTarget,
    pub(crate) package: String,
    pub(crate) debug: bool,
    pub(crate) verbose: bool,
    pub(crate) native_exports: String,
    pub(crate) exports_json_path: Option<PathBuf>,
}

/// Output artifacts produced by `compile_static_lib`.
#[derive(Clone, Debug)]
pub(crate) struct DarwinRustOutput {
    pub(crate) static_lib: PathBuf,
    pub(crate) linker_flags: Vec<String>,
    #[allow(dead_code, reason = "consumed by PR 9 xcframework and callers")]
    pub(crate) linker_rsp: PathBuf,
}

/// Compile one or more Darwin architectures under `CargoArtifactGuard`, copy or `lipo`
/// the resulting static archive into `out_dir/libimpasto_app.a`, and write a quoted
/// clang/ld64 response file at `out_dir/linker.rsp`.
pub(crate) fn compile_static_lib(
    req: &DarwinRustRequest,
    out_dir: &Path,
) -> Result<DarwinRustOutput> {
    let triples = req.target.rust_triples()?;
    fs::create_dir_all(out_dir)?;
    let _guard = CargoArtifactGuard::acquire(&req.target_dir)?;

    let mut built_libs = Vec::with_capacity(triples.len());
    let mut merged_flags = BTreeSet::new();
    let mut ordered_flags = Vec::new();
    for triple in &triples {
        let (lib_path, flags) = compile_single_triple_locked(
            &req.workspace,
            &req.target_dir,
            triple,
            req.debug,
            req.verbose,
            &req.package,
            &req.target.min_os,
            &req.native_exports,
            req.exports_json_path.as_deref(),
        )?;
        let stage_slice = out_dir.join(format!("libimpasto_app.{triple}.a"));
        if triples.len() == 1 {
            let final_lib = out_dir.join("libimpasto_app.a");
            fs::copy(&lib_path, &final_lib).with_context(|| {
                format!(
                    "Copy static library {} to {}",
                    lib_path.display(),
                    final_lib.display()
                )
            })?;
            built_libs.push(final_lib);
        } else {
            fs::copy(&lib_path, &stage_slice).with_context(|| {
                format!(
                    "Stage slice static library {} to {}",
                    lib_path.display(),
                    stage_slice.display()
                )
            })?;
            built_libs.push(stage_slice);
        }
        // Preserve flag token order (especially `-framework NAME` pairs).
        for flag in flags {
            ordered_flags.push(flag.clone());
            merged_flags.insert(flag);
        }
    }

    let static_lib = out_dir.join("libimpasto_app.a");
    if built_libs.len() > 1 {
        let mut lipo = Command::new("xcrun");
        lipo.args(["lipo", "-create"]);
        lipo.args(&built_libs);
        lipo.arg("-output").arg(&static_lib);
        toolchain::run_verbose(
            lipo,
            "Merge Darwin static library architectures",
            req.verbose,
        )?;
        for slice in &built_libs {
            let _ = fs::remove_file(slice);
        }
    }

    let linker_flags = dedupe_linker_flags(&ordered_flags);
    let linker_rsp = out_dir.join("linker.rsp");
    write_linker_response_file(&linker_rsp, &linker_flags)?;

    Ok(DarwinRustOutput {
        static_lib,
        linker_flags,
        linker_rsp,
    })
}

/// Compile a single Rust target triple (caller MUST hold `CargoArtifactGuard` on `target_dir`).
#[allow(
    clippy::too_many_arguments,
    reason = "explicit inputs keep Darwin Rust host invocation auditable"
)]
pub(crate) fn compile_single_triple_locked(
    workspace: &Path,
    target_dir: &Path,
    triple: &str,
    debug: bool,
    verbose: bool,
    package: &str,
    min_os: &str,
    native_exports: &str,
    exports_json_path: Option<&Path>,
) -> Result<(PathBuf, Vec<String>)> {
    let cargo_bin = std::env::var_os("IMPASTO_CARGO").unwrap_or_else(|| "cargo".into());
    let mut command = Command::new(cargo_bin);
    let is_macos = triple.ends_with("apple-darwin");
    let omit_target = is_macos && host_macos_triple().is_ok_and(|host| host == triple);

    command
        .current_dir(workspace)
        .args(["rustc", "--color", "never", "--locked", "-p", package])
        .arg("--target-dir")
        .arg(target_dir)
        .env_remove("SDKROOT")
        .env("IMPASTO_NATIVE_EXPORTS", native_exports)
        .env(
            if is_macos {
                "MACOSX_DEPLOYMENT_TARGET"
            } else {
                "IPHONEOS_DEPLOYMENT_TARGET"
            },
            min_os,
        );
    if let Some(exports_path) = exports_json_path {
        command.env("IMPASTO_EXPORTS_JSON_PATH", exports_path);
    }
    if let Some(path_override) = super::backend::combined_toolchain_path(
        std::env::var("IMPASTO_TOOLCHAIN_PATH").ok().as_deref(),
    ) {
        command.env("PATH", path_override);
    }
    if !omit_target {
        command.args(["--target", triple]);
    }
    if !debug {
        // Xcode's strip can leave host proc-macro dylibs unloadable by dyld.
        command.args([
            "--release",
            "--config",
            "profile.release.build-override.strip = \"none\"",
        ]);
    }
    command.args(["--", "--print", "native-static-libs"]);

    let host_label = if is_macos { "macOS" } else { "iOS" };
    let output = toolchain::run_capture(
        command,
        &format!("Build the {host_label} Rust host"),
        verbose,
    )?;
    let diagnostics = String::from_utf8_lossy(&output.stderr);
    if !output.status.success() {
        if verbose {
            bail!(
                "Building the {host_label} Rust host failed ({})",
                output.status
            );
        }
        bail!(
            "Building the {host_label} Rust host failed ({})\n{diagnostics}",
            output.status
        );
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let flags = diagnostics
        .lines()
        .chain(stdout.lines())
        .find_map(|line| {
            line.split_once("native-static-libs:")
                .map(|(_, flags)| flags.trim())
        })
        .context("Cargo did not report the system linker flags required by the static host")?;
    if !flags.bytes().all(|byte| {
        byte.is_ascii_alphanumeric() || matches!(byte, b' ' | b'-' | b'_' | b'+' | b'.')
    }) {
        bail!("Cargo returned invalid Darwin static linker flags");
    }
    let filtered = filter_darwin_static_libs(flags);
    let profile = if debug { "debug" } else { "release" };
    let lib_path = if omit_target {
        target_dir.join(profile).join("libimpasto_app.a")
    } else {
        target_dir
            .join(triple)
            .join(profile)
            .join("libimpasto_app.a")
    };
    let flag_tokens = filtered.split_whitespace().map(str::to_owned).collect();
    Ok((lib_path, flag_tokens))
}

/// Remove `-lclang_rt.*` and `-l clang_rt.*` entries because Xcode's clang driver
/// supplies its own `libclang_rt.<platform>.a` without `-L`.
pub(crate) fn filter_darwin_static_libs(flags: &str) -> String {
    let mut kept = Vec::new();
    let mut tokens = flags.split_whitespace();
    while let Some(token) = tokens.next() {
        if token.starts_with("-lclang_rt.") {
            continue;
        }
        if token == "-l" {
            if let Some(next) = tokens.next()
                && !next.starts_with("clang_rt.")
            {
                kept.push(token);
                kept.push(next);
            }
            continue;
        }
        kept.push(token);
    }
    kept.join(" ")
}

/// Deduplicate flag tokens while keeping `-framework <Name>` and `-l <name>` pairs intact.
pub(crate) fn dedupe_linker_flags(tokens: &[String]) -> Vec<String> {
    let mut seen_pairs = BTreeSet::new();
    let mut seen_single = BTreeSet::new();
    let mut out = Vec::new();
    let mut idx = 0;
    while idx < tokens.len() {
        let token = &tokens[idx];
        if (token == "-framework" || token == "-l" || token == "-weak_framework")
            && let Some(next) = tokens.get(idx + 1)
        {
            if seen_pairs.insert((token.as_str(), next.as_str())) {
                out.push(token.clone());
                out.push(next.clone());
            }
            idx += 2;
            continue;
        }
        if seen_single.insert(token.as_str()) {
            out.push(token.clone());
        }
        idx += 1;
    }
    out
}

/// Write a clang/ld64 `@response` file with safe quoting for whitespace, quotes, and backslashes.
pub(crate) fn write_linker_response_file(path: &Path, flags: &[String]) -> Result<()> {
    let parent = path
        .parent()
        .with_context(|| format!("Linker response file has no parent: {}", path.display()))?;
    fs::create_dir_all(parent)?;
    let content = format_linker_response_file(flags);
    crate::workflow::plan::write_bytes_atomic(path, content.as_bytes())
}

pub(crate) fn format_linker_response_file(flags: &[String]) -> String {
    let mut lines = String::new();
    for flag in flags {
        let quoted = quote_rsp_arg(flag);
        lines.push_str(&quoted);
        lines.push('\n');
    }
    lines
}

fn quote_rsp_arg(arg: &str) -> String {
    let needs_quotes = arg.is_empty()
        || arg
            .chars()
            .any(|ch| ch.is_whitespace() || matches!(ch, '"' | '\'' | '\\'));
    if !needs_quotes {
        return arg.to_owned();
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    for ch in arg.chars() {
        if matches!(ch, '"' | '\\') {
            out.push('\\');
        }
        out.push(ch);
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_darwin_static_libs_strips_clang_rt_entries() {
        let input =
            "-framework Metal -lc++ -lclang_rt.osx -l clang_rt.iossim -lobjc -lclang_rt.ios";
        assert_eq!(
            filter_darwin_static_libs(input),
            "-framework Metal -lc++".to_owned() + " -lobjc"
        );
    }

    #[test]
    fn dedupe_linker_flags_preserves_framework_pairs() {
        let input: Vec<String> = [
            "-framework",
            "Metal",
            "-lc++",
            "-framework",
            "Metal",
            "-framework",
            "Foundation",
            "-lc++",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        assert_eq!(
            dedupe_linker_flags(&input),
            vec!["-framework", "Metal", "-lc++", "-framework", "Foundation"]
        );
    }

    #[test]
    fn write_linker_response_file_quotes_paths_with_spaces_and_special_chars() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let rsp = dir.path().join("linker.rsp");
        let flags = vec![
            "-framework".to_owned(),
            "Metal".to_owned(),
            "/Users/Jane Doe/My App/build/libfoo.a".to_owned(),
            "-L/tmp/dir with \"quotes\"\\slash".to_owned(),
            "-lc++".to_owned(),
        ];
        write_linker_response_file(&rsp, &flags)?;
        let content = fs::read_to_string(&rsp)?;
        let expected = "-framework\nMetal\n\"/Users/Jane Doe/My App/build/libfoo.a\"\n\"-L/tmp/dir with \\\"quotes\\\"\\\\slash\"\n-lc++\n";
        assert_eq!(content, expected);
        Ok(())
    }
}
