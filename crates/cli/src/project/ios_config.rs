use std::collections::BTreeMap;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use serde::Deserialize;

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct IosConfig {
    pub(crate) bundle_id: Option<String>,
    pub(crate) build_number: Option<u32>,
    pub(crate) development_team: Option<String>,
    pub(crate) provisioning_profile: Option<String>,
    pub(crate) signing_certificate: Option<String>,
    #[serde(default)]
    pub(crate) url_schemes: Vec<String>,
    #[serde(default)]
    pub(crate) associated_domains: Vec<String>,
    #[serde(default)]
    pub(crate) usage_descriptions: BTreeMap<String, String>,
    #[serde(default)]
    pub(crate) entitlements: BTreeMap<String, bool>,
    #[serde(default)]
    pub(crate) device_families: Vec<u8>,
    pub(crate) privacy_manifest: Option<PathBuf>,
    pub(crate) launch_storyboard: Option<PathBuf>,
    #[serde(default)]
    pub(crate) share_window_state: bool,
    #[serde(default)]
    pub(crate) present_on_external_display: bool,
}

impl IosConfig {
    pub(crate) fn device_families(&self) -> impl Iterator<Item = &'static str> + '_ {
        let families: &[u8] = if self.device_families.is_empty() {
            &[1, 2]
        } else {
            &self.device_families
        };
        families
            .iter()
            .map(|family| if *family == 1 { "iphone" } else { "ipad" })
    }

    pub(crate) fn validate(&self) -> Result<()> {
        crate::app::validate_entitlements("ios", &self.entitlements)?;
        validate_bundle_id(self.bundle_id.as_deref()).context("Validate ios.bundle_id")?;
        if self.build_number == Some(0) {
            bail!("ios.build_number must be greater than zero");
        }
        if let Some(team) = &self.development_team
            && (team.len() != 10
                || !team
                    .bytes()
                    .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit()))
        {
            bail!("ios.development_team must contain 10 uppercase letters or digits");
        }
        if self.signing_certificate.is_some() && self.provisioning_profile.is_none() {
            bail!("ios.signing_certificate requires ios.provisioning_profile");
        }
        for (key, value) in [
            ("provisioning_profile", &self.provisioning_profile),
            ("signing_certificate", &self.signing_certificate),
        ] {
            if let Some(value) = value
                && (value.trim().is_empty()
                    || value.contains("//")
                    || value
                        .chars()
                        .any(|ch| ch.is_control() || matches!(ch, '$' | '"' | '\\')))
            {
                bail!("ios.{key} contains an invalid Xcode setting");
            }
        }
        for scheme in &self.url_schemes {
            if !scheme.starts_with(|c: char| c.is_ascii_alphabetic())
                || !scheme
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.'))
            {
                bail!("ios.url_schemes requires valid URL schemes");
            }
        }
        for domain in &self.associated_domains {
            if !associated_domain(domain) {
                bail!("ios.associated_domains contains an invalid entry: {domain}");
            }
        }
        for (key, text) in &self.usage_descriptions {
            if !key.starts_with("NS")
                || !key.ends_with("UsageDescription")
                || !key.bytes().all(|byte| byte.is_ascii_alphanumeric())
                || text.trim().is_empty()
                || text
                    .chars()
                    .any(|ch| ch.is_control() && !matches!(ch, '\t' | '\n' | '\r'))
            {
                bail!(
                    "ios.usage_descriptions entry {key} requires a valid UsageDescription key and a nonempty description"
                );
            }
        }
        if self
            .device_families
            .iter()
            .any(|family| !matches!(family, 1 | 2))
            || self.device_families.len() > 2
            || self
                .device_families
                .windows(2)
                .any(|pair| pair[0] == pair[1])
        {
            bail!("ios.device_families accepts 1 for iPhone and 2 for iPad, each at most once");
        }
        for (path, suffix, field) in [
            (&self.privacy_manifest, "xcprivacy", "privacy_manifest"),
            (&self.launch_storyboard, "storyboard", "launch_storyboard"),
        ] {
            if let Some(path) = path
                && path.extension() != Some(suffix.as_ref())
            {
                bail!("ios.{field} requires a .{suffix} file");
            }
        }
        Ok(())
    }
}

pub(crate) fn validate_bundle_id(id: Option<&str>) -> Result<()> {
    if let Some(id) = id
        && (!id.contains('.')
            || !id.split('.').all(|part| {
                !part.is_empty()
                    && part
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            }))
    {
        bail!("bundle_id must be dot-separated and use only ASCII letters, digits, and hyphens");
    }
    Ok(())
}

fn associated_domain(domain: &str) -> bool {
    let Some((service, host)) = domain.split_once(':') else {
        return false;
    };
    let host = match host.split_once("?mode=") {
        Some((host, "developer" | "managed" | "developer+managed")) => host,
        Some(_) => return false,
        None => host,
    };
    let host = host.strip_prefix("*.").unwrap_or(host);
    matches!(
        service,
        "applinks" | "webcredentials" | "activitycontinuation" | "appclips"
    ) && host.contains('.')
        && host.split('.').all(|part| {
            !part.is_empty()
                && !part.starts_with('-')
                && !part.ends_with('-')
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum IosPlatform {
    Device,
    Simulator,
}

impl IosPlatform {
    pub(crate) fn sdk(self) -> &'static str {
        match self {
            Self::Device => "iphoneos",
            Self::Simulator => "iphonesimulator",
        }
    }

    pub(crate) fn target(self) -> Result<(&'static str, &'static str)> {
        match (self, std::env::consts::ARCH) {
            (Self::Device, _) => Ok(("aarch64-apple-ios", "arm64")),
            (Self::Simulator, "aarch64") => Ok(("aarch64-apple-ios-sim", "arm64")),
            (Self::Simulator, "x86_64") => Ok(("x86_64-apple-ios", "x86_64")),
            (Self::Simulator, arch) => {
                bail!("iOS simulator builds do not support host architecture {arch}")
            }
        }
    }
}
