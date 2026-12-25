//! Unified Darwin `Info.plist`, entitlements, and privacy manifest helpers.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use super::require_output;
use crate::project::app::{App, MacWindowConfig};
use crate::project::ios_config::IosConfig;
use crate::project::toolchain;
use crate::workflow::build::escape_xml;

pub(crate) fn ios_bundle_id(app: &App) -> String {
    app.ios
        .bundle_id
        .clone()
        .unwrap_or_else(|| format!("dev.impasto.{}", app.name.replace('_', "-")))
}

pub(crate) fn swift_sources(directory: &Path) -> Result<Vec<PathBuf>> {
    let mut files = fs::read_dir(directory)?
        .map(|result| result.map(|entry| entry.path()))
        .collect::<std::io::Result<Vec<_>>>()?;
    files.retain(|path| path.extension().and_then(|part| part.to_str()) == Some("swift"));
    files.sort();
    Ok(files)
}

pub(crate) fn verify_runner_privacy(plist: &Path, keys: &BTreeSet<String>) -> Result<()> {
    if !keys.is_empty() {
        let document = plist_json(plist)?;
        for key in keys {
            if !document[key]
                .as_str()
                .is_some_and(|value| !value.trim().is_empty())
            {
                bail!(
                    "{} is missing usage description {key}, which a plugin requires",
                    plist.display()
                );
            }
        }
    }
    Ok(())
}

pub(crate) fn verify_runner_entitlements(plist: &Path, keys: &BTreeSet<String>) -> Result<()> {
    if !keys.is_empty() {
        let document = plist_json(plist)?;
        for key in keys {
            if document[key].as_bool() != Some(true) {
                bail!(
                    "{} is missing entitlement {key}, which a plugin requires",
                    plist.display()
                );
            }
        }
    }
    Ok(())
}

pub(crate) fn plist_json(path: &Path) -> Result<Value> {
    let output = Command::new("plutil")
        .args(["-convert", "json", "-o", "-", "--"])
        .arg(path)
        .output()?;
    let data = require_output(output, &format!("Read {}", path.display()))?;
    serde_json::from_str(&data).with_context(|| format!("Parse {}", path.display()))
}

pub(crate) fn write_privacy_manifest(
    template: &Path,
    custom: Option<&Path>,
    output: &Path,
) -> Result<()> {
    let Some(custom) = custom else {
        fs::copy(template, output)?;
        return Ok(());
    };
    let base = plist_json(template)?;
    let mut manifest = plist_json(custom)?;
    let manifest = manifest
        .as_object_mut()
        .context("The iOS privacy manifest must be a plist dictionary")?;
    for key in ["NSPrivacyTracking", "NSPrivacyCollectedDataTypes"] {
        manifest.entry(key).or_insert_with(|| base[key].clone());
    }
    let entries = manifest
        .entry("NSPrivacyAccessedAPITypes")
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .context("NSPrivacyAccessedAPITypes must be an array")?;
    let category_key = "NSPrivacyAccessedAPIType";
    let reason_key = "NSPrivacyAccessedAPITypeReasons";
    for required in base["NSPrivacyAccessedAPITypes"]
        .as_array()
        .context("The builtin iOS privacy manifest is incomplete")?
    {
        if let Some(entry) = entries
            .iter_mut()
            .find(|entry| entry[category_key] == required[category_key])
        {
            let reasons = entry
                .get_mut(reason_key)
                .and_then(Value::as_array_mut)
                .context(
                    "The iOS privacy manifest is missing the NSPrivacyAccessedAPITypeReasons array",
                )?;
            for reason in required[reason_key]
                .as_array()
                .context("The builtin iOS privacy manifest is incomplete")?
            {
                if !reasons.contains(reason) {
                    reasons.push(reason.clone());
                }
            }
        } else {
            entries.push(required.clone());
        }
    }
    let path = output.with_extension("json");
    fs::write(&path, serde_json::to_vec(manifest)?)?;
    let mut convert = Command::new("plutil");
    convert
        .args(["-convert", "xml1", "-o"])
        .arg(output)
        .arg("--")
        .arg(&path);
    let result = toolchain::run(convert, "Generate the iOS privacy manifest");
    let cleanup = fs::remove_file(path);
    result?;
    cleanup?;
    Ok(())
}

pub(crate) fn write_ios_entitlements(
    project: &Path,
    config: &IosConfig,
) -> Result<Option<PathBuf>> {
    if config.associated_domains.is_empty() && config.entitlements.is_empty() {
        return Ok(None);
    }
    fs::create_dir_all(project)?;
    let domains = config
        .associated_domains
        .iter()
        .map(|domain| format!("<string>{}</string>", escape_xml(domain)))
        .collect::<String>();
    let mut entries = String::new();
    if !domains.is_empty() {
        entries.push_str(&format!(
            "<key>com.apple.developer.associated-domains</key><array>{domains}</array>"
        ));
    }
    for (key, enabled) in &config.entitlements {
        entries.push_str(&format!("<key>{key}</key><{enabled}/>"));
    }
    let path = project.join("Impasto.entitlements");
    fs::write(&path, plist_xml(&entries))?;
    Ok(Some(path))
}

pub(crate) fn plist_xml(entries: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\"><dict>{entries}</dict></plist>\n"
    )
}

pub(crate) fn configured_url_types(
    source: &Path,
    schemes: &[String],
) -> Result<Option<Vec<plist::Value>>> {
    use plist::Value as P;
    if schemes.is_empty() {
        return Ok(None);
    }
    let document: plist::Dictionary = plist::from_file(source)?;
    let mut types = match document.get("CFBundleURLTypes") {
        Some(P::Array(existing)) => existing.clone(),
        Some(_) => bail!("CFBundleURLTypes must be an array of dictionaries"),
        None => Vec::new(),
    };
    let mut existing = BTreeSet::new();
    for entry in &types {
        let entry = entry
            .as_dictionary()
            .context("CFBundleURLTypes must be an array of dictionaries")?;
        if let Some(schemes) = entry.get("CFBundleURLSchemes") {
            let schemes = schemes
                .as_array()
                .context("CFBundleURLSchemes must be an array of strings")?;
            for scheme in schemes {
                existing.insert(
                    scheme
                        .as_string()
                        .context("CFBundleURLSchemes must be an array of strings")?
                        .to_ascii_lowercase(),
                );
            }
        }
    }
    let missing = schemes
        .iter()
        .filter(|scheme| existing.insert(scheme.to_ascii_lowercase()))
        .map(|scheme| P::String(scheme.clone()))
        .collect::<Vec<_>>();
    if missing.is_empty() {
        return Ok(None);
    }
    let mut entry = plist::Dictionary::new();
    entry.insert("CFBundleURLSchemes".to_owned(), P::Array(missing));
    types.push(P::Dictionary(entry));
    Ok(Some(types))
}

pub(crate) fn usage_descriptions_xml(descriptions: &BTreeMap<String, String>) -> String {
    let mut xml = String::new();
    for (key, description) in descriptions {
        use std::fmt::Write as _;
        let _ = writeln!(
            xml,
            "  <key>{}</key>\n  <string>{}</string>",
            escape_xml(key),
            escape_xml(description)
        );
    }
    xml
}

pub(crate) fn app_plist(app: &App, host: &Path) -> Result<String> {
    let mut plist = fs::read_to_string(host.join("template/Info.plist"))?;
    plist = plist.replace("@DISPLAY_NAME@", &escape_xml(&app.name));
    let url_types = if app.ios.url_schemes.is_empty() {
        String::new()
    } else {
        let schemes = app
            .ios
            .url_schemes
            .iter()
            .map(|scheme| format!("      <string>{}</string>", escape_xml(scheme)))
            .collect::<Vec<_>>()
            .join("\n");
        format!(
            "<key>CFBundleURLTypes</key>\n  <array>\n    <dict>\n      <key>CFBundleTypeRole</key>\n      <string>Editor</string>\n      <key>CFBundleURLSchemes</key>\n      <array>\n{schemes}\n      </array>\n    </dict>\n  </array>"
        )
    };
    plist = plist.replace("<!-- @URL_TYPES@ -->", &url_types);
    plist = plist.replace(
        "<!-- @USAGE_DESCRIPTIONS@ -->",
        &usage_descriptions_xml(&app.ios.usage_descriptions),
    );
    if app.ios.share_window_state {
        plist = plist.replace(
            "<!-- @SHARED_WINDOW_STATE@ -->",
            "<key>ImpastoSharedWindowState</key><true/>",
        );
    }
    if app.ios.present_on_external_display {
        plist = plist.replace(
            "<!-- @EXTERNAL_DISPLAY@ -->",
            "<key>ImpastoPresentOnExternalDisplay</key><true/>",
        );
    }
    Ok(plist)
}

pub(crate) fn window_plist_entries(
    window: &MacWindowConfig,
) -> impl Iterator<Item = (String, plist::Value)> {
    use plist::Value;
    [
        ("ImpastoWindowWidth", window.width.map(Value::Real)),
        ("ImpastoWindowHeight", window.height.map(Value::Real)),
        ("ImpastoWindowMinWidth", window.min_width.map(Value::Real)),
        ("ImpastoWindowMinHeight", window.min_height.map(Value::Real)),
        (
            "ImpastoWindowTitle",
            window.title.clone().map(Value::String),
        ),
        (
            "ImpastoWindowAutosaveName",
            window.autosave_name.clone().map(Value::String),
        ),
    ]
    .into_iter()
    .filter_map(|(key, value)| value.map(|value| (key.to_owned(), value)))
}

/// Prepare and verify the staged iOS `Info.plist` (branding, usage descriptions,
/// URL schemes, and background modes), writing compiled branding assets into `branding_dir`.
pub(crate) fn prepare_ios_info_plist(
    app: &App,
    sdk: &str,
    branding_dir: &Path,
    out_plist: &Path,
    background_modes: &BTreeSet<String>,
    usage_description_keys: &BTreeSet<String>,
) -> Result<Option<PathBuf>> {
    if branding_dir.exists() {
        fs::remove_dir_all(branding_dir)?;
    }
    let source = app.root.join("ios/Runner/Info.plist");
    let mut updates = plist::Dictionary::new();
    updates.extend(
        app.ios
            .usage_descriptions
            .iter()
            .map(|(key, text)| (key.clone(), plist::Value::String(text.clone()))),
    );
    if let Some(urls) = configured_url_types(&source, &app.ios.url_schemes)? {
        updates.insert("CFBundleURLTypes".to_owned(), plist::Value::Array(urls));
    }
    if !background_modes.is_empty() {
        let document = plist_json(&source)?;
        let configured = document.get("UIBackgroundModes");
        let mut modes = configured
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if configured.is_some_and(|value| !value.is_array()) {
            bail!("UIBackgroundModes must be an array of strings");
        }
        for mode in background_modes {
            if !modes
                .iter()
                .any(|existing| existing.as_str() == Some(mode.as_str()))
            {
                modes.push(Value::String(mode.clone()));
            }
        }
        updates.insert(
            "UIBackgroundModes".to_owned(),
            plist::Value::Array(
                modes
                    .into_iter()
                    .map(|mode| {
                        mode.as_str()
                            .map(|mode| plist::Value::String(mode.to_owned()))
                            .context("UIBackgroundModes must be an array of strings")
                    })
                    .collect::<Result<_>>()?,
            ),
        );
    }
    let brand = crate::project::branding::ios(app, sdk, branding_dir)?;
    crate::project::branding::record_product_files(branding_dir)?;
    let info_plist = crate::project::branding::write_info(&source, out_plist, app, brand, updates)?;
    verify_runner_privacy(
        info_plist.as_deref().unwrap_or(&source),
        usage_description_keys,
    )?;
    Ok(info_plist)
}

/// Prepare and verify the staged macOS `Info.plist` (branding, window config,
/// usage descriptions, and required entitlements), writing compiled branding assets into `branding_dir`.
pub(crate) fn prepare_macos_info_plist(
    app: &App,
    configuration: &str,
    branding_dir: &Path,
    out_plist: &Path,
    usage_description_keys: &BTreeSet<String>,
    required_entitlements: &BTreeSet<String>,
) -> Result<Option<PathBuf>> {
    if branding_dir.exists() {
        fs::remove_dir_all(branding_dir)?;
    }
    let entitlements_path = resolve_macos_entitlements_path(&app.root, configuration);
    verify_runner_entitlements(&entitlements_path, required_entitlements)?;
    let brand = crate::project::branding::macos(app, branding_dir)?;
    crate::project::branding::record_product_files(branding_dir)?;
    let source = app.root.join("macos/Runner/Info.plist");
    let descriptions = app
        .macos
        .usage_descriptions
        .iter()
        .map(|(key, description)| (key.clone(), plist::Value::String(description.clone())));
    let info_plist = crate::project::branding::write_info(
        &source,
        out_plist,
        app,
        brand,
        app.macos
            .window
            .iter()
            .flat_map(window_plist_entries)
            .chain(descriptions),
    )?;
    verify_runner_privacy(
        info_plist.as_deref().unwrap_or(&source),
        usage_description_keys,
    )?;
    Ok(info_plist)
}

fn resolve_macos_entitlements_path(app_root: &Path, configuration: &str) -> PathBuf {
    let runner = app_root.join("macos/Runner");
    let config_specific = if configuration.eq_ignore_ascii_case("Debug") {
        runner.join("DebugProfile.entitlements")
    } else {
        runner.join("Release.entitlements")
    };
    if config_specific.is_file() {
        config_specific
    } else {
        runner.join("Runner.entitlements")
    }
}
