//! Update app source and native Cargo dependencies.

use crate::project::transaction::ProjectEditTransaction as Transaction;

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};

pub fn get_with_policy_in(
    root: &Path,
    policy: crate::workflow::request::ResolutionPolicy,
) -> Result<()> {
    crate::project::sync::run_with_policy_in(
        root,
        None,
        None,
        crate::workflow::plan::BuildMode::Debug,
        policy,
    )
}

pub(crate) fn remove(root: &Path, package: &str) -> Result<()> {
    use toml_edit::{DocumentMut, Item};

    let mut tx = Transaction::new(root)?;
    let (app, manifest) = project(root)?;
    tx.track_file(&manifest)?;
    let mut document = fs::read_to_string(&manifest)?.parse::<DocumentMut>()?;
    let dependencies = document
        .get_mut("dependencies")
        .and_then(Item::as_table_like_mut)
        .context("The project has no explicit dependencies")?;
    dependencies
        .remove(package)
        .with_context(|| format!("{package} is not declared as a direct dependency"))?;
    let mut cargo = None;
    if let Some(dependency) = app.plugins.get(package)
        && let Some(native) = &app.native
    {
        let (local, _) = crate::plugins::plugin_crate(&dependency.path)?;
        let (_, name) = crate::plugins::cargo_package(&dependency.path.join(local.path))?;
        let path = app.root.join(&native.path).join("Cargo.toml");
        let mut document = fs::read_to_string(&path)?.parse::<DocumentMut>()?;
        if let Some(deps) = document
            .get_mut("dependencies")
            .and_then(Item::as_table_like_mut)
            && deps
                .get(&name)
                .and_then(|dep| dep.get("registry"))
                .and_then(Item::as_str)
                == Some("impasto")
        {
            deps.remove(&name);
            cargo = Some((path, document));
        }
    }
    if let Some((path, document)) = cargo {
        tx.track_file(&path)?;
        crate::plugins::write(&path, &document.to_string())?;
    }
    crate::plugins::write(&manifest, &document.to_string())?;
    let (app, _) = project(root)?;
    crate::project::sync::sync(&app, None)?;
    tx.commit();
    Ok(())
}

pub(crate) fn update(root: &Path, package: Option<&str>, tag: Option<&str>) -> Result<()> {
    use toml_edit::{DocumentMut, Item, value};

    let mut tx = Transaction::new(root)?;
    let (mut app, manifest) = project(root)?;
    tx.track_file(&manifest)?;
    if let Some(tag) = tag {
        let package = package.context("--tag requires a direct Git dependency")?;
        let previous = fs::read_to_string(&manifest)?;
        let mut document = previous.parse::<DocumentMut>()?;
        let source = document
            .get_mut("dependencies")
            .and_then(|item| item.get_mut(package))
            .and_then(Item::as_table_like_mut)
            .filter(|source| source.contains_key("git"))
            .with_context(|| format!("{package} is not a direct Git dependency"))?;
        source.insert("tag", value(tag));
        crate::plugins::write(&manifest, &document.to_string())?;
    }
    let discovered = crate::plugins::discover(&app.root, Some(package))?;
    app.plugins = discovered.plugins;
    app.sources = discovered.sources;
    crate::project::sync::sync(&app, None)?;
    tx.commit();
    Ok(())
}

fn project(root: &Path) -> Result<(crate::project::app::App, PathBuf)> {
    if !root.join("app.toml").is_file() && root.join("plugin.toml").is_file() {
        let manifest = root.join("plugin.toml");
        Ok((
            crate::project::app::App::for_plugin(root.to_path_buf())?,
            manifest,
        ))
    } else {
        let app = crate::project::app::App::in_dir(root)?;
        let manifest = app.root.join("app.toml");
        Ok((app, manifest))
    }
}

pub enum Source<'a> {
    Path(&'a Path),
    Git { url: &'a str, tag: &'a str },
}

/// Selects an external source using the same dependency resolver as `get`.
pub fn add_source_in(root: &Path, package: &str, source: Source<'_>) -> Result<()> {
    use anyhow::bail;
    use toml_edit::{DocumentMut, InlineTable, Item, Value};

    if !crate::plugins::valid_package_name(package) {
        bail!("Invalid Impasto package name {package:?}");
    }
    let mut tx = Transaction::new(root)?;
    let (app, manifest) = project(root)?;
    tx.track_file(&manifest)?;
    let mut document = fs::read_to_string(&manifest)?.parse::<DocumentMut>()?;
    let mut spec = InlineTable::new();
    match source {
        Source::Path(path) => {
            let resolved = app.root.join(path);
            if !resolved.is_dir() {
                bail!(
                    "Dependency directory does not exist: {}",
                    resolved.display()
                );
            }
            spec.insert(
                "path",
                Value::from(path.to_str().context("Dependency paths must be UTF-8")?),
            );
        }
        Source::Git { url, tag } => {
            spec.insert("git", Value::from(url));
            spec.insert("tag", Value::from(tag));
        }
    }
    document["dependencies"][package] = Item::Value(Value::InlineTable(spec));
    crate::plugins::write(&manifest, &document.to_string())?;
    let (app, _) = project(root)?;
    crate::project::sync::sync(&app, None)?;
    tx.commit();
    Ok(())
}

/// Rejects implicit builtin package additions since official packages ship separately from the SDK.
pub fn add_in(_root: &Path, package: &str, _rust: bool) -> Result<()> {
    use anyhow::bail;

    if !crate::plugins::valid_package_name(package) {
        bail!("Invalid Impasto package name {package:?}");
    }
    bail!(
        "Official packages are no longer bundled with the SDK, so `{package}` cannot be added as a builtin dependency. Pass `--path <dir>` or `--git <url> --tag <tag>` instead."
    )
}
