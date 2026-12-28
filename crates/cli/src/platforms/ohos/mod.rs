pub(crate) mod cargo;
pub(crate) mod hdc;
pub(crate) mod hvigor;

use anyhow::{Result, bail};

/// Default minimum OpenHarmony / HarmonyOS NEXT API level for new projects and verification HAPs.
pub const DEFAULT_OHOS_MIN_API: u32 = 12;

/// Map an integer OpenHarmony / HarmonyOS NEXT API level (`12..=26`) to the canonical
/// `compatibleSdkVersion` string required by Hvigor (e.g. `12 -> "5.0.0(12)"`).
pub fn format_compatible_sdk_version(api: u32) -> Result<String> {
    let prefix = match api {
        12 => "5.0.0",
        13 => "5.0.1",
        14 => "5.0.2",
        15 => "5.0.3",
        16 => "5.0.4",
        17 => "5.0.5",
        18 => "5.1.0",
        19 => "5.1.1",
        20 => "6.0.0",
        21 => "6.0.1",
        22..=25 => "6.1.0",
        26..=30 => "7.0.0",
        other => {
            bail!(
                "Unsupported HarmonyOS min_api_version {other}; expected API 12 or newer (HarmonyOS NEXT)"
            )
        }
    };
    Ok(format!("{prefix}({api})"))
}

#[cfg(test)]
mod tests {
    use super::{DEFAULT_OHOS_MIN_API, format_compatible_sdk_version};

    #[test]
    fn formats_canonical_harmonyos_sdk_versions() {
        assert_eq!(DEFAULT_OHOS_MIN_API, 12);
        assert_eq!(
            format_compatible_sdk_version(12).ok().as_deref(),
            Some("5.0.0(12)")
        );
        assert_eq!(
            format_compatible_sdk_version(13).ok().as_deref(),
            Some("5.0.1(13)")
        );
        assert_eq!(
            format_compatible_sdk_version(15).ok().as_deref(),
            Some("5.0.3(15)")
        );
        assert_eq!(
            format_compatible_sdk_version(18).ok().as_deref(),
            Some("5.1.0(18)")
        );
        assert_eq!(
            format_compatible_sdk_version(20).ok().as_deref(),
            Some("6.0.0(20)")
        );
        assert_eq!(
            format_compatible_sdk_version(21).ok().as_deref(),
            Some("6.0.1(21)")
        );
        assert!(format_compatible_sdk_version(11).is_err());
    }
}
