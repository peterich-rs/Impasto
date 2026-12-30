//! Unified Impasto framework facade and native Rust plugin SDK.

extern crate self as impasto;

pub use engine::plugin::image;
pub use engine::plugin::network;
pub use engine::plugin::os;
pub use engine::plugin::runtime;
pub use engine::plugin::thread;

#[cfg(target_os = "android")]
pub use engine::plugin::AndroidHardwareBuffer;
#[cfg(target_env = "ohos")]
pub use engine::plugin::OhosNativeBuffer;
pub use engine::plugin::{
    AppPaths, BlockingTask, BoundResource, Bytes, CancelToken, CanonicalPathLease,
    CanonicalPathRegistry, DiagnosticsSink, DiagnosticsSource, EventEmitter, ExternalFrame,
    ExternalTexture, ExternalTextureOp, ExternalTextureRegistry, FrameGeometry, FromPluginValue,
    FutureTask, HardwareBufferCapabilities, ImpastoError, ImpastoEvents, ImpastoPlugin,
    ImpastoType, IntoPluginValue, Lifecycle, ModuleDescriptor, NativeObject, PLUGIN_ABI_VERSION,
    PathError, PathReserveError, PluginBundle, PluginContext, PluginInitError, PluginRegistrar,
    PluginServices, Register, Rotation, Runtime, RuntimeBackend, Subscription, SurfaceTransform,
    Task, TaskError, TextureError, TextureFrame, TsTypes, TypedSendError, TypedSink, WindowState,
    YuvMatrix, canonicalize_target, normalize_lexical_path,
};
#[cfg(any(target_os = "android", target_env = "ohos"))]
pub use engine::plugin::{HardwareBufferRelease, NativeHardwareBuffer};
#[cfg(any(target_os = "ios", target_os = "macos"))]
pub use engine::plugin::{MetalNv12Chroma, MetalTexture};
pub use impasto_macros::{
    ImpastoError, ImpastoEvents, ImpastoType, export, method, module, object,
};
pub use tracing;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[doc(hidden)]
pub mod macro_support {
    pub use engine::plugin::runtime::scoped;
    pub use engine::plugin::value::{decode_arg, decode_field, encode_error, finish_value};

    pub trait ExportSelection {
        const SPECIFIER: &'static str;
        const TABLE: Option<&'static str> = None;
    }

    pub struct AllExports;

    impl ExportSelection for AllExports {
        const SPECIFIER: &'static str = "";
    }

    /// The generated table lists only modules whose bindings should be trimmed.
    pub const fn native_export_enabled<S: ExportSelection>(name: &str) -> bool {
        let Some(table) = S::TABLE else {
            return true;
        };
        let bytes = table.as_bytes();
        let specifier = S::SPECIFIER.as_bytes();
        let name = name.as_bytes();
        let mut cursor = 0;
        let mut selected = false;
        while cursor < bytes.len() {
            let start = cursor;
            while cursor < bytes.len() && bytes[cursor] != b'\t' && bytes[cursor] != b'\n' {
                cursor += 1;
            }
            let module = same_bytes(bytes, start, cursor, specifier);
            if cursor == bytes.len() || bytes[cursor] == b'\n' {
                cursor += 1;
                continue;
            }
            cursor += 1;
            let start = cursor;
            while cursor < bytes.len() && bytes[cursor] != b'\n' {
                cursor += 1;
            }
            if module {
                selected = true;
                if same_bytes(bytes, start, cursor, name) {
                    return true;
                }
            }
            cursor += 1;
        }
        !selected
    }

    const fn same_bytes(bytes: &[u8], start: usize, end: usize, expected: &[u8]) -> bool {
        if end - start != expected.len() {
            return false;
        }
        let mut index = 0;
        while index < expected.len() {
            if bytes[start + index] != expected[index] {
                return false;
            }
            index += 1;
        }
        true
    }
}

pub mod abi {
    pub use engine::abi::*;
}

pub mod ui {
    pub use engine::{
        Error, LayoutError, NodeId, Rect, canvas, cast, geometry, input, motion, scene, semantics,
        text, tree,
    };
}

pub mod session {
    pub use engine::session::*;
}

pub mod style {
    pub use engine::style::*;
}

pub mod shader {
    pub use engine::shader::*;
}

pub mod diagnostics {
    pub use engine::diagnostics::*;
}

#[cfg(feature = "raster")]
pub mod raster {
    pub use engine::raster::*;
}

#[cfg(feature = "host")]
pub mod host {
    pub use engine::host::*;
}

#[cfg(feature = "host")]
pub mod app {
    use std::sync::Arc;

    pub use engine::host::HostEngineBackendFactory;
    pub use engine::plugin::{PluginBundle, PluginServices};
    pub use engine::session::{ProgramLoader, ProgramRequest};

    /// Installs the 4-object backend factory for the current process.
    pub fn install_backend_factory(loader: Arc<dyn ProgramLoader>) {
        HostEngineBackendFactory::install(loader);
    }

    #[cfg(target_os = "macos")]
    pub mod macos {
        use std::process::ExitCode;
        use std::sync::Arc;

        pub use engine::embedder::macos::install_plugins;
        pub use engine::plugin::PluginBundle;

        use crate::app::HostEngineBackendFactory;
        use crate::session::ProgramLoader;

        /// Installs the 4-object backend factory and application plugin bundle for
        /// control-inverted AppKit hosts (`ImpastoRuntime` / `ImpastoWindow` /
        /// `ImpastoSurface` / `ImpastoScriptContext`).
        pub fn install_app(loader: Arc<dyn ProgramLoader>, plugins: PluginBundle) -> bool {
            HostEngineBackendFactory::install(loader);
            install_plugins(plugins)
        }

        /// Thin CLI default runner launching one window over the 4-object backend factory.
        pub fn main_with_factory(
            loader: Arc<dyn ProgramLoader>,
            plugins: Option<PluginBundle>,
        ) -> ExitCode {
            engine::embedder::macos::main_with_factory(
                Arc::new(HostEngineBackendFactory::new(loader)),
                plugins,
            )
        }
    }

    #[cfg(target_os = "ios")]
    pub mod ios {
        use std::sync::Arc;

        pub use engine::embedder::ios::*;

        use crate::app::HostEngineBackendFactory;
        use crate::session::ProgramLoader;

        /// Installs both the 4-object backend factory and the application plugin bundle.
        pub fn install_app(loader: Arc<dyn ProgramLoader>, plugins: PluginBundle) -> bool {
            HostEngineBackendFactory::install(loader);
            install_plugins(plugins)
        }
    }

    #[cfg(target_os = "android")]
    pub mod android {
        use std::sync::Arc;

        pub use engine::embedder::android::*;

        use crate::app::HostEngineBackendFactory;
        use crate::session::ProgramLoader;

        /// Installs both the 4-object backend factory and the application plugin bundle.
        pub fn install_app(loader: Arc<dyn ProgramLoader>, plugins: PluginBundle) -> bool {
            HostEngineBackendFactory::install(loader);
            install_plugins(plugins)
        }
    }

    #[cfg(target_env = "ohos")]
    pub mod ohos {
        use std::sync::Arc;

        pub use engine::embedder::ohos::*;

        use crate::app::HostEngineBackendFactory;
        use crate::session::ProgramLoader;

        /// Installs both the 4-object backend factory and the application plugin bundle.
        pub fn install_app(loader: Arc<dyn ProgramLoader>, plugins: PluginBundle) -> bool {
            HostEngineBackendFactory::install(loader);
            install_plugins(plugins)
        }
    }
}
