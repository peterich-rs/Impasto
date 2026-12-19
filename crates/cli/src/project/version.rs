//! Template version markers and legacy project detection.
#![allow(
    dead_code,
    reason = "public stamp/detection API used by migrate and diagnostics"
)]

use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use super::app::App;

/// Current generated native project template version.
pub const CURRENT_TEMPLATE_VERSION: u32 = 1;

const MARKER_PREFIX: &str = "impasto-template-version:";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectVersionStamp {
    pub android: Option<u32>,
    pub ios: Option<u32>,
    pub macos: Option<u32>,
}

/// Inspect generated native platform files under `app.root` and infer each
/// platform's template version (`0` for legacy v0 templates, `1` for current).
pub fn detect_project_versions(app: &App) -> Result<ProjectVersionStamp> {
    Ok(ProjectVersionStamp {
        android: detect_android_version(&app.root)?,
        ios: detect_darwin_version(&app.root, "ios")?,
        macos: detect_darwin_version(&app.root, "macos")?,
    })
}

pub fn detect_android_version(root: &Path) -> Result<Option<u32>> {
    let settings_path = root.join("android/settings.gradle.kts");
    let app_gradle_path = root.join("android/app/build.gradle.kts");
    let settings = read_optional(&settings_path)?;
    let app_gradle = read_optional(&app_gradle_path)?;
    if settings.is_none() && app_gradle.is_none() {
        return Ok(None);
    }

    if let Some(version) = settings
        .as_deref()
        .and_then(parse_marker_version)
        .or_else(|| app_gradle.as_deref().and_then(parse_marker_version))
    {
        return Ok(Some(version));
    }

    let settings_text = settings.as_deref().unwrap_or("");
    let app_text = app_gradle.as_deref().unwrap_or("");

    let is_v0_settings = settings_text.contains("settings-plugins.settings.gradle.kts");
    let is_v0_app = app_text.contains("CargoImpasto") || app_text.contains("impastoCargo");
    if is_v0_settings || is_v0_app {
        return Ok(Some(0));
    }

    let is_v1_settings = settings_text.contains("id(\"dev.impasto.plugin-loader\")");
    let is_v1_app = app_gradle.is_none() || app_text.contains("id(\"dev.impasto.android\")");
    if is_v1_settings && is_v1_app {
        return Ok(Some(CURRENT_TEMPLATE_VERSION));
    }

    Ok(None)
}

pub fn detect_darwin_version(root: &Path, platform: &str) -> Result<Option<u32>> {
    let pbx_path = root.join(platform).join("Runner.xcodeproj/project.pbxproj");
    let Some(pbx) = read_optional(&pbx_path)? else {
        return Ok(None);
    };

    if let Some(version) = parse_marker_version(&pbx) {
        return Ok(Some(version));
    }
    if pbx.contains("Copy Impasto resources") {
        return Ok(Some(0));
    }
    if pbx.contains("Impasto Assemble") && pbx.contains("Impasto Embed Resources") {
        return Ok(Some(CURRENT_TEMPLATE_VERSION));
    }

    Ok(None)
}

fn parse_marker_version(text: &str) -> Option<u32> {
    for line in text.lines() {
        let Some(pos) = line.find(MARKER_PREFIX) else {
            continue;
        };
        let rest = line[pos + MARKER_PREFIX.len()..].trim();
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        if let Ok(version) = digits.parse::<u32>() {
            return Some(version);
        }
    }
    None
}

fn read_optional(path: &Path) -> Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(content) => Ok(Some(content)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("Read {}", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_v0_and_v1_android_and_darwin_templates() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        fs::create_dir_all(root.join("src"))?;
        fs::write(root.join("src/main.tsx"), "")?;
        fs::write(
            root.join("app.toml"),
            "name = \"ver-test\"\nversion = \"0.1.0\"\ntargets = [\"android\", \"ios\", \"macos\"]\n",
        )?;

        // Empty native folders -> all None
        let app = App::load(root)?;
        assert_eq!(
            detect_project_versions(&app)?,
            ProjectVersionStamp::default()
        );

        // v0 legacy markers
        fs::create_dir_all(root.join("android/app"))?;
        fs::write(
            root.join("android/settings.gradle.kts"),
            "apply(from = generated.resolve(\"settings-plugins.settings.gradle.kts\"))\n",
        )?;
        fs::write(
            root.join("android/app/build.gradle.kts"),
            "abstract class CargoImpasto : DefaultTask() {}\n",
        )?;
        fs::create_dir_all(root.join("ios/Runner.xcodeproj"))?;
        fs::write(
            root.join("ios/Runner.xcodeproj/project.pbxproj"),
            "name = \"Copy Impasto resources\";\n",
        )?;
        fs::create_dir_all(root.join("macos/Runner.xcodeproj"))?;
        fs::write(
            root.join("macos/Runner.xcodeproj/project.pbxproj"),
            "name = \"Impasto Assemble\";\nname = \"Impasto Embed Resources\";\n",
        )?;
        assert_eq!(
            detect_project_versions(&app)?,
            ProjectVersionStamp {
                android: Some(0),
                ios: Some(0),
                macos: Some(1),
            }
        );

        // Upgrade android & ios to v1
        fs::write(
            root.join("android/settings.gradle.kts"),
            "plugins {\n    id(\"dev.impasto.plugin-loader\")\n}\n",
        )?;
        fs::write(
            root.join("android/app/build.gradle.kts"),
            "plugins {\n    id(\"dev.impasto.android\")\n}\n",
        )?;
        fs::write(
            root.join("ios/Runner.xcodeproj/project.pbxproj"),
            "// impasto-template-version: 1\n",
        )?;
        assert_eq!(
            detect_project_versions(&app)?,
            ProjectVersionStamp {
                android: Some(1),
                ios: Some(1),
                macos: Some(1),
            }
        );
        Ok(())
    }
}
