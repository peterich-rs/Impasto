fn main() -> std::process::ExitCode {
    #[cfg(feature = "bundled-plugins")]
    let plugins = Some(impasto_embedder_macos::PluginBundle::bundled(
        impasto_bundled_plugins::register,
    ));
    #[cfg(not(feature = "bundled-plugins"))]
    let plugins = None;
    std::process::ExitCode::from(impasto_embedder_macos::exit_status_with_plugins(
        None, None, plugins,
    ))
}
