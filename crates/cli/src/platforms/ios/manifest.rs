use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use super::require_output;
use crate::project::app::App;
use crate::project::ios_config::IosConfig;
use crate::project::toolchain;
use crate::workflow::build::escape_xml;

pub(crate) fn bundle_id(app: &App) -> String {
    app.ios
        .bundle_id
        .clone()
        .unwrap_or_else(|| format!("dev.impasto.{}", app.name.replace('_', "-")))
}

pub(super) fn swift_sources(directory: &Path) -> Result<Vec<PathBuf>> {
    let mut files = fs::read_dir(directory)?
        .map(|result| result.map(|entry| entry.path()))
        .collect::<std::io::Result<Vec<_>>>()?;
    files.retain(|path| path.extension().and_then(|part| part.to_str()) == Some("swift"));
    files.sort();
    Ok(files)
}

pub(crate) fn verify_runner_privacy(
    plist: &Path,
    keys: &std::collections::BTreeSet<String>,
) -> Result<()> {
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

#[allow(dead_code, reason = "removed in PR 9 ios info_plist unification")]
pub(crate) fn verify_runner_entitlements(
    plist: &Path,
    keys: &std::collections::BTreeSet<String>,
) -> Result<()> {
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

pub(super) fn plist_json(path: &Path) -> Result<Value> {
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

pub(super) fn write_entitlements(project: &Path, config: &IosConfig) -> Result<String> {
    if config.associated_domains.is_empty() && config.entitlements.is_empty() {
        return Ok(String::new());
    }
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
    fs::write(project.join("Impasto.entitlements"), plist_xml(&entries))?;
    Ok(format!(
        "CODE_SIGN_ENTITLEMENTS = \"{}\"\n",
        project.join("Impasto.entitlements").display()
    ))
}

pub(crate) fn plist_xml(entries: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\"><dict>{entries}</dict></plist>\n"
    )
}

pub(super) fn configured_url_types(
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
    let mut existing = std::collections::BTreeSet::new();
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

pub(crate) fn app_plist(app: &App, host: &Path) -> Result<String> {
    let mut plist = fs::read_to_string(host.join("template/Info.plist"))?;
    plist = plist.replace("@DISPLAY_NAME@", &escape_xml(&app.name));
    plist = plist.replace("<!-- @URL_TYPES@ -->", "");
    plist = plist.replace("<!-- @USAGE_DESCRIPTIONS@ -->", "");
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
