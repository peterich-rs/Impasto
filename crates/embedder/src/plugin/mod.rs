//! Cross-platform plugin SDK runtime primitives and host registration types.

pub mod context;
pub mod diagnostics;
pub mod image;
pub mod network;
pub mod os;
mod os_channel;
mod os_events;
mod os_plugin;
pub mod path_registry;
pub mod runtime;
#[cfg(feature = "host")]
pub mod scopes;
pub mod texture;
pub mod thread;
pub mod value;

use std::collections::BTreeMap;
use std::fmt;

pub use context::{
    AppPaths, DiagnosticsSink, EventEmitter, Lifecycle, PathError, PluginContext, Subscription,
    WindowState,
};
pub use diagnostics::DiagnosticsSource;
pub use path_registry::{
    CanonicalPathLease, CanonicalPathRegistry, PathReserveError, canonicalize_target,
    normalize_lexical_path,
};
pub use runtime::{BlockingTask, FutureTask, Runtime, RuntimeBackend, Task, TaskError};
#[cfg(feature = "host")]
pub use scopes::{
    DynamicRestorationState, DynamicSharedState, PluginScopeTier, RuntimePluginScope,
    ScriptPluginScope, SurfacePluginEndpoint, WindowPluginAnchor,
};
#[cfg(target_os = "android")]
pub use texture::AndroidHardwareBuffer;
#[cfg(target_env = "ohos")]
pub use texture::OhosNativeBuffer;
pub use texture::{
    ExternalFrame, ExternalTexture, ExternalTextureRegistry, HardwareBufferCapabilities,
    TextureError,
};
#[doc(hidden)]
pub use texture::{ExternalTextureOp, TextureFrame};
pub use texture::{FrameGeometry, Rotation, SurfaceTransform, YuvMatrix};
#[cfg(any(target_os = "android", target_env = "ohos"))]
pub use texture::{HardwareBufferRelease, NativeHardwareBuffer};
#[cfg(any(target_os = "ios", target_os = "macos"))]
pub use texture::{MetalNv12Chroma, MetalTexture};
pub use value::{
    Bytes, FromPluginValue, ImpastoType, IntoPluginValue, TsTypes, TypedSendError, TypedSink,
};

pub use crate::abi;
pub use abi::CancelToken;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Binary/schema ABI version for plugin [`ModuleDescriptor`] contracts.
pub const PLUGIN_ABI_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleDescriptor {
    pub abi_version: u32,
    pub name: &'static str,
    pub specifier: &'static str,
    pub typescript: String,
    pub exports: Vec<&'static str>,
    /// Calling conventions indexed by JavaScript export.
    pub export_signatures: BTreeMap<&'static str, String>,
    #[doc(hidden)]
    pub selectable_exports: bool,
}

impl ModuleDescriptor {
    pub fn from_module(module: &abi::Module) -> Result<Self, PluginInitError> {
        Ok(Self {
            abi_version: PLUGIN_ABI_VERSION,
            name: module.name,
            specifier: module.specifier,
            typescript: module
                .typescript_declaration()
                .map_err(PluginInitError::new)?,
            exports: module.export_names().collect(),
            export_signatures: module.export_signatures().map_err(PluginInitError::new)?,
            selectable_exports: false,
        })
    }
}

#[derive(Debug)]
pub struct PluginInitError(String);

impl PluginInitError {
    pub fn new(message: impl fmt::Display) -> Self {
        Self(message.to_string())
    }
}

impl fmt::Display for PluginInitError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(out)
    }
}

impl std::error::Error for PluginInitError {}

pub trait ImpastoError {
    fn scope(&self) -> &'static str;
    fn code(&self) -> &'static str;
    fn message(&self) -> String;
}

pub trait ImpastoPlugin: Send + Sync + 'static {
    fn describe(&self) -> Result<ModuleDescriptor, PluginInitError>;
    fn build_module(&self, ctx: &PluginContext) -> Result<abi::Module, PluginInitError>;

    #[doc(hidden)]
    fn selectable_exports(&self) -> bool {
        false
    }
}

pub trait ImpastoEvents: 'static {
    fn define_types(_types: &mut TsTypes) {}
    fn declarations() -> &'static [abi::EventType];
    fn into_event(self) -> Result<(&'static str, abi::PluginValue), String>;
}

pub type Register = fn(&mut PluginRegistrar);

#[derive(Default)]
pub struct PluginRegistrar {
    plugins: Vec<Box<dyn ImpastoPlugin>>,
}

impl PluginRegistrar {
    pub fn add(&mut self, plugin: impl ImpastoPlugin) {
        self.plugins.push(Box::new(plugin));
    }

    pub fn describe(&self) -> Result<Vec<ModuleDescriptor>, PluginInitError> {
        let mut names = std::collections::BTreeSet::new();
        let mut specifiers = std::collections::BTreeSet::new();
        self.plugins
            .iter()
            .map(|plugin| {
                let mut module = plugin.describe()?;
                module.selectable_exports = plugin.selectable_exports();
                if !names.insert(module.name) || !specifiers.insert(module.specifier) {
                    return Err(PluginInitError::new(format!(
                        "duplicate native module {} ({})",
                        module.specifier, module.name
                    )));
                }
                Ok(module)
            })
            .collect()
    }

    pub fn build(&self, ctx: &PluginContext) -> Result<Vec<abi::Module>, PluginInitError> {
        let descriptions = self.describe()?;
        self.plugins
            .iter()
            .zip(descriptions)
            .map(|(plugin, expected)| {
                let module = plugin
                    .build_module(&ctx.for_module(expected.name))
                    .map_err(|error| {
                        PluginInitError::new(format!("{}: {error}", expected.specifier))
                    })?;
                let mut actual = ModuleDescriptor::from_module(&module)?;
                actual.selectable_exports = plugin.selectable_exports();
                if actual != expected {
                    return Err(PluginInitError::new(format!(
                        "{}: runtime exports differ from the declaration",
                        expected.specifier
                    )));
                }
                Ok(module)
            })
            .collect()
    }
}

/// Linked native plugin registrar and optional build-time descriptor snapshot.
#[derive(Clone, Copy)]
pub struct PluginBundle {
    pub register: Register,
    pub expected: Option<&'static str>,
}

impl PluginBundle {
    /// App-generated plugin bundle verified against the build-time descriptor snapshot.
    pub const fn verified(register: Register, expected: &'static str) -> Self {
        Self {
            register,
            expected: Some(expected),
        }
    }

    /// Framework development host plugin bundle without a build-time manifest check.
    pub const fn bundled(register: Register) -> Self {
        Self {
            register,
            expected: None,
        }
    }
}

#[derive(Default)]
pub struct PluginServices {
    #[cfg(target_os = "android")]
    pub android: Option<os::android::AndroidContext>,
    pub paths: AppPaths,
    pub initial_lifecycle: Lifecycle,
    pub native_channel: Option<os::NativeChannel>,
    pub native_events: Option<os::NativeEventChannel>,
}

#[doc(hidden)]
pub trait NativeObject: Sized + 'static {
    fn into_resource(self) -> Box<dyn abi::NativeResource>;
    fn typescript(types: &mut TsTypes) -> String;
}

#[doc(hidden)]
pub struct BoundResource {
    names: &'static [&'static str],
    bind: Option<Box<dyn FnOnce(CancelToken) -> Vec<abi::Method>>>,
    methods: Vec<abi::Method>,
}

impl BoundResource {
    pub fn new(
        names: &'static [&'static str],
        bind: impl FnOnce(CancelToken) -> Vec<abi::Method> + 'static,
    ) -> Self {
        Self {
            names,
            bind: Some(Box::new(bind)),
            methods: Vec::new(),
        }
    }
}

impl abi::NativeResource for BoundResource {
    fn methods(&self) -> &'static [&'static str] {
        self.names
    }

    fn method(&mut self, name: &str, cancel: &CancelToken) -> Option<abi::Method> {
        if let Some(bind) = self.bind.take() {
            self.methods = bind(cancel.clone());
        }
        self.methods
            .iter()
            .find(|method| method.name == name)
            .cloned()
    }

    fn call(
        &mut self,
        method: &str,
        _: &[abi::PluginValue],
        _: &CancelToken,
    ) -> Result<abi::PluginValue, String> {
        Err(format!("unknown resource method {method:?}"))
    }
}
