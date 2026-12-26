//! Attaches the native plugin registry to a window session.

use std::sync::Arc;

use impasto::{
    AppPaths, BlockingTask, FutureTask, PluginContext, PluginRegistrar, Register, Runtime,
    RuntimeBackend,
};
use serde_json::{Value, json};

use crate::{BootError, Command, TaskRunner, queue::Inbox};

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
    pub android: Option<impasto::os::android::AndroidContext>,
    pub paths: AppPaths,
    pub initial_lifecycle: impasto::Lifecycle,
    pub native_channel: Option<impasto::os::NativeChannel>,
    pub native_events: Option<impasto::os::NativeEventChannel>,
}

pub(crate) struct WindowBindings {
    pub(crate) images: impasto::image::ImageRegistry,
    pub(crate) initial_url: Option<String>,
    pub(crate) session: crate::WindowSession,
    pub(crate) restoration: Option<crate::Restoration>,
    pub(crate) diagnostics: Option<Arc<crate::DiagnosticsStore>>,
    pub(crate) snapshot: crate::diagnostics::snapshot::SnapshotConfig,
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
    native_events: Option<impasto::os::NativeEventChannel>,
}

impl PluginSession {
    pub(crate) fn lifecycle(&self, state: engine::session::Lifecycle) {
        use engine::session::Lifecycle as Host;
        use impasto::Lifecycle;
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
        self.lifecycle(engine::session::Lifecycle::Detached);
    }
}

pub(crate) struct AttachPlugins<'a> {
    pub(crate) plugins: Option<PluginBundle>,
    pub(crate) modules: Vec<impasto::abi::Module>,
    pub(crate) services: PluginServices,
    pub(crate) bindings: WindowBindings,
    pub(crate) inbox: &'a Arc<Inbox>,
    pub(crate) runtime_handle: tokio::runtime::Handle,
    pub(crate) io: Arc<dyn TaskRunner>,
    pub(crate) main: Option<Arc<dyn TaskRunner>>,
}

pub(crate) fn attach(
    args: AttachPlugins<'_>,
) -> Result<(impasto::abi::ModuleRegistry, Option<PluginSession>), BootError> {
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
        return Ok((impasto::abi::ModuleRegistry::new(modules), None));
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
        context.insert_extension(crate::diagnostics::snapshot::source(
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
        impasto::abi::ModuleRegistry::with_extensions(modules, extensions).map_err(plugin_error)?
    } else {
        impasto::abi::ModuleRegistry::try_new(modules.into_iter().chain(extensions).collect())
            .map_err(plugin_error)?
    };
    Ok((registry, Some(session)))
}

pub(crate) fn external_textures(inbox: &Arc<Inbox>) -> impasto::ExternalTextureRegistry {
    let queue = Arc::downgrade(inbox);
    impasto::ExternalTextureRegistry::new(move |name, frame| {
        let Some(queue) = queue.upgrade() else {
            return false;
        };
        let source = format!("external:{name}");
        match frame {
            #[cfg(any(target_os = "ios", target_os = "macos"))]
            impasto::ExternalTextureOp::Publish(impasto::TextureFrame::Metal {
                texture,
                chroma,
                size,
                geometry,
            }) => {
                queue.post(Command::ExternalGpuTexture {
                    source,
                    frame: Some(metal_frame(texture, chroma, size, geometry, false)),
                });
            }
            #[cfg(target_os = "android")]
            impasto::ExternalTextureOp::Publish(impasto::TextureFrame::HardwareBuffer {
                buffer,
                acquire_fence,
                size,
                geometry,
            }) => {
                queue.post(Command::ExternalGpuTexture {
                    source,
                    frame: Some(hardware_buffer_frame(buffer, acquire_fence, size, geometry)),
                });
            }
            impasto::ExternalTextureOp::Publish(impasto::TextureFrame::Rgba(frame)) => {
                let frame = Some(crate::ExternalFrame {
                    cpu_readback: false,
                    size: [frame.width, frame.height],
                    pixels: frame.pixels,
                    geometry: frame.geometry,
                });
                queue.post(Command::ExternalTexture { source, frame });
            }
            impasto::ExternalTextureOp::UpdateGeometry(geometry) => {
                queue.post(Command::ExternalTextureGeometry { source, geometry });
            }
            impasto::ExternalTextureOp::Clear => {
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
#[expect(
    unsafe_code,
    reason = "the SDK retains immutable Metal textures until the HAL release"
)]
pub fn metal_frame(
    texture: impasto::MetalTexture,
    chroma: Option<impasto::MetalNv12Chroma>,
    size: [u32; 2],
    geometry: impasto::FrameGeometry,
    converted: bool,
) -> crate::ImportExternalFrame {
    Box::new(move |raster| {
        let mut image = if let Some(chroma) = &chroma {
            raster.import_metal_planes(&texture, chroma, size)
        } else {
            let lease = texture.clone();
            // SAFETY: the SDK constructor requires an immutable, retained Metal texture.
            unsafe { raster.import_metal_texture(texture.as_ptr(), size, move || drop(lease)) }
        }?;
        image.geometry = geometry;
        if converted {
            image.upload.external_direct_import = 0;
            image.upload.external_gpu_convert = 1;
        }
        Some(image)
    })
}

#[cfg(target_os = "android")]
#[expect(
    unsafe_code,
    reason = "the SDK retains immutable AndroidHardwareBuffer leases until GPU retirement"
)]
fn hardware_buffer_frame(
    buffer: impasto::AndroidHardwareBuffer,
    acquire_fence: Option<Arc<std::os::fd::OwnedFd>>,
    size: [u32; 2],
    geometry: impasto::FrameGeometry,
) -> crate::ImportExternalFrame {
    Box::new(move |raster| {
        let fence = match acquire_fence.as_ref() {
            Some(fd) => Some(fd.try_clone().ok()?),
            None => None,
        };
        let ptr = std::ptr::NonNull::new(buffer.as_ptr().cast_mut())?;
        let lease = buffer.clone();
        // SAFETY: the SDK constructor guarantees a live, GPU-sampleable AHardwareBuffer
        // whose backing storage remains immutable until `lease` drops after GPU retirement.
        let mut image = unsafe {
            raster
                .import_android_texture_fenced(
                    ptr,
                    fence,
                    raster::PixelSize::new(size[0], size[1]),
                    move || {
                        lease.set_release(impasto::HardwareBufferRelease::Completed);
                        drop(lease);
                    },
                )
                .ok()??
        };
        image.geometry = geometry;
        Some(image)
    })
}
