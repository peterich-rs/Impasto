//! Attaches the native plugin registry to a window session.

use std::sync::Arc;

use embedder::plugin::{
    BlockingTask, FutureTask, PluginContext, PluginRegistrar, Runtime, RuntimeBackend,
};
use serde_json::{Value, json};

pub use embedder::plugin::{PluginBundle, PluginServices};

use crate::host::{BootError, Command, TaskRunner, queue::Inbox};

pub(crate) struct WindowBindings {
    pub(crate) images: embedder::plugin::image::ImageRegistry,
    pub(crate) initial_url: Option<String>,
    pub(crate) session: crate::host::WindowSession,
    pub(crate) restoration: Option<crate::host::Restoration>,
    pub(crate) diagnostics: Option<Arc<crate::host::DiagnosticsStore>>,
    pub(crate) snapshot: crate::host::diagnostics::snapshot::SnapshotConfig,
}

struct Backend {
    runtime: tokio::runtime::Handle,
    io: Arc<dyn TaskRunner>,
    main: Option<Arc<dyn TaskRunner>>,
}

impl RuntimeBackend for Backend {
    fn spawn(&self, task: FutureTask) {
        drop(self.runtime.spawn(task));
    }

    fn spawn_blocking(&self, task: BlockingTask) {
        self.io.post(task);
    }

    fn spawn_main(&self, task: BlockingTask) {
        if let Some(main) = &self.main {
            main.post(task);
        }
    }
}

pub(crate) struct PluginSession {
    context: PluginContext,
    native_events: Option<embedder::plugin::os::NativeEventChannel>,
}

impl PluginSession {
    pub(crate) fn lifecycle(&self, state: crate::session::Lifecycle) {
        use crate::session::Lifecycle as Host;
        use embedder::plugin::Lifecycle;
        if state == Host::Detached
            && let Some(events) = &self.native_events
        {
            events.close();
        }
        self.context.dispatch_lifecycle(match state {
            Host::Resumed => Lifecycle::Resumed,
            Host::Inactive => Lifecycle::Inactive,
            Host::Hidden => Lifecycle::Hidden,
            Host::Paused => Lifecycle::Paused,
            Host::Detached => Lifecycle::Detached,
        });
    }

    pub(crate) fn window_focus(&self, focused: bool) {
        self.context.dispatch_window_focus(focused);
    }

    pub(crate) fn open_url(&self, url: &str) {
        self.context.dispatch_open_url(url);
    }

    pub(crate) fn window_state_changed(&self, key: &str) {
        self.context.dispatch_window_state(key);
    }
}

impl Drop for PluginSession {
    fn drop(&mut self) {
        self.lifecycle(crate::session::Lifecycle::Detached);
    }
}

pub(crate) struct AttachPlugins<'a> {
    pub(crate) plugins: Option<PluginBundle>,
    pub(crate) modules: Vec<embedder::plugin::abi::Module>,
    pub(crate) services: PluginServices,
    pub(crate) bindings: WindowBindings,
    pub(crate) inbox: &'a Arc<Inbox>,
    pub(crate) runtime_handle: tokio::runtime::Handle,
    pub(crate) io: Arc<dyn TaskRunner>,
    pub(crate) main: Option<Arc<dyn TaskRunner>>,
}

pub(crate) fn attach(
    args: AttachPlugins<'_>,
) -> Result<(embedder::plugin::abi::ModuleRegistry, Option<PluginSession>), BootError> {
    let AttachPlugins {
        plugins,
        modules,
        services,
        bindings,
        inbox,
        runtime_handle,
        io,
        main,
    } = args;
    let Some(plugins) = plugins else {
        return Ok((embedder::plugin::abi::ModuleRegistry::new(modules), None));
    };
    let mut registrar = PluginRegistrar::default();
    (plugins.register)(&mut registrar);
    let descriptions = registrar.describe().map_err(plugin_error)?;
    if let Some(expected) = plugins.expected {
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
        if matches!(entry.specifier, "impasto" | "impasto:rt") {
            return Err(BootError::Platform(format!(
                "native module {} uses a reserved name",
                entry.specifier
            )));
        }
    }
    let runtime = Runtime::new(Backend {
        runtime: runtime_handle,
        io,
        main,
    });
    let queue = Arc::downgrade(inbox);
    let mut context = PluginContext::new(runtime, services.paths, move |event| {
        let Some(queue) = queue.upgrade() else {
            return false;
        };
        queue.post_plugin_event(event)
    });
    context = context
        .with_images(bindings.images)
        .with_initial_url(bindings.initial_url)
        .with_window_state(bindings.session, bindings.restoration);
    if let Some(hub) = bindings.diagnostics {
        context = context.with_diagnostics(Arc::clone(&hub) as _);
        context.insert_extension(crate::host::diagnostics::snapshot::source(
            hub,
            context.clone(),
            bindings.snapshot,
        ));
    }
    if let Some(channel) = services.native_channel {
        context.insert_extension(channel);
    }
    if let Some(events) = &services.native_events {
        context.insert_extension(events.clone());
    }
    context = context.with_textures(external_textures(inbox));
    #[cfg(target_os = "android")]
    if let Some(android) = services.android {
        context = context.with_android(android);
    }
    context.dispatch_lifecycle(services.initial_lifecycle);
    let session = PluginSession {
        context,
        native_events: services.native_events,
    };
    let extensions = registrar.build(&session.context).map_err(plugin_error)?;
    let registry = if plugins.expected.is_some() {
        embedder::plugin::abi::ModuleRegistry::with_extensions(modules, extensions)
            .map_err(plugin_error)?
    } else {
        embedder::plugin::abi::ModuleRegistry::try_new(
            modules.into_iter().chain(extensions).collect(),
        )
        .map_err(plugin_error)?
    };
    Ok((registry, Some(session)))
}

pub(crate) fn external_textures(inbox: &Arc<Inbox>) -> embedder::plugin::ExternalTextureRegistry {
    let queue = Arc::downgrade(inbox);
    embedder::plugin::ExternalTextureRegistry::new(move |name, frame| {
        let Some(queue) = queue.upgrade() else {
            return false;
        };
        let source = format!("external:{name}");
        match frame {
            #[cfg(any(target_os = "ios", target_os = "macos"))]
            embedder::plugin::ExternalTextureOp::Publish(
                embedder::plugin::TextureFrame::Metal {
                    texture,
                    chroma,
                    size,
                    geometry,
                },
            ) => {
                queue.post(Command::ExternalGpuTexture {
                    source,
                    frame: Some(metal_frame(texture, chroma, size, geometry, false)),
                });
            }
            #[cfg(any(target_os = "android", target_env = "ohos"))]
            embedder::plugin::ExternalTextureOp::Publish(
                embedder::plugin::TextureFrame::HardwareBuffer {
                    buffer,
                    acquire_fence,
                    size,
                    geometry,
                },
            ) => {
                queue.post(Command::ExternalGpuTexture {
                    source,
                    frame: Some(hardware_buffer_frame(buffer, acquire_fence, size, geometry)),
                });
            }
            embedder::plugin::ExternalTextureOp::Publish(embedder::plugin::TextureFrame::Rgba(
                frame,
            )) => {
                let frame = Some(crate::host::ExternalFrame {
                    cpu_readback: false,
                    size: [frame.width, frame.height],
                    pixels: frame.pixels,
                    geometry: frame.geometry,
                });
                queue.post(Command::ExternalTexture { source, frame });
            }
            embedder::plugin::ExternalTextureOp::UpdateGeometry(geometry) => {
                queue.post(Command::ExternalTextureGeometry { source, geometry });
            }
            embedder::plugin::ExternalTextureOp::Clear => {
                queue.post(Command::ExternalTexture {
                    source,
                    frame: None,
                });
            }
        }
        true
    })
}

fn plugin_error(error: impl std::fmt::Display) -> BootError {
    BootError::Platform(error.to_string())
}

#[cfg(any(target_os = "ios", target_os = "macos"))]
pub use embedder::bridge::metal_frame;

#[cfg(any(target_os = "android", target_env = "ohos"))]
#[expect(
    unsafe_code,
    reason = "the SDK retains immutable NativeHardwareBuffer leases until GPU retirement"
)]
fn hardware_buffer_frame(
    buffer: embedder::plugin::NativeHardwareBuffer,
    acquire_fence: Option<Arc<std::os::fd::OwnedFd>>,
    size: [u32; 2],
    geometry: embedder::plugin::FrameGeometry,
) -> crate::host::ImportExternalFrame {
    Box::new(move |raster| {
        let fence = match acquire_fence.as_ref() {
            Some(fd) => Some(fd.try_clone().ok()?),
            None => None,
        };
        let ptr = std::ptr::NonNull::new(buffer.as_ptr().cast_mut())?;
        #[cfg(target_os = "android")]
        let handle = embedder::types::HardwareBufferHandle::AndroidAhb(ptr);
        #[cfg(target_env = "ohos")]
        let handle = embedder::types::HardwareBufferHandle::OhosNativeBuffer(ptr);
        let lease = buffer.clone();
        // SAFETY: the SDK constructor guarantees a live, GPU-sampleable hardware buffer
        // whose backing storage remains immutable until `lease` drops after GPU retirement.
        let mut boxed = unsafe {
            raster
                .import_hardware_buffer(
                    handle,
                    fence,
                    crate::raster::PixelSize::new(size[0], size[1]),
                    Box::new(move || {
                        lease.set_release(embedder::plugin::HardwareBufferRelease::Completed);
                        drop(lease);
                    }),
                )
                .ok()??
        };
        if let Some(image) = boxed.downcast_mut::<crate::raster::GpuImage>() {
            image.geometry = geometry;
        }
        Some(boxed)
    })
}
