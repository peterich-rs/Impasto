use std::{
    env,
    error::Error,
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
};

const IGNORED_NAMES: &[&str] = &[
    ".gradle",
    ".kotlin",
    ".hvigor",
    ".idea",
    ".cxx",
    ".build",
    ".swiftpm",
    "build",
    "oh_modules",
    "node_modules",
    "DerivedData",
    "xcuserdata",
    ".DS_Store",
    "local.properties",
    "oh-package-lock.json5",
];

struct Entry {
    rel: String,
    abs: PathBuf,
    executable: bool,
}

fn main() -> Result<(), Box<dyn Error>> {
    let manifest_dir =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").ok_or("CARGO_MANIFEST_DIR")?);
    let templates_dir = manifest_dir.join("templates");
    println!("cargo:rerun-if-changed={}", templates_dir.display());

    let mut out = String::from(
        "pub(crate) struct TemplateFile {\n    pub(crate) path: &'static str,\n    pub(crate) bytes: &'static [u8],\n    pub(crate) executable: bool,\n}\n\n",
    );
    emit_group(&mut out, "APP_TEMPLATE", &templates_dir.join("app"))?;
    emit_group(&mut out, "PLUGIN_TEMPLATE", &templates_dir.join("plugin"))?;

    let out_dir = PathBuf::from(env::var_os("OUT_DIR").ok_or("OUT_DIR")?);
    fs::write(out_dir.join("templates_generated.rs"), out)?;
    Ok(())
}

fn emit_group(out: &mut String, name: &str, root: &Path) -> Result<(), Box<dyn Error>> {
    let mut entries = Vec::new();
    collect_files(root, root, &mut entries)?;
    entries.sort_by(|a, b| a.rel.cmp(&b.rel));

    let _ = writeln!(out, "pub(crate) const {name}: &[TemplateFile] = &[");
    for entry in entries {
        let abs = entry.abs.to_string_lossy();
        let _ = writeln!(
            out,
            "    TemplateFile {{ path: {:?}, bytes: include_bytes!({:?}), executable: {} }},",
            entry.rel, abs, entry.executable
        );
    }
    out.push_str("];\n\n");
    Ok(())
}

fn collect_files(root: &Path, dir: &Path, out: &mut Vec<Entry>) -> Result<(), Box<dyn Error>> {
    println!("cargo:rerun-if-changed={}", dir.display());
    for item in fs::read_dir(dir)? {
        let item = item?;
        let file_name = item.file_name();
        if IGNORED_NAMES.iter().any(|ignored| file_name == *ignored) {
            continue;
        }
        let path = item.path();
        let file_type = item.file_type()?;
        if file_type.is_dir() {
            collect_files(root, &path, out)?;
        } else if file_type.is_file() {
            println!("cargo:rerun-if-changed={}", path.display());
            let rel = path
                .strip_prefix(root)?
                .components()
                .map(|part| part.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            out.push(Entry {
                rel,
                executable: is_executable(&path),
                abs: path,
            });
        }
    }
    Ok(())
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path).is_ok_and(|meta| meta.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_executable(_path: &Path) -> bool {
    false
}
