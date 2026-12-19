//! Inspect local prerequisites and report fixes without invoking a build.

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::plugins::graph::TargetPlatform;
use crate::project::compat::CompatibilityManifest;
use crate::project::host_tools::{self, CheckStatus, ToolCheck};
use crate::project::sdk;

pub const DOCTOR_SCHEMA_VERSION: u32 = 1;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DoctorReport {
    pub schema_version: u32,
    pub platform: Option<String>,
    pub compat_schema_version: u32,
    pub cli_version: String,
    pub ok: bool,
    pub checks: Vec<ToolCheck>,
}

pub(crate) fn run(platform: Option<&str>, json: bool) -> Result<()> {
    let target = platform.map(TargetPlatform::parse).transpose()?;
    let compat = match sdk::locate_existing() {
        Some(resolved) => CompatibilityManifest::load_for_sdk(&resolved)?,
        None => CompatibilityManifest::embedded()?,
    };
    let checks = host_tools::check_environment(target, &compat);
    let report = build_report(target, &compat, checks);
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!("{}", format_text_report(&report));
    }
    Ok(())
}

fn build_report(
    platform: Option<TargetPlatform>,
    compat: &CompatibilityManifest,
    checks: Vec<ToolCheck>,
) -> DoctorReport {
    let ok = checks.iter().all(|check| {
        !matches!(
            check.status,
            CheckStatus::Missing | CheckStatus::Incompatible
        )
    });
    DoctorReport {
        schema_version: DOCTOR_SCHEMA_VERSION,
        platform: platform.map(|p| p.as_str().to_owned()),
        compat_schema_version: compat.schema_version,
        cli_version: sdk::CLI_VERSION.to_owned(),
        ok,
        checks,
    }
}

fn format_text_report(report: &DoctorReport) -> String {
    let mut lines = Vec::with_capacity(report.checks.len());
    for check in &report.checks {
        let label = match check.status {
            CheckStatus::Ok => "OK      ",
            CheckStatus::Warning => "WARN    ",
            CheckStatus::Missing => "MISSING ",
            CheckStatus::Incompatible => "INCOMPAT",
        };
        let detail = check.detail.as_deref().unwrap_or("");
        let fix = check.fix.as_deref().unwrap_or("");
        let message = match (detail.is_empty(), fix.is_empty()) {
            (false, true) => detail.to_owned(),
            (true, false) => fix.to_owned(),
            (false, false) => format!("{detail} — {fix}"),
            (true, true) => String::new(),
        };
        if message.is_empty() {
            lines.push(format!("{label} {}", check.name));
        } else {
            lines.push(format!("{label} {}  {message}", check.name));
        }
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_structured_doctor_json_report() -> Result<()> {
        let compat = CompatibilityManifest::embedded()?;
        let checks = vec![
            ToolCheck {
                name: "Impasto CLI".to_owned(),
                status: CheckStatus::Ok,
                detail: Some("0.1.0".to_owned()),
                fix: None,
            },
            ToolCheck {
                name: "Android NDK".to_owned(),
                status: CheckStatus::Missing,
                detail: None,
                fix: Some("Install NDK".to_owned()),
            },
        ];
        let report = build_report(Some(TargetPlatform::Android), &compat, checks);
        assert!(!report.ok);
        assert_eq!(report.schema_version, DOCTOR_SCHEMA_VERSION);
        assert_eq!(report.platform.as_deref(), Some("android"));
        assert_eq!(report.compat_schema_version, compat.schema_version);

        let value = serde_json::to_value(&report)?;
        assert_eq!(value["schemaVersion"], 1);
        assert_eq!(value["platform"], "android");
        assert_eq!(value["ok"], false);
        assert_eq!(value["checks"][0]["status"], "ok");
        assert_eq!(value["checks"][1]["status"], "missing");

        let rendered = format_text_report(&report);
        assert!(rendered.contains("OK       Impasto CLI  0.1.0"));
        assert!(rendered.contains("MISSING  Android NDK  Install NDK"));

        let ok_report = build_report(
            Some(TargetPlatform::Macos),
            &compat,
            vec![ToolCheck {
                name: "Rust".to_owned(),
                status: CheckStatus::Ok,
                detail: Some("rustc 1.85.0".to_owned()),
                fix: None,
            }],
        );
        assert!(ok_report.ok);
        Ok(())
    }
}
