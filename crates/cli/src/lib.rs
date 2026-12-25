//! Impasto application commands. Debug ESM for run, release bytecode for build.

mod diagnostics;
mod platforms;
mod plugins;
mod project;
mod quality;
mod workflow;

use diagnostics::{devtools, symbols};
use platforms::devices;
use plugins::packages;
use project::{app, branding, clean, create, migrate, sdk, sync};
use quality::{analyze, doctor, size, test};
use workflow::{assemble, build, distribute, ide_protocol, plan, request, run};

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand};

#[cfg(test)]
const GALLERY_DIR: &str = "examples/gallery";

#[derive(Parser)]
#[command(name = "impasto", version, about = "Build and run an Impasto app")]
struct Cli {
    /// Project directory containing app.toml.
    #[arg(long, global = true)]
    project: Option<PathBuf>,
    /// Select a named configuration from [flavors] in app.toml.
    #[arg(long, global = true, value_name = "NAME")]
    flavor: Option<String>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Create an app with editable Android, iOS, and macOS projects.
    Create {
        name: String,
        #[arg(long)]
        with_rust: bool,
        /// Generate a native plugin with an `example/` host app instead of an application.
        #[arg(long, conflicts_with = "with_rust")]
        plugin: bool,
        /// Organization identifier in reverse-domain notation (for example, `com.example`).
        #[arg(long, default_value = "dev.impasto", conflicts_with = "plugin")]
        org: String,
        /// Platform projects to generate (`macos`, `android`, `ios`).
        #[arg(long, value_delimiter = ',')]
        platforms: Vec<String>,
    },
    /// Generate or update native launcher icons and launch assets in editable platform projects.
    Branding {
        #[command(subcommand)]
        command: BrandingCommand,
    },
    /// Add an application-local Rust crate.
    InitRust,
    /// Pack in debug and open a window. `-d` selects a target or a device.
    Run {
        /// `macos`, `android`, an Android serial, `ios`, or `ios:<UDID>`.
        #[arg(short = 'd')]
        device: Option<String>,
        /// Pack ESM and skip bytecode. This is the default for `run`.
        #[arg(long, conflicts_with = "release")]
        debug: bool,
        /// Pack release bytecode instead of the debug default.
        #[arg(long)]
        release: bool,
        /// Stream detailed build tool output and frame counters.
        #[arg(short = 'v', long)]
        verbose: bool,
        /// Print one frame's script time, run_updates count, and set_* count.
        #[arg(long)]
        trace: bool,
        /// Launch once without starting a development session.
        #[arg(long, conflicts_with = "watch")]
        no_watch: bool,
        /// Compatibility alias for the default watch behavior.
        #[arg(long, hide = true, conflicts_with = "release")]
        watch: bool,
        /// Open Impasto DevTools attached to the launched debug app.
        #[arg(long, conflicts_with = "release")]
        devtools: bool,
        /// Emit versioned NDJSON IDE events to stdout.
        #[arg(long)]
        machine: bool,
        #[arg(long = "define", value_name = "KEY=JS_EXPR")]
        defines: Vec<String>,
    },
    /// Run the versioned NDJSON IDE daemon over stdin/stdout.
    Daemon,
    /// List macOS, Android, and iOS development targets.
    Devices,
    /// Inspect the local framework development tools.
    Doctor {
        /// Scope checks to a specific platform (`android`, `ios`, or `macos`).
        #[arg(long)]
        platform: Option<String>,
        /// Emit the report as structured JSON.
        #[arg(long)]
        json: bool,
    },
    /// Pack a release artifact. Defaults to release; `--debug` keeps ESM.
    Build {
        /// `bundle`, `apk`, `appbundle`, `aar`, `ios`, `ios-archive`, `ipa`, `ios-xcframework`, or `macos`.
        target: String,
        /// Select the native plugin platform for build bundle.
        #[arg(long)]
        platform: Option<String>,
        /// Check a bundle update against the native manifest from an installed app.
        #[arg(long)]
        installed_manifest: Option<PathBuf>,
        /// Write bytecode chunk sizes and rendered module contributions as JSON.
        #[arg(long)]
        analyze_size: bool,
        /// Save the bundle size report to this JSON path.
        #[arg(long)]
        size_json: Option<PathBuf>,
        /// Build an iOS Simulator app without device signing.
        #[arg(long)]
        ios_simulator: bool,
        /// Xcode export options for a locally exported IPA.
        #[arg(long)]
        export_options: Option<PathBuf>,
        /// Publish packaged Android AAR and companion plugins to this local Maven repository.
        #[arg(long)]
        maven_repo: Option<PathBuf>,
        #[arg(long, conflicts_with = "release")]
        debug: bool,
        #[arg(long)]
        release: bool,
        /// Stream detailed build tool output.
        #[arg(short = 'v', long)]
        verbose: bool,
        /// Refuse to modify impasto.lock during dependency resolution.
        #[arg(long)]
        frozen: bool,
        /// Disallow network access during dependency resolution and tool builds.
        #[arg(long)]
        offline: bool,
        #[arg(long = "define", value_name = "KEY=JS_EXPR")]
        defines: Vec<String>,
    },
    /// Link a standalone TSX or JavaScript entry to an ES module.
    Pack {
        entry: PathBuf,
        output: PathBuf,
        #[arg(long)]
        release: bool,
        /// Inline a JavaScript expression for a global identifier.
        #[arg(long = "define", value_name = "KEY=JS_EXPR")]
        defines: Vec<String>,
    },
    /// Synchronize platform projects and generated declarations.
    Sync {
        #[arg(long)]
        platform: Option<String>,
        /// Select the release native closure and publish a pruned ConfigurationPlan.
        #[arg(long)]
        release: bool,
        /// Refuse to modify impasto.lock during dependency resolution.
        #[arg(long)]
        frozen: bool,
        /// Disallow network access during dependency resolution.
        #[arg(long)]
        offline: bool,
    },
    /// Migrate native platform projects to the current template version.
    Migrate {
        /// Restrict migration to one platform (`android`, `ios`, or `macos`).
        #[arg(long)]
        platform: Option<String>,
        /// Preview unified diffs and conflicts without modifying files.
        #[arg(long)]
        dry_run: bool,
        /// Exit non-zero if any migration is pending.
        #[arg(long)]
        check: bool,
    },
    /// Internal command executed by Gradle and Xcode builds to assemble script, assets, and native outputs.
    #[command(hide = true)]
    Assemble(Box<assemble::AssembleArgs>),
    /// Internal command executed by Xcode Run Script phases to assemble or embed Darwin build outputs.
    #[command(hide = true)]
    XcodeBackend { action: String, platform: String },
    /// Type-check the app.
    Analyze {
        /// Select the plugin platform for type checking.
        #[arg(long)]
        platform: Option<String>,
        /// Path to a native TypeScript executable.
        #[arg(long)]
        tsc: Option<PathBuf>,
        /// Check the TypeScript fixture against the runtime's standard declarations.
        #[arg(long, conflicts_with_all = ["platform", "all_targets", "deny_warnings"])]
        standard: bool,
        /// Type-check the framework public exports and consumer contracts.
        #[arg(long, conflicts_with_all = ["platform", "all_targets", "deny_warnings", "standard"])]
        framework: bool,
        /// Check each target declared by the project.
        #[arg(long, conflicts_with = "platform")]
        all_targets: bool,
        /// Treat compiler warnings as errors.
        #[arg(long)]
        deny_warnings: bool,
    },
    /// Add an Impasto package and optionally its corresponding Rust dependency.
    Add {
        package: String,
        #[arg(long)]
        rust: bool,
        #[arg(long, conflicts_with_all = ["git", "rust"])]
        path: Option<PathBuf>,
        #[arg(long, requires = "tag", conflicts_with = "rust")]
        git: Option<String>,
        #[arg(long, requires = "git")]
        tag: Option<String>,
    },
    /// Remove an explicitly declared package and refresh generated glue.
    Remove { package: String },
    /// Refresh the locked revisions of Git dependencies.
    Update {
        package: Option<String>,
        #[arg(long, requires = "package")]
        tag: Option<String>,
    },
    /// Run tests without opening a window.
    Test {
        /// Source file or trusted bytecode produced by this version of `impasto build`.
        bundle: Option<PathBuf>,
        /// Run the framework's TypeScript and TSX tests.
        #[arg(long, conflicts_with_all = ["bundle", "platform", "gpu"])]
        framework: bool,
        #[arg(long)]
        platform: Option<String>,
        #[arg(long)]
        trace: bool,
        /// Render and compare requested PNG snapshots.
        #[arg(long)]
        gpu: bool,
        /// Explicitly update the references used by screen.snapshot.
        #[arg(long, requires = "gpu")]
        update_snapshots: bool,
        /// Re-run affected test entries when a source file changes.
        #[arg(long)]
        watch: bool,
        /// Run test cases whose full names contain this text.
        #[arg(short = 'k', long)]
        filter: Option<String>,
    },
    /// Assemble a relocatable SDK directory or platform-independent SDK archive.
    SdkDist {
        output: PathBuf,
        /// Write a platform-independent `.tar.gz` SDK archive (framework + compiler only).
        #[arg(long)]
        archive: bool,
    },
    /// Manage the cached Impasto Framework SDK.
    Sdk {
        #[command(subcommand)]
        command: SdkCommand,
    },
    /// Resolve release script positions to the original source.
    Symbolicate {
        symbols: PathBuf,
        #[arg(required_unless_present_any = ["stack", "trace"], requires = "column")]
        line: Option<u32>,
        #[arg(requires = "line")]
        column: Option<u32>,
        /// Remap the QuickJS frames in a crash log.
        #[arg(long, conflicts_with_all = ["line", "column", "trace"])]
        stack: Option<PathBuf>,
        /// Annotate JavaScript stacks in a recorded Perfetto trace.
        #[arg(long, requires = "output", conflicts_with_all = ["line", "column"])]
        trace: Option<PathBuf>,
        /// Destination for the annotated Perfetto trace.
        #[arg(long, requires = "trace")]
        output: Option<PathBuf>,
    },
    /// Delete generated glue and build outputs.
    Clean,
    /// Open a standalone diagnostics client, optionally forwarding a USB device.
    Devtools(devtools::Options),
    /// Package-manager commands.
    Packages {
        #[command(subcommand)]
        command: PackagesCommand,
    },
}

#[derive(Subcommand)]
enum BrandingCommand {
    /// Generate multi-density Android icons and Xcode Assets.xcassets directly into native projects.
    Sync {
        /// Relative path to a square 1024-4096px PNG icon (defaults to `assets/logo.png`).
        #[arg(long)]
        icon: Option<PathBuf>,
        /// `#RRGGBB` background color for Android adaptive icons and opaque iOS icons.
        #[arg(long)]
        icon_background: Option<String>,
        /// `#RRGGBB` light-mode launch background color.
        #[arg(long)]
        launch_background: Option<String>,
        /// `#RRGGBB` dark-mode launch background color.
        #[arg(long)]
        launch_background_dark: Option<String>,
        /// Restrict asset generation to one platform (`android`, `ios`, or `macos`).
        #[arg(long)]
        platform: Option<String>,
    },
}

#[derive(Subcommand)]
enum PackagesCommand {
    /// Resolve dependencies and synchronize the app.
    Get {
        /// Refuse to modify impasto.lock during dependency resolution.
        #[arg(long)]
        frozen: bool,
        /// Disallow network access during dependency resolution.
        #[arg(long)]
        offline: bool,
    },
}

#[derive(Subcommand)]
enum SdkCommand {
    /// Print the active Impasto Framework SDK path and origin.
    Path,
    /// Download or import a versioned Impasto Framework SDK into the local cache.
    Install {
        /// SDK version to install (defaults to the CLI version).
        #[arg(long)]
        version: Option<String>,
        /// Import from a local `.tar.gz` SDK archive instead of downloading.
        #[arg(long)]
        archive: Option<PathBuf>,
        /// Expected SHA-256 hex digest for `--archive` verification.
        #[arg(long)]
        sha256: Option<String>,
    },
    /// Remove cached SDK versions.
    Clean {
        /// Also remove the SDK matching the current CLI version.
        #[arg(long)]
        all: bool,
    },
}

pub fn main_entry() -> ExitCode {
    let cli = Cli::parse_from(normalize_args(std::env::args_os()));
    if cli.flavor.is_some()
        && !matches!(
            cli.command,
            Command::Run { .. }
                | Command::Build { .. }
                | Command::Pack { .. }
                | Command::Sync { .. }
                | Command::Analyze {
                    standard: false,
                    framework: false,
                    ..
                }
        )
    {
        return finish(Err(anyhow::anyhow!(
            "--flavor applies to run, build, pack, sync, and analyze"
        )));
    }
    let project_root = match resolve_project_root(cli.project.as_deref()) {
        Ok(root) => root,
        Err(error) => return finish(Err(error)),
    };
    match cli.command {
        Command::Create {
            name,
            with_rust,
            plugin,
            org,
            platforms,
        } => finish(if plugin {
            create::plugin(&project_root, &name, &platforms)
        } else {
            create::create(
                &project_root,
                &name,
                create::CreateOptions {
                    with_rust,
                    org: &org,
                    platforms: &platforms,
                },
            )
        }),
        Command::Branding { command } => match command {
            BrandingCommand::Sync {
                icon,
                icon_background,
                launch_background,
                launch_background_dark,
                platform,
            } => finish(branding::sync_native(
                &project_root,
                branding::SyncNativeOptions {
                    icon,
                    icon_background,
                    launch_background,
                    launch_background_dark,
                    platform,
                },
            )),
        },
        Command::InitRust => finish(create::init_rust_in(&project_root)),
        Command::Run {
            device,
            debug: _,
            release,
            verbose,
            trace,
            no_watch,
            devtools,
            machine,
            defines,
            watch: _,
        } => finish(run::run_in(
            &project_root,
            run::RunOptions {
                device,
                release,
                verbose,
                trace,
                no_watch,
                devtools,
                machine,
                defines,
            },
            cli.flavor.as_deref(),
        )),
        Command::Daemon => finish(ide_protocol::run_daemon()),
        Command::Devices => {
            devices::run();
            ExitCode::SUCCESS
        }
        Command::Doctor { platform, json } => finish(doctor::run(platform.as_deref(), json)),
        Command::Build {
            target,
            platform,
            installed_manifest,
            analyze_size,
            size_json,
            ios_simulator,
            export_options,
            maven_repo,
            debug,
            release: _,
            verbose,
            frozen,
            offline,
            defines,
        } => finish(build::pack_defines(&defines).and_then(|defines| {
            let resolution = resolution_policy(frozen, offline);
            let app = app::App::in_dir_flavor_with_policy(
                &project_root,
                cli.flavor.as_deref(),
                resolution,
            )?;
            let script_mode = if debug {
                request::ScriptMode::Debug
            } else {
                request::ScriptMode::Release
            };
            let export_options = export_options.map(|path| project_root.join(path));
            let installed_manifest = installed_manifest.map(|path| project_root.join(path));
            let maven_repo = maven_repo.map(|path| project_root.join(path));
            let size_json = size_json.map(|path| project_root.join(path));
            build::build(
                &app,
                build::BuildOptions {
                    hot: None,
                    debug,
                    script_mode,
                    verbose,
                    trace: false,
                    defines,
                },
                build::BuildTarget {
                    name: &target,
                    platform: platform.as_deref(),
                    ios_simulator,
                    export_options: export_options.as_deref(),
                    installed_manifest: installed_manifest.as_deref(),
                    maven_repo: maven_repo.as_deref(),
                    size_request: size::Request {
                        summary: analyze_size,
                        path: size_json.as_deref(),
                    },
                    resolution,
                },
            )
        })),
        Command::Pack {
            entry,
            output,
            release,
            defines,
        } => finish(build::pack_defines(&defines).and_then(|defines| {
            let script_mode = if release {
                request::ScriptMode::Release
            } else {
                request::ScriptMode::Debug
            };
            build::pack(
                &project_root,
                &entry,
                &output,
                &build::BuildOptions {
                    hot: None,
                    debug: !release,
                    script_mode,
                    verbose: false,
                    trace: false,
                    defines,
                },
                cli.flavor.as_deref(),
            )
        })),
        Command::Sync {
            platform,
            release,
            frozen,
            offline,
        } => {
            let mode = if release {
                plan::BuildMode::Release
            } else {
                plan::BuildMode::Debug
            };
            let policy = resolution_policy(frozen, offline);
            finish(sync::run_with_policy_in(
                &project_root,
                platform.as_deref(),
                cli.flavor.as_deref(),
                mode,
                policy,
            ))
        }
        Command::Migrate {
            platform,
            dry_run,
            check,
        } => finish(migrate::run(
            &project_root,
            platform.as_deref(),
            dry_run,
            check,
        )),
        Command::Assemble(args) => finish(assemble::run_cli(*args).map(|_| ())),
        Command::XcodeBackend { action, platform } => {
            finish(platforms::darwin::backend::run(&action, &platform))
        }
        Command::Analyze {
            platform,
            tsc,
            standard,
            framework,
            all_targets,
            deny_warnings,
        } => finish(if standard {
            analyze::standard(tsc.as_deref())
        } else if framework {
            analyze::framework(tsc.as_deref())
        } else {
            analyze::analyze_in(
                &project_root,
                platform.as_deref(),
                tsc.as_deref(),
                all_targets,
                deny_warnings,
                cli.flavor.as_deref(),
            )
        }),
        Command::Add {
            package,
            rust,
            path,
            git,
            tag,
        } => finish(if let Some(path) = path.as_deref() {
            packages::add_source_in(&project_root, &package, packages::Source::Path(path))
        } else if let Some((url, tag)) = git.as_deref().zip(tag.as_deref()) {
            packages::add_source_in(&project_root, &package, packages::Source::Git { url, tag })
        } else {
            packages::add_in(&project_root, &package, rust)
        }),
        Command::Remove { package } => finish(packages::remove(&project_root, &package)),
        Command::Update { package, tag } => finish(packages::update(
            &project_root,
            package.as_deref(),
            tag.as_deref(),
        )),
        Command::Test {
            bundle,
            framework,
            platform,
            trace,
            gpu,
            update_snapshots,
            watch,
            filter,
        } => finish(test::test(
            &project_root,
            bundle,
            framework,
            platform.as_deref(),
            test::Options {
                trace,
                gpu,
                update: update_snapshots,
                watch,
                filter,
            },
        )),
        Command::SdkDist { output, archive } => finish(if archive {
            distribute::write_sdk_archive(&project_root, &output)
        } else {
            distribute::write(&project_root, &output)
        }),
        Command::Sdk { command } => match command {
            SdkCommand::Path => finish(sdk::run_path()),
            SdkCommand::Install {
                version,
                archive,
                sha256,
            } => {
                let archive = archive.map(|path| project_root.join(path));
                finish(sdk::run_install(
                    version.as_deref(),
                    archive.as_deref(),
                    sha256.as_deref(),
                ))
            }
            SdkCommand::Clean { all } => finish(sdk::run_clean(all)),
        },
        Command::Symbolicate {
            symbols,
            line,
            column,
            stack,
            trace,
            output,
        } => {
            let symbols = project_root.join(symbols);
            let stack = stack.map(|path| project_root.join(path));
            let trace = trace.map(|path| project_root.join(path));
            let output = output.map(|path| project_root.join(path));
            finish(symbols::symbolicate(
                &symbols,
                line.zip(column),
                stack.as_deref(),
                trace.as_deref().zip(output.as_deref()),
            ))
        }
        Command::Clean => {
            finish(app::App::in_dir(&project_root).and_then(|app| clean::clean_in(&app.root)))
        }
        Command::Devtools(options) => finish(devtools::run(options)),
        Command::Packages { command } => match command {
            PackagesCommand::Get { frozen, offline } => finish(packages::get_with_policy_in(
                &project_root,
                resolution_policy(frozen, offline),
            )),
        },
    }
}

fn resolve_project_root(project: Option<&Path>) -> anyhow::Result<PathBuf> {
    let cwd = std::env::current_dir()?;
    let Some(project) = project else {
        return Ok(cwd);
    };
    let resolved = cwd.join(project);
    if !resolved.is_dir() {
        anyhow::bail!(
            "Could not enter {}: directory does not exist",
            project.display()
        );
    }
    Ok(resolved)
}

fn resolution_policy(frozen: bool, offline: bool) -> request::ResolutionPolicy {
    request::ResolutionPolicy {
        lockfile: if frozen {
            request::LockfilePolicy::Frozen
        } else {
            request::LockfilePolicy::Update
        },
        network: if offline {
            request::NetworkPolicy::Offline
        } else {
            request::NetworkPolicy::Online
        },
    }
}

fn finish(result: anyhow::Result<()>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("impasto: {message:#}");
            ExitCode::from(1)
        }
    }
}

/// Strip Cargo's injected `"impasto"` subcommand argument when invoked as `cargo impasto ...`.
fn normalize_args(args: impl IntoIterator<Item = OsString>) -> Vec<OsString> {
    let mut iter = args.into_iter();
    let Some(program) = iter.next() else {
        return Vec::new();
    };
    let is_cargo_subcommand = Path::new(&program)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .is_some_and(|stem| stem.eq_ignore_ascii_case("cargo-impasto"));

    let mut normalized = Vec::new();
    let second = iter.next();
    if is_cargo_subcommand && second.as_deref() == Some(std::ffi::OsStr::new("impasto")) {
        normalized.push(OsString::from("cargo impasto"));
    } else {
        normalized.push(program);
        if let Some(arg) = second {
            normalized.push(arg);
        }
    }
    normalized.extend(iter);
    normalized
}

/// Framework checkout used to build this executable.
fn framework_root() -> Option<PathBuf> {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let root = manifest.join("../..");
    if root.join("Cargo.lock").is_file() && root.join("crates/engine/Cargo.toml").is_file() {
        root.canonicalize().ok()
    } else {
        None
    }
}

#[cfg(test)]
mod cli_args_tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
        Cli::try_parse_from(normalize_args(args.iter().map(OsString::from)))
    }

    #[test]
    fn parses_direct_impasto_invocation() {
        let cli = parse(&["impasto", "doctor"]).unwrap_or_else(|err| panic!("{err}"));
        assert!(matches!(
            cli.command,
            Command::Doctor {
                platform: None,
                json: false
            }
        ));
    }

    #[test]
    fn parses_cargo_impasto_subcommand_invocation() {
        let cli = parse(&[
            "/Users/dev/.cargo/bin/cargo-impasto",
            "impasto",
            "--project",
            "examples/gallery",
            "run",
            "--release",
        ])
        .unwrap_or_else(|err| panic!("{err}"));
        assert_eq!(cli.project, Some(PathBuf::from("examples/gallery")));
        assert!(matches!(cli.command, Command::Run { release: true, .. }));
    }

    #[test]
    fn parses_windows_cargo_impasto_exe_invocation() {
        let cli = parse(&[
            "C:/Users/dev/.cargo/bin/cargo-impasto.exe",
            "impasto",
            "devices",
        ])
        .unwrap_or_else(|err| panic!("{err}"));
        assert!(matches!(cli.command, Command::Devices));
    }

    #[test]
    fn parses_direct_cargo_impasto_without_extra_subcommand() {
        let cli = parse(&["cargo-impasto", "doctor"]).unwrap_or_else(|err| panic!("{err}"));
        assert!(matches!(
            cli.command,
            Command::Doctor {
                platform: None,
                json: false
            }
        ));
    }

    #[test]
    fn parses_short_verbose_flag_on_run_and_build() {
        let run = parse(&["impasto", "run", "-v"]).unwrap_or_else(|err| panic!("{err}"));
        assert!(matches!(run.command, Command::Run { verbose: true, .. }));
        let build =
            parse(&["impasto", "build", "macos", "-v"]).unwrap_or_else(|err| panic!("{err}"));
        assert!(matches!(
            build.command,
            Command::Build { verbose: true, .. }
        ));
    }

    #[test]
    fn parses_daemon_machine_and_maven_repo_flags() {
        let daemon = parse(&["impasto", "daemon"]).unwrap_or_else(|err| panic!("{err}"));
        assert!(matches!(daemon.command, Command::Daemon));

        let run = parse(&["impasto", "run", "--machine"]).unwrap_or_else(|err| panic!("{err}"));
        assert!(matches!(run.command, Command::Run { machine: true, .. }));

        let build = parse(&["impasto", "build", "aar", "--maven-repo", "/tmp/m2"])
            .unwrap_or_else(|err| panic!("{err}"));
        assert!(matches!(
            build.command,
            Command::Build {
                maven_repo: Some(ref dir),
                ..
            } if dir == Path::new("/tmp/m2")
        ));
    }

    #[test]
    fn parses_doctor_and_frozen_offline_flags() {
        let doc = parse(&["impasto", "doctor", "--platform", "android", "--json"])
            .unwrap_or_else(|err| panic!("{err}"));
        assert!(matches!(
            doc.command,
            Command::Doctor {
                platform: Some(ref p),
                json: true
            } if p == "android"
        ));

        let build = parse(&["impasto", "build", "apk", "--frozen", "--offline"])
            .unwrap_or_else(|err| panic!("{err}"));
        assert!(matches!(
            build.command,
            Command::Build {
                frozen: true,
                offline: true,
                ..
            }
        ));

        let pkgs = parse(&["impasto", "packages", "get", "--frozen", "--offline"])
            .unwrap_or_else(|err| panic!("{err}"));
        assert!(matches!(
            pkgs.command,
            Command::Packages {
                command: PackagesCommand::Get {
                    frozen: true,
                    offline: true
                }
            }
        ));

        let mig = parse(&["impasto", "migrate", "--platform", "android", "--dry-run"])
            .unwrap_or_else(|err| panic!("{err}"));
        assert!(matches!(
            mig.command,
            Command::Migrate {
                platform: Some(ref p),
                dry_run: true,
                check: false,
            } if p == "android"
        ));
    }
}
