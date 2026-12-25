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

/// Adds a bundled Impasto dependency and optionally exposes its Rust crate.
pub fn add_in(root: &Path, package: &str, rust: bool) -> Result<()> {
    use anyhow::bail;
    use toml_edit::{DocumentMut, InlineTable, Item, Value};

    if !crate::plugins::valid_package_name(package) {
        bail!("Invalid Impasto package name {package:?}");
    }
    let mut tx = Transaction::new(root)?;
    let plugin = root.join("plugin.toml").is_file() && !root.join("app.toml").is_file();
    let app = if plugin {
        crate::project::app::App::for_plugin(root.to_path_buf())?
    } else {
        crate::project::app::App::in_dir(root)?
    };
    let framework = crate::project::toolchain::framework()?;
    let bundled = crate::plugins::dependencies::builtin(&framework, package)?;
    if rust && !bundled.join("plugin.toml").is_file() {
        bail!("{package} does not provide an Impasto Rust plugin");
    }
    let manifest = app
        .root
        .join(if plugin { "plugin.toml" } else { "app.toml" });
    let mut document = fs::read_to_string(&manifest)?.parse::<DocumentMut>()?;
    tx.track_file(&manifest)?;
    document["dependencies"][package] = toml_edit::value("builtin");
    crate::plugins::write(&manifest, &document.to_string())?;
    if rust {
        let dependencies = crate::plugins::discover(&app.root, None)?.plugins;
        let dependency = dependencies
            .get(package)
            .with_context(|| format!("{package} does not provide an Impasto Rust plugin"))?;
        let (local, _) = crate::plugins::plugin_crate(&dependency.path)?;
        let root = dependency.path.join(local.path);
        let (_, name) = crate::plugins::cargo_package(&root)?;
        let version = crate::plugins::local_registry::package_version(&root)?;
        if app.native.is_none() {
            let root = app.root.join("rust");
            if !root.exists() {
                tx.track_created_dir(&root);
            }
            crate::project::create::rust_crate(&app)?;
        }
        let local_rust = app.native.as_ref().map_or_else(
            || app.root.join("rust"),
            |native| app.root.join(&native.path),
        );
        let manifest = local_rust.join("Cargo.toml");
        tx.track_file(&manifest)?;
        let mut document = fs::read_to_string(&manifest)?.parse::<DocumentMut>()?;
        let mut spec = InlineTable::new();
        spec.insert("version", Value::from(version));
        spec.insert("registry", Value::from("impasto"));
        document["dependencies"][&name] = Item::Value(Value::InlineTable(spec));
        crate::plugins::write(&manifest, &document.to_string())?;
    }
    let app = if plugin {
        crate::project::app::App::for_plugin(app.root)?
    } else {
        crate::project::app::App::load(&app.root)?
    };
    crate::project::sync::sync(&app, None)?;
    tx.commit();
    Ok(())
}
