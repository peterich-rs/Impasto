#[cfg(target_os = "macos")]
fn main() -> std::process::ExitCode {
    impasto::app::macos::main_with_launcher(
        javascript::program_loader(),
        Some(impasto::PluginBundle::bundled(impasto_dev_host::register)),
    )
}

#[cfg(not(target_os = "macos"))]
fn main() -> std::process::ExitCode {
    eprintln!("macos preview host is only available on macOS");
    std::process::ExitCode::FAILURE
}
