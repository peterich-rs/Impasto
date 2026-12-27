#![allow(clippy::expect_used, reason = "test fixtures and process assertions")]

use std::{
    fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

static SANDBOX_SEQ: AtomicU64 = AtomicU64::new(0);

struct Sandbox(PathBuf);

impl Sandbox {
    fn new() -> Self {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let seq = SANDBOX_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "impasto-dev-cli-{}-{stamp}-{seq}",
            std::process::id()
        ));
        fs::create_dir(&dir).expect("sandbox");
        Self(dir)
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn android_host_scripts_load_in_the_native_runtime() {
    let sandbox = Sandbox::new();
    fs::write(
        sandbox.0.join("app.toml"),
        "name = 'host-script-fixture'\nversion = '1.0.0'\ntargets = ['android']\n",
    )
    .expect("manifest");
    fs::create_dir(sandbox.0.join("src")).expect("src");
    fs::write(sandbox.0.join("src/main.tsx"), "export {};").expect("entry");
    let framework = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let fixtures = framework.join("crates/embedder/android/apk/app/src/debug/assets/host-test");
    for fixture in [
        "autofill.js",
        "back-fallback.js",
        "canvas-path.js",
        "composited-webview.js",
        "composited-webview-matrix.js",
        "editor.js",
        "ime-resize.js",
        "platform-views.js",
        "restoration.js",
        "window-state.js",
    ]
    .map(|name| fixtures.join(name))
    .into_iter()
    .chain([framework.join("crates/cli/fixtures/frame-replay.js")])
    {
        let result = Command::new(env!("CARGO_BIN_EXE_impasto-dev"))
            .args(["test", fixture.to_str().expect("fixture path")])
            .current_dir(&sandbox.0)
            .output()
            .expect("run impasto-dev");
        assert!(
            result.status.success(),
            "{}: {}\n{}",
            fixture.display(),
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr),
        );
    }
}
