use std::collections::BTreeMap;
#[cfg(target_os = "macos")]
use std::fs;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail};
use serde::Deserialize;
#[cfg(target_os = "macos")]
use serde_json::Value;

use super::{bundle_id, require_output, watch};
use crate::project::app::App;
use crate::project::ios_config::IosPlatform;
use crate::project::toolchain;
use crate::workflow::build::BuildOptions;

#[derive(Deserialize)]
struct SimulatorList {
    devices: BTreeMap<String, Vec<Simulator>>,
}

#[derive(Deserialize)]
pub(crate) struct Simulator {
    pub(crate) udid: String,
    pub(crate) state: String,
    #[cfg(target_os = "macos")]
    pub(crate) name: String,
}

pub(super) enum RunDevice {
    Physical(String),
    Simulator(Simulator),
}

pub(crate) fn simulators() -> Result<Vec<Simulator>> {
    let output = Command::new("xcrun")
        .args(["simctl", "list", "devices", "available", "--json"])
        .output()
        .context("Start simctl")?;
    let list: SimulatorList =
        serde_json::from_str(&require_output(output, "List available iOS simulators")?)?;
    Ok(list
        .devices
        .into_iter()
        .rev()
        .filter(|(runtime, _)| runtime.starts_with("com.apple.CoreSimulator.SimRuntime.iOS-"))
        .flat_map(|(_, devices)| devices)
        .collect())
}

#[cfg(target_os = "macos")]
#[derive(Debug)]
pub(crate) struct PhysicalDevice {
    pub(crate) identifier: String,
    pub(crate) udid: String,
    pub(crate) name: String,
}

#[cfg(target_os = "macos")]
pub(crate) fn physical_devices() -> Result<Vec<PhysicalDevice>> {
    let scratch = tempfile::tempdir()?;
    let path = scratch.path().join("devices.json");
    let output = Command::new("xcrun")
        .args([
            "devicectl",
            "list",
            "devices",
            "--timeout",
            "3",
            "--json-output",
        ])
        .arg(&path)
        .output()
        .context("Start devicectl")?;
    require_output(output, "List iOS devices")?;
    let data: Value = serde_json::from_slice(&fs::read(path)?)?;
    let devices = data["result"]["devices"]
        .as_array()
        .context("Missing devicectl device list")?;
    Ok(devices
        .iter()
        .filter_map(|device| {
            let platform = device
                .pointer("/hardwareProperties/platform")
                .and_then(Value::as_str);
            if platform.is_some_and(|platform| !matches!(platform, "iOS" | "iPadOS")) {
                return None;
            }
            let identifier = device["identifier"].as_str()?.to_owned();
            Some(PhysicalDevice {
                udid: device
                    .pointer("/hardwareProperties/udid")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                name: device
                    .pointer("/deviceProperties/name")
                    .and_then(Value::as_str)
                    .unwrap_or(&identifier)
                    .to_owned(),
                identifier,
            })
        })
        .collect())
}

pub(super) fn choose_device(requested: Option<&str>) -> Result<RunDevice> {
    if let Some(id) = requested
        && (id.is_empty()
            || !id
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() || byte == b'-')
            || id.starts_with('-'))
    {
        bail!("Use -d ios:<UDID> to select an available iOS device");
    }
    let mut simulators = simulators()?.into_iter();
    if let Some(id) = requested {
        if let Some(device) = simulators.find(|device| device.udid.eq_ignore_ascii_case(id)) {
            return Ok(RunDevice::Simulator(device));
        }
        let probe = Command::new("xcrun")
            .args(["devicectl", "device", "info", "details", "--device", id])
            .output()
            .context("Start devicectl")?;
        require_output(probe, "Check iOS device availability")?;
        return Ok(RunDevice::Physical(id.to_owned()));
    }
    let devices: Vec<_> = simulators.collect();
    let mut booted = devices.iter().filter(|device| device.state == "Booted");
    let preferred = booted.next().map(|device| device.udid.as_str());
    if booted.next().is_some() {
        bail!("Multiple iOS simulators are running. Select one with -d ios:<UDID>");
    }
    let preferred = preferred.map(str::to_owned);
    let selected = devices
        .into_iter()
        .find(|device| preferred.as_ref().is_none_or(|id| *id == device.udid))
        .context("No iOS simulator found. Install an iOS runtime in Xcode or select a device with -d ios:<UDID>")?;
    Ok(RunDevice::Simulator(selected))
}

impl RunDevice {
    pub(super) fn platform(&self) -> IosPlatform {
        match self {
            Self::Simulator(_) => IosPlatform::Simulator,
            Self::Physical(_) => IosPlatform::Device,
        }
    }

    pub(super) fn ready(&self) -> Result<()> {
        if let Self::Simulator(device) = self {
            let mut command = Command::new("xcrun");
            command.args(["simctl", "bootstatus", &device.udid, "-b"]);
            toolchain::run(command, "Wait for the iOS simulator to boot")?;
        }
        Ok(())
    }

    pub(super) fn install_and_launch(
        &self,
        application: &Path,
        app: &App,
        options: &BuildOptions,
        development: Option<&watch::Launch<'_>>,
        attach: bool,
    ) -> Result<()> {
        let package = bundle_id(app);
        let mut install = Command::new("xcrun");
        let mut launch = Command::new("xcrun");
        let mut device_config = None;
        if options.debug {
            let (prefix, config) = match self {
                Self::Simulator(_) => {
                    let root = crate::diagnostics::devtools::discovery_root();
                    crate::diagnostics::devtools::private_dir(&root)?;
                    launch.env("SIMCTL_CHILD_IMPASTO_DEVTOOLS_DISCOVERY_DIR", root);
                    launch.env(
                        "SIMCTL_CHILD_IMPASTO_DEVTOOLS_SOURCE_MAP",
                        application.join("app.js.map"),
                    );
                    ("SIMCTL_CHILD", crate::diagnostics::devtools::config()?)
                }
                Self::Physical(_) => (
                    "DEVICECTL_CHILD",
                    crate::diagnostics::devtools::device_config()?,
                ),
            };
            if std::env::var("IMPASTO_DEVTOOLS").as_deref() == Ok("0") {
                launch.env(format!("{prefix}_IMPASTO_DEVTOOLS"), "0");
            }
            launch.env(format!("{prefix}_IMPASTO_DEVTOOLS_APP_NAME"), &app.name);
            launch.env(format!("{prefix}_IMPASTO_DEVTOOLS_PROJECT"), &app.root);
            launch.env(
                format!("{prefix}_IMPASTO_DEVTOOLS_FRAMEWORK"),
                toolchain::framework()?,
            );
            if let Some((port, token)) = config {
                launch.env(format!("{prefix}_IMPASTO_DEVTOOLS_PORT"), port.to_string());
                launch.env(format!("{prefix}_IMPASTO_DEVTOOLS_TOKEN"), &token);
                device_config = Some((port, token));
            }
        }
        match self {
            Self::Simulator(device) => {
                install.args(["simctl", "install", &device.udid]);
                launch.args(["simctl", "launch", "--terminate-running-process"]);
                if let Some(session) = development {
                    launch.env("SIMCTL_CHILD_IMPASTO_DEV_SESSION", session.token);
                    if let Some(address) = session.address {
                        launch.env("SIMCTL_CHILD_IMPASTO_DEV_ADDR", address.to_string());
                    }
                    launch.env("SIMCTL_CHILD_IMPASTO_DEV_APP_ID", &package);
                    if session.verbose {
                        launch.env("SIMCTL_CHILD_IMPASTO_DEV_VERBOSE", "1");
                    }
                }
                launch.args([&device.udid, &package]);
            }
            Self::Physical(udid) => {
                install.args(["devicectl", "device", "install", "app", "--device", udid]);
                launch = configure_physical(launch, udid, &package, development, true);
            }
        }
        install.arg(application);
        let verbose = development.is_some_and(|session| session.verbose);
        let step = toolchain::Step::start("Installing iOS application");
        toolchain::run_verbose(install, "Install the iOS application", verbose)?;
        step.finish();
        let needs_output = attach && matches!(self, Self::Simulator(_));
        let step = toolchain::Step::start("Launching iOS application");
        let output = if needs_output {
            toolchain::log_command(&launch, verbose);
            Some(require_output(
                launch.output()?,
                "Launch the iOS application",
            )?)
        } else {
            toolchain::run_verbose(launch, "Launch the iOS application", verbose)?;
            None
        };
        step.finish();
        let target = match self {
            Self::Physical(udid) => device_config
                .map(|config| {
                    crate::diagnostics::devtools::register_device(
                        impasto::diagnostics::devtools_protocol::DeviceKind::Ios,
                        udid,
                        &package,
                        config,
                        &app.root,
                        application,
                    )
                })
                .transpose()?,
            Self::Simulator(_) => output.as_deref().and_then(|text| {
                text.lines()
                    .find_map(|line| {
                        let (name, pid) = line.split_once(':')?;
                        (name.trim() == package)
                            .then_some(pid.trim())
                            .filter(|pid| pid.parse::<u32>().is_ok())
                    })
                    .map(str::to_owned)
            }),
        };
        if attach {
            crate::diagnostics::devtools::launch_native(Some(
                target
                    .as_deref()
                    .context("iOS DevTools session unavailable")?,
            ))?;
        }
        Ok(())
    }
}

#[cfg(target_os = "macos")]
pub(super) fn launch_physical(
    udid: &str,
    package: &str,
    development: &watch::Launch<'_>,
) -> Command {
    configure_physical(
        Command::new("xcrun"),
        udid,
        package,
        Some(development),
        false,
    )
}

pub(super) fn configure_physical(
    mut launch: Command,
    udid: &str,
    package: &str,
    development: Option<&watch::Launch<'_>>,
    terminate: bool,
) -> Command {
    launch.args(["devicectl", "device", "process", "launch", "--device", udid]);
    if terminate {
        launch.arg("--terminate-existing");
    }
    if let Some(session) = development {
        launch.env("DEVICECTL_CHILD_IMPASTO_DEV_SESSION", session.token);
        launch.env("DEVICECTL_CHILD_IMPASTO_DEV_APP_ID", package);
        if let Some(port) = session.port {
            launch.env("DEVICECTL_CHILD_IMPASTO_DEV_PORT", port.to_string());
        }
        if session.verbose {
            launch.env("DEVICECTL_CHILD_IMPASTO_DEV_VERBOSE", "1");
        }
        if session.files {
            launch.env("DEVICECTL_CHILD_IMPASTO_DEV_FILES", "1");
        }
    }
    launch.arg(package);
    launch
}
