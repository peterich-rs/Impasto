//! HarmonyOS Device Connector (`hdc`) discovery, deployment, port forwarding, and launch.

use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail, ensure};

use crate::project::toolchain;

use super::cargo::locate_ohos_sdk;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OhosDevice {
    pub(crate) serial: String,
    pub(crate) model: String,
    pub(crate) api_version: String,
}

/// Locate the `hdc` binary from `HDC_PATH`, the discovered OHOS SDK, or `PATH`.
pub fn locate_hdc() -> Option<PathBuf> {
    if let Some(raw) = env::var_os("HDC_PATH").filter(|v| !v.is_empty()) {
        let p = PathBuf::from(raw);
        if p.is_file() {
            return Some(p);
        }
    }
    if let Ok(sdk) = locate_ohos_sdk(None) {
        let bin = sdk
            .join("toolchains")
            .join(if cfg!(windows) { "hdc.exe" } else { "hdc" });
        if bin.is_file() {
            return Some(bin);
        }
    }
    let path = env::var_os("PATH")?;
    let name = if cfg!(windows) { "hdc.exe" } else { "hdc" };
    env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
}

pub(crate) fn hdc_command(serial: &str) -> Result<Command> {
    let hdc = locate_hdc()
        .context("hdc not found. Install DevEco Studio OpenHarmony toolchains or set HDC_PATH.")?;
    let mut cmd = Command::new(hdc);
    cmd.args(["-t", serial]);
    Ok(cmd)
}

/// List connected HarmonyOS devices with model and API level.
pub(crate) fn devices() -> Result<Vec<OhosDevice>> {
    let hdc = locate_hdc().context("hdc not found")?;
    let output = Command::new(&hdc)
        .args(["list", "targets"])
        .output()
        .context("Run hdc list targets")?;
    ensure!(
        output.status.success(),
        "hdc list targets failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let serials = parse_targets(&String::from_utf8_lossy(&output.stdout));
    let mut results = Vec::with_capacity(serials.len());
    for serial in serials {
        let model =
            query_param(&hdc, &serial, "const.product.model").unwrap_or_else(|| serial.clone());
        let api_version =
            query_param(&hdc, &serial, "const.ohos.apiversion").unwrap_or_else(|| "?".to_owned());
        results.push(OhosDevice {
            serial,
            model,
            api_version,
        });
    }
    Ok(results)
}

fn query_param(hdc: &Path, serial: &str, key: &str) -> Option<String> {
    let output = Command::new(hdc)
        .args(["-t", serial, "shell", "param", "get", key])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (!text.is_empty()).then_some(text)
}

pub(crate) fn parse_targets(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.eq_ignore_ascii_case("[Empty]"))
        .map(str::to_owned)
        .collect()
}

pub(crate) fn resolve_serial(requested: Option<&str>) -> Result<String> {
    if let Some(serial) = requested.filter(|s| !s.is_empty()) {
        return Ok(serial.to_owned());
    }
    let found = devices()?;
    match found.as_slice() {
        [] => bail!("No HarmonyOS device found via `hdc list targets`"),
        [only] => Ok(only.serial.clone()),
        _ => bail!(
            "Multiple HarmonyOS devices connected; pass `-d ohos:<serial>` (run `impasto devices`)"
        ),
    }
}

pub(crate) fn install_and_launch(
    serial: &str,
    hap: &Path,
    bundle_name: &str,
    dev_token: Option<&str>,
    verbose: bool,
) -> Result<()> {
    let mut install = hdc_command(serial)?;
    install.args(["install", "-r"]).arg(hap);
    let step = toolchain::Step::start(format!("Installing OHOS HAP on {serial}"));
    toolchain::run_verbose(install, "Install OHOS HAP", verbose)?;
    step.finish();

    let mut launch = hdc_command(serial)?;
    launch.args([
        "shell",
        "aa",
        "start",
        "-a",
        "EntryAbility",
        "-b",
        bundle_name,
    ]);
    if let Some(token) = dev_token {
        launch.args(["--ps", "impastoDevToken", token]);
        if verbose {
            launch.args(["--ps", "impastoDevVerbose", "1"]);
        }
    }
    let step = toolchain::Step::start(format!("Launching {bundle_name} on {serial}"));
    toolchain::run_verbose(launch, "Launch OHOS EntryAbility", verbose)?;
    step.finish();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::parse_targets;

    #[test]
    fn parses_hdc_target_list_and_skips_empty_marker() {
        assert!(parse_targets("[Empty]\n").is_empty());
        assert_eq!(
            parse_targets("22M0224326002062\n\n127.0.0.1:5555\n"),
            vec!["22M0224326002062", "127.0.0.1:5555"]
        );
    }
}
