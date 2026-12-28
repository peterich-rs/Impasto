use crate::{
    platforms::android::watch as android_watch,
    project::app::App,
    project::toolchain,
    workflow::build::{self, BuildOptions},
    workflow::dev::{self, Delivery, Event, Running, Target},
    workflow::ide_protocol::{IDE_PROTOCOL_VERSION, IdeEvent, MachineSink},
};
use anyhow::{Context, Result};
use std::{
    fs,
    io::IsTerminal,
    path::Path,
    process::{Command, Stdio},
    sync::mpsc,
};

pub struct RunOptions {
    pub device: Option<String>,
    pub release: bool,
    pub verbose: bool,
    pub trace: bool,
    pub no_watch: bool,
    pub devtools: bool,
    pub machine: bool,
    pub defines: Vec<String>,
}

pub fn run_in(project_root: &Path, options: RunOptions, flavor: Option<&str>) -> Result<()> {
    anyhow::ensure!(
        !options.devtools || std::env::var("IMPASTO_DEVTOOLS").as_deref() != Ok("0"),
        "--devtools requires the DevTools agent to be enabled"
    );
    let sink = if options.machine {
        MachineSink::stdout()
    } else {
        MachineSink::disabled()
    };
    sink.emit(&IdeEvent::Connected {
        protocol_version: IDE_PROTOCOL_VERSION,
        cli_version: env!("CARGO_PKG_VERSION").to_owned(),
    });
    let app = App::in_dir_flavor(project_root, flavor)?;
    let device = options
        .device
        .as_deref()
        .unwrap_or(if cfg!(target_os = "macos") {
            "macos"
        } else {
            "android"
        });
    let watch = !options.release && !options.no_watch;
    let script_mode = if options.release {
        crate::workflow::request::ScriptMode::Release
    } else if watch {
        crate::workflow::request::ScriptMode::Development
    } else {
        crate::workflow::request::ScriptMode::Debug
    };
    let settings = BuildOptions {
        debug: !options.release,
        script_mode,
        hot: watch.then(Default::default),
        verbose: options.verbose,
        trace: options.trace,
        defines: build::pack_defines(&options.defines)?,
    };
    if device == "ios" || device.starts_with("ios:") {
        return crate::platforms::ios::run(
            app,
            &settings,
            device.strip_prefix("ios:"),
            watch,
            options.devtools,
            &sink,
        );
    }
    if device == "ohos" || device.starts_with("ohos:") {
        let serial = crate::platforms::ohos::hdc::resolve_serial(device.strip_prefix("ohos:"))?;
        let artifact = crate::platforms::ohos::hvigor::build(
            &app,
            &settings,
            crate::platforms::ohos::hvigor::OhosArtifactKind::Hap,
        )?;
        crate::platforms::ohos::hdc::install_and_launch(
            &serial,
            &artifact.path,
            &app.ohos_bundle_name(),
            None,
            options.verbose,
        )?;
        sink.emit(&IdeEvent::AppStarted {
            app_id: app.name,
            platform: "ohos".to_owned(),
            artifact: artifact.path,
        });
        return Ok(());
    }
    if device != "macos" {
        let serial = if device == "android" {
            crate::diagnostics::devtools::android_serial()?
        } else {
            device.to_owned()
        };
        let target = Android { serial };
        if watch {
            return dev::run(&target, app, &settings, options.devtools, &sink);
        }
        let (artifact, _) = target.deploy(&app, &settings, options.devtools, None)?;
        sink.emit(&IdeEvent::AppStarted {
            app_id: app.name,
            platform: "android".to_owned(),
            artifact: artifact.path,
        });
        return Ok(());
    }
    if watch {
        #[cfg(unix)]
        return dev::run(&Macos, app, &settings, options.devtools, &sink);
        #[cfg(not(unix))]
        anyhow::bail!("macOS development sessions require Unix");
    }
    let application = build::macos(&app, &settings)?;
    let mut command = macos_command(&app, &application.path, options.trace)?;
    command.stdin(Stdio::null());
    if !std::io::stdout().is_terminal() {
        command.stdout(Stdio::null());
    }
    if !std::io::stderr().is_terminal() {
        command.stderr(Stdio::null());
    }
    eprintln!("impasto: Launching {} (macOS)...", app.name);
    toolchain::log_command(&command, options.verbose);
    let child = command.spawn()?;
    sink.emit(&IdeEvent::AppStarted {
        app_id: app.name,
        platform: "macos".to_owned(),
        artifact: application.path,
    });
    if options.devtools {
        crate::diagnostics::devtools::launch_native(Some(&child.id().to_string()))?;
    }
    Ok(())
}

#[cfg(unix)]
struct Macos;

#[cfg(unix)]
impl Target for Macos {
    fn platform(&self) -> &'static str {
        "macos"
    }

    fn launch(
        &self,
        app: &App,
        options: &BuildOptions,
        events: &mpsc::Sender<Event>,
        attach: bool,
    ) -> Result<Running> {
        use std::os::unix::{
            fs::PermissionsExt,
            net::{UnixListener, UnixStream},
        };

        let artifact = build::macos(app, options)?;
        let directory = tempfile::Builder::new().prefix("ip-").tempdir_in("/tmp")?;
        fs::set_permissions(directory.path(), fs::Permissions::from_mode(0o700))?;
        let path = directory.path().join("dev.sock");
        let listener = UnixListener::bind(&path)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        let wake = path.clone();
        let token = dev::token()?;
        let app_id = app.name.clone();
        let channel = dev::Channel::start(
            move || {
                listener
                    .accept()
                    .map(|(stream, _)| dev::Stream::Unix(stream))
                    .map_err(Into::into)
            },
            Some(Box::new(move || {
                let _ = UnixStream::connect(wake);
                drop(directory);
            })),
            token.clone(),
            app_id.clone(),
            events.clone(),
        )?;
        let mut command = macos_command(app, &artifact.path, options.trace)?;
        command
            .env("IMPASTO_DEV_SOCKET", path)
            .env("IMPASTO_DEV_SESSION", token)
            .env("IMPASTO_DEV_APP_ID", app_id)
            .env(
                "IMPASTO_DEV_VERBOSE",
                if options.verbose { "1" } else { "0" },
            );
        eprintln!("impasto: Launching {} (macOS)...", app.name);
        toolchain::log_command(&command, options.verbose);
        let child = command.spawn()?;
        let pid = child.id();
        let child = dev::Child::wait(child, events.clone())?;
        if attach {
            crate::diagnostics::devtools::launch_native(Some(&pid.to_string()))?;
        }
        Ok(Running {
            manifest: artifact.plugin_manifest,
            source: fs::read_to_string(artifact.path.join("Contents/Resources/app.js")).ok(),
            artifact: artifact.path,
            channel: Delivery::Socket(channel),
            child: Some(child),
        })
    }
}

fn macos_command(app: &App, application: &Path, trace: bool) -> Result<Command> {
    let mut command = Command::new(application.join("Contents/MacOS/impasto"));
    command.current_dir(&app.root);
    if trace {
        command.env("IMPASTO_TRACE", "1");
    }
    command.env("IMPASTO_DEVTOOLS_APP_NAME", &app.name);
    command.env("IMPASTO_DEVTOOLS_PROJECT", &app.root);
    command.env("IMPASTO_DEVTOOLS_FRAMEWORK", toolchain::framework()?);
    command.env(
        "IMPASTO_DEVTOOLS_SOURCE_MAP",
        application.join("Contents/Resources/app.js.map"),
    );
    Ok(command)
}

struct Android {
    serial: String,
}

impl Android {
    fn command(&self) -> Command {
        android_watch::adb(&self.serial)
    }

    fn deploy(
        &self,
        app: &App,
        options: &BuildOptions,
        attach: bool,
        token: Option<&str>,
    ) -> Result<(build::PlatformArtifact, String)> {
        let artifact = build::apk(app, options)?;
        let package = app.android_id();
        let mut install = self.command();
        install.args(["install", "-r"]).arg(&artifact.path);
        let step = toolchain::Step::start(format!("Installing Android APK on {}", self.serial));
        toolchain::run_verbose(install, "Install APK", options.verbose)?;
        step.finish();
        let resolved = self
            .command()
            .args([
                "shell",
                "cmd",
                "package",
                "resolve-activity",
                "--brief",
                "-a",
                "android.intent.action.MAIN",
                "-c",
                "android.intent.category.LAUNCHER",
                "-p",
                &package,
            ])
            .output()?;
        let output = String::from_utf8(resolved.stdout)?;
        let activity = output
            .lines()
            .last()
            .map(str::trim)
            .filter(|activity| {
                resolved.status.success()
                    && activity
                        .split_once('/')
                        .is_some_and(|(name, class)| name == package && !class.is_empty())
            })
            .with_context(|| format!("Could not find the Android launcher entry for {package}"))?;
        if options.debug {
            android_watch::configure_session(&self.serial, &package, token, options.verbose)?;
        }
        let config = if options.debug {
            crate::diagnostics::devtools::device_config()?
        } else {
            None
        };
        if let Some((port, token)) = &config {
            crate::diagnostics::devtools::configure_android(
                &|| self.command(),
                &package,
                *port,
                token,
            )?;
        }
        let mut start = self.command();
        start.args(["shell", "am", "start", "-S", "-n", activity]);
        let step =
            toolchain::Step::start(format!("Launching Android application on {}", self.serial));
        toolchain::run_verbose(start, "Launch the Android application", options.verbose)?;
        step.finish();
        if let Some(config) = config {
            let id = crate::diagnostics::devtools::register_device(
                impasto::diagnostics::devtools_protocol::DeviceKind::Android,
                &self.serial,
                &package,
                config,
                &app.root,
                &app.build_dir().join("android/bundle/debug"),
            )?;
            if attach {
                crate::diagnostics::devtools::launch_native(Some(&id))?;
            }
        }
        Ok((artifact, activity.to_owned()))
    }
}

impl Target for Android {
    fn platform(&self) -> &'static str {
        "android"
    }

    fn launch(
        &self,
        app: &App,
        options: &BuildOptions,
        events: &mpsc::Sender<Event>,
        attach: bool,
    ) -> Result<Running> {
        let token = dev::token()?;
        let (artifact, activity) = self.deploy(app, options, attach, Some(&token))?;
        let serial = self.serial.clone();
        let package = app.android_id();
        let channel = if android_watch::uses_file_transport() {
            eprintln!("impasto: Using the file debug channel with a custom ADB server");
            Delivery::Files(Box::new(android_watch::Files::new(serial, package, token)))
        } else {
            let app_id = package.clone();
            let mut attempts = 0;
            Delivery::Socket(dev::Channel::start(
                move || {
                    let result = android_watch::open(&serial, &package);
                    if result.is_ok() {
                        attempts = 0;
                    } else {
                        attempts += 1;
                        if attempts % 4 == 0 {
                            let running = android_watch::adb(&serial)
                                .args(["shell", "pidof", &package])
                                .output()
                                .is_ok_and(|output| {
                                    output.status.success() && !output.stdout.is_empty()
                                });
                            if !running {
                                let _ = android_watch::adb(&serial)
                                    .args(["shell", "am", "start", "-n", &activity])
                                    .stdout(Stdio::null())
                                    .stderr(Stdio::null())
                                    .status();
                            }
                        }
                    }
                    result
                },
                None,
                token,
                app_id,
                events.clone(),
            )?)
        };
        let script_path = artifact
            .packaged_script
            .clone()
            .unwrap_or_else(|| app.build_dir().join("android/bundle/debug/app.js"));
        Ok(Running {
            manifest: artifact.plugin_manifest,
            source: fs::read_to_string(script_path).ok(),
            artifact: artifact.path,
            channel,
            child: None,
        })
    }
}
