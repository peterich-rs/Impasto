//! Inspect local prerequisites and report fixes without invoking a build.

use std::path::PathBuf;
use std::process::Command;

pub(crate) fn run() {
    check(
        "Impasto CLI",
        Some(crate::project::sdk::CLI_VERSION.to_owned()),
        "Install impasto-cli with `cargo binstall impasto-cli`",
    );
    let impasto_sdk = crate::project::sdk::locate_existing()
        .map(|sdk| format!("{} ({})", sdk.framework.display(), sdk.origin));
    check(
        "Impasto SDK",
        impasto_sdk,
        "Run `cargo impasto sdk install` or set IMPASTO_SDK",
    );
    check(
        "Rust",
        output("rustc", &["--version"]),
        "Install Rust from https://rustup.rs",
    );
    let targets = output("rustup", &["target", "list", "--installed"]).unwrap_or_default();
    let mut expected = vec!["aarch64-linux-android", "x86_64-linux-android"];
    if cfg!(target_os = "macos") {
        expected.extend(["aarch64-apple-ios", "aarch64-apple-ios-sim"]);
    }
    for target in expected {
        let installed = targets
            .split(" · ")
            .any(|line| line == target)
            .then_some("installed".into());
        check(
            target,
            installed,
            &format!("Run rustup target add {target}"),
        );
    }
    check(
        "adb",
        output("adb", &["version"]),
        "Install Android SDK Platform-Tools and add them to PATH",
    );
    let sdk = std::env::var_os("ANDROID_HOME")
        .or_else(|| std::env::var_os("ANDROID_SDK_ROOT"))
        .map(PathBuf::from)
        .or_else(default_sdk)
        .filter(|path| path.is_dir());
    check(
        "Android SDK",
        sdk.as_ref().map(|path| path.display().to_string()),
        "Set ANDROID_HOME",
    );
    let ndk = sdk.as_ref().and_then(|path| {
        let path = path.join("ndk");
        std::fs::read_dir(&path)
            .ok()?
            .flatten()
            .any(|entry| entry.path().join("source.properties").is_file())
            .then(|| path.display().to_string())
    });
    check(
        "Android NDK",
        ndk,
        "Install NDK (Side by side) in Android Studio SDK Manager",
    );
    let connected = crate::platforms::devices::android().ok().map(|devices| {
        let ready = devices
            .iter()
            .filter(|device| device.state == "device")
            .count();
        format!("{ready} ready / {} detected", devices.len())
    });
    check(
        "Android devices",
        connected,
        "Connect a device and authorize USB debugging",
    );

    #[cfg(target_os = "macos")]
    apple();
}

fn default_sdk() -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME")?);
    Some(home.join(if cfg!(target_os = "macos") {
        "Library/Android/sdk"
    } else {
        "Android/Sdk"
    }))
}

#[cfg(target_os = "macos")]
fn apple() {
    check(
        "Xcode",
        output("xcodebuild", &["-version"]),
        "Install Xcode and select it with xcode-select",
    );
    let simulator = crate::platforms::ios::simulators()
        .ok()
        .filter(|devices| !devices.is_empty())
        .map(|devices| format!("{} available", devices.len()));
    check(
        "iOS Simulator",
        simulator,
        "Install a runtime in Xcode Settings > Components and create a simulator",
    );
    let signing = output("security", &["find-identity", "-v", "-p", "codesigning"])
        .filter(|identities| identities.contains("Apple Development"));
    let app = crate::project::app::App::current().ok();
    let signing = signing.and_then(|_| match app {
        Some(app) => app
            .ios
            .development_team
            .map(|team| format!("{team} · Apple Development certificate available")),
        None => Some("Apple Development certificate available".to_owned()),
    });
    check(
        "Apple signing",
        signing,
        "Add an Apple Development certificate in Xcode and set ios.development_team in app.toml",
    );
    check(
        "usbmuxd",
        crate::platforms::ios::usbmuxd::devices()
            .ok()
            .map(|devices| format!("{} USB devices", devices.len())),
        "Connect a trusted iPhone and check access to /var/run/usbmuxd",
    );
}

fn output(program: &str, args: &[&str]) -> Option<String> {
    let output = Command::new(program).args(args).output().ok()?;
    output.status.success().then(|| {
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .map(str::trim)
            .collect::<Vec<_>>()
            .join(" · ")
    })
}

fn check(name: &str, result: Option<String>, fix: &str) {
    match result {
        Some(value) if !value.is_empty() => println!("OK      {name}  {value}"),
        _ => println!("MISSING {name}  {fix}"),
    }
}
