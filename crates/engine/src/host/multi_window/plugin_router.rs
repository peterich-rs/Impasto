//! Four-tier plugin verification and per-script `ModuleRegistry` assembly.
//!
//! `PluginBundle` descriptors are validated once when [`RuntimeCore`](super::RuntimeCore)
//! starts. Each [`ScriptCore`](super::ScriptCore) then builds its `ModuleRegistry`
//! during off-window `prepare()` backed by a dynamic [`ScriptPluginScope`] that
//! routes `WindowScope` / `SurfaceScope` calls lazily across attachment and migration.

use std::sync::Arc;

use embedder::plugin::{
    BlockingTask, FutureTask, PluginBundle, PluginContext, PluginRegistrar, Runtime,
    RuntimeBackend, RuntimePluginScope, ScriptPluginScope,
};
use embedder::{BootError, TaskRunner};
use serde_json::{Value, json};

struct MultiWindowPluginBackend {
    runtime: tokio::runtime::Handle,
    io: Arc<dyn TaskRunner>,
    main: Arc<dyn TaskRunner>,
}

impl RuntimeBackend for MultiWindowPluginBackend {
    fn spawn(&self, task: FutureTask) {
        drop(self.runtime.spawn(task));
    }

    fn spawn_blocking(&self, task: BlockingTask) {
        let _ = self.io.post(task);
    }

    fn spawn_main(&self, task: BlockingTask) {
        if !self.main.post(task) {
            tracing::warn!(
                target: "impasto::plugin",
                "spawn_main rejected: script is not attached to a window with a platform main runner"
            );
        }
    }
}

/// Validates a linked [`PluginBundle`] once at `ImpastoRuntime` creation time.
pub(super) fn validate_bundle(bundle: PluginBundle) -> Result<(), BootError> {
    let mut registrar = PluginRegistrar::default();
    (bundle.register)(&mut registrar);
    let descriptions = registrar.describe().map_err(plugin_error)?;
    if let Some(expected) = bundle.expected {
        let expected: Vec<Value> = serde_json::from_str(expected).map_err(plugin_error)?;
        if descriptions.len() != expected.len()
            || descriptions.iter().zip(expected).any(|(actual, expected)| {
                expected["name"] != actual.name
                    || expected["specifier"] != actual.specifier
                    || expected["exports"] != json!(actual.exports)
                    || expected["typescript"]
                        .as_str()
                        .is_some_and(|typescript| typescript != actual.typescript)
            })
        {
            return Err(BootError::Platform(
                "linked plugin descriptors differ from the application bundle".into(),
            ));
        }
    }
    for entry in descriptions {
        if matches!(
            entry.specifier,
            "impasto" | "impasto:rt" | "impasto/motion" | "impasto/canvas" | "impasto/debug"
        ) {
            return Err(BootError::Platform(format!(
                "native module {} uses a reserved name",
                entry.specifier
            )));
        }
    }
    Ok(())
}

/// Per-script plugin runtime context bound to four-tier scopes.
pub(super) struct ScriptPlugins {
    context: PluginContext,
    scope: Arc<ScriptPluginScope>,
}

impl ScriptPlugins {
    pub(super) fn dispatch_lifecycle(&self, state: crate::session::Lifecycle) {
        use crate::session::Lifecycle as Host;
        use embedder::plugin::Lifecycle;
        self.context.dispatch_lifecycle(match state {
            Host::Resumed => Lifecycle::Resumed,
            Host::Inactive => Lifecycle::Inactive,
            Host::Hidden => Lifecycle::Hidden,
            Host::Paused => Lifecycle::Paused,
            Host::Detached => Lifecycle::Detached,
        });
    }

    pub(super) fn dispatch_window_focus(&self, focused: bool) {
        self.context.dispatch_window_focus(focused);
    }

    pub(super) fn dispatch_open_url(&self, url: &str) {
        self.context.dispatch_open_url(url);
    }

    pub(super) fn dispatch_window_state(&self, key: &str) {
        self.context.dispatch_window_state(key);
    }

    pub(super) fn close(&self) {
        self.scope.close();
        self.context
            .dispatch_lifecycle(embedder::plugin::Lifecycle::Detached);
    }
}

impl Drop for ScriptPlugins {
    fn drop(&mut self) {
        self.close();
    }
}

pub(super) struct BuildScriptPlugins {
    pub(super) bundle: Option<PluginBundle>,
    pub(super) runtime_scope: Arc<RuntimePluginScope>,
    pub(super) script_scope: Arc<ScriptPluginScope>,
    pub(super) initial_url: Option<String>,
    pub(super) runtime_handle: tokio::runtime::Handle,
    pub(super) io: Arc<dyn TaskRunner>,
    pub(super) main: Arc<dyn TaskRunner>,
    pub(super) post_event: Arc<dyn Fn(embedder::plugin::abi::HostEvent) -> bool + Send + Sync>,
    pub(super) diagnostics: Option<Arc<crate::host::DiagnosticsStore>>,
    pub(super) snapshot_config: Option<crate::host::diagnostics::snapshot::SnapshotConfig>,
    #[cfg(target_os = "android")]
    pub(super) android: Option<embedder::plugin::os::android::AndroidContext>,
}

/// Builds a [`ModuleRegistry`](embedder::plugin::abi::ModuleRegistry) and [`ScriptPlugins`]
/// bound to the script's four-tier scopes (callable during off-window `prepare()`).
pub(super) fn build_for_script(
    args: BuildScriptPlugins,
) -> Result<(embedder::plugin::abi::ModuleRegistry, ScriptPlugins), BootError> {
    let runtime = Runtime::new(MultiWindowPluginBackend {
        runtime: args.runtime_handle,
        io: args.io,
        main: args.main,
    });
    let post = Arc::clone(&args.post_event);
    let mut context = PluginContext::new(runtime, args.runtime_scope.paths().clone(), move |ev| {
        post(ev)
    })
    .with_images(args.runtime_scope.images().clone())
    .with_initial_url(args.initial_url)
    .with_window_state(
        args.script_scope.shared_state(),
        Some(args.script_scope.restoration_state()),
    )
    .with_textures(args.script_scope.external_textures());

    context.insert_extension(args.script_scope.native_channel());
    context.insert_extension(args.script_scope.native_events());
    if let Some(hub) = args.diagnostics {
        context = context.with_diagnostics(Arc::clone(&hub) as _);
        if let Some(snapshot_config) = args.snapshot_config {
            context.insert_extension(crate::host::diagnostics::snapshot::source(
                hub,
                context.clone(),
                snapshot_config,
            ));
        }
    }
    #[cfg(target_os = "android")]
    if let Some(android) = args.android {
        context = context.with_android(android);
    }

    let registry = if let Some(bundle) = args.bundle {
        let mut registrar = PluginRegistrar::default();
        (bundle.register)(&mut registrar);
        let extensions = registrar.build(&context).map_err(plugin_error)?;
        if bundle.expected.is_some() {
            embedder::plugin::abi::ModuleRegistry::with_extensions(Vec::new(), extensions)
                .map_err(plugin_error)?
        } else {
            embedder::plugin::abi::ModuleRegistry::try_new(extensions).map_err(plugin_error)?
        }
    } else {
        embedder::plugin::abi::ModuleRegistry::new(Vec::new())
    };

    Ok((
        registry,
        ScriptPlugins {
            context,
            scope: args.script_scope,
        },
    ))
}

fn plugin_error(error: impl std::fmt::Display) -> BootError {
    BootError::Platform(error.to_string())
}

#[cfg(test)]
mod tests {
    use embedder::plugin::{
        ImpastoPlugin, ModuleDescriptor, PluginBundle, PluginContext, PluginInitError,
        PluginRegistrar, abi,
    };

    use super::validate_bundle;

    struct DummyPlugin(&'static str);

    impl ImpastoPlugin for DummyPlugin {
        fn describe(&self) -> Result<ModuleDescriptor, PluginInitError> {
            let module = abi::Module {
                name: "dummy_reserved",
                specifier: self.0,
                methods: Vec::new(),
                exports: abi::ModuleExports::default(),
            };
            ModuleDescriptor::from_module(&module)
        }

        fn build_module(&self, _ctx: &PluginContext) -> Result<abi::Module, PluginInitError> {
            Ok(abi::Module {
                name: "dummy_reserved",
                specifier: self.0,
                methods: Vec::new(),
                exports: abi::ModuleExports::default(),
            })
        }
    }

    fn bundle_with_specifier(specifier: &'static str) -> PluginBundle {
        fn reg_impasto(r: &mut PluginRegistrar) {
            r.add(DummyPlugin("impasto"));
        }
        fn reg_rt(r: &mut PluginRegistrar) {
            r.add(DummyPlugin("impasto:rt"));
        }
        fn reg_motion(r: &mut PluginRegistrar) {
            r.add(DummyPlugin("impasto/motion"));
        }
        fn reg_canvas(r: &mut PluginRegistrar) {
            r.add(DummyPlugin("impasto/canvas"));
        }
        fn reg_debug(r: &mut PluginRegistrar) {
            r.add(DummyPlugin("impasto/debug"));
        }
        fn reg_custom(r: &mut PluginRegistrar) {
            r.add(DummyPlugin("impasto-plugin/custom"));
        }
        match specifier {
            "impasto" => PluginBundle::bundled(reg_impasto),
            "impasto:rt" => PluginBundle::bundled(reg_rt),
            "impasto/motion" => PluginBundle::bundled(reg_motion),
            "impasto/canvas" => PluginBundle::bundled(reg_canvas),
            "impasto/debug" => PluginBundle::bundled(reg_debug),
            _ => PluginBundle::bundled(reg_custom),
        }
    }

    #[test]
    fn reserved_framework_module_specifiers_are_rejected() {
        for reserved in [
            "impasto",
            "impasto:rt",
            "impasto/motion",
            "impasto/canvas",
            "impasto/debug",
        ] {
            let err = validate_bundle(bundle_with_specifier(reserved))
                .expect_err("reserved specifier must be rejected");
            assert!(
                err.to_string().contains("uses a reserved name"),
                "unexpected error for {reserved}: {err}"
            );
        }
        assert!(validate_bundle(bundle_with_specifier("impasto-plugin/custom")).is_ok());
    }
}
