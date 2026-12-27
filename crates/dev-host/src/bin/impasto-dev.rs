fn main() -> std::process::ExitCode {
    impasto_cli::main_entry_with_plugins(impasto_dev_host::register)
}
