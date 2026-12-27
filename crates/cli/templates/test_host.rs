// The CLI builds this executable on demand for application-local Rust plugins.

use std::{env, path::PathBuf};

use impasto_cli::testing;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args_os().skip(1);
    let root = PathBuf::from(args.next().ok_or("missing project root")?);
    let entry = PathBuf::from(args.next().ok_or("missing test entry")?);
    let script = PathBuf::from(args.next().ok_or("missing test bundle")?);
    let trace = args.next().is_some_and(|value| value == "trace");
    let snapshots = args.next().map(|path| testing::SnapshotOptions {
        root: PathBuf::from(path),
        update: args.next().is_some_and(|value| value == "update"),
    });
    let sandbox = tempfile::tempdir()?;
    let sandbox_path = sandbox.path().to_path_buf();
    let root_for_modules = root.clone();
    let entry_for_modules = entry.clone();
    let report = testing::run_filtered_with_modules(
        &std::fs::read_to_string(script)?,
        &entry.to_string_lossy(),
        move |runtime| -> Result<Vec<_>, Box<dyn std::error::Error>> {
            let mut registrar = impasto::PluginRegistrar::default();
            registry::register(&mut registrar);
            let context = impasto::PluginContext::new_unhosted(
                runtime.clone(),
                impasto::AppPaths::isolated(&sandbox_path)?,
                |_| false,
            );
            let mut modules = registrar.build(&context)?;
            modules.push(testing::fixture_module(&root_for_modules, &entry_for_modules)?);
            Ok(modules)
        },
        snapshots,
        env::var_os("IMPASTO_TEST_ASSETS").map(PathBuf::from),
        env::var("IMPASTO_TEST_FILTER").ok(),
    )?;
    println!("{}", testing::format_report(&entry, &report, trace));
    Ok(())
}
