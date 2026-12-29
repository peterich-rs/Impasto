use std::sync::Arc;

use crate::input::PointerEvent;
use crate::session::{FrameTime, InputEvent, IoEvent, Metrics, PlatformSettings};

pub use embedder::bridge::{SurfaceId, SurfaceTarget};
pub use embedder::vsync::FrameToken;

use crate::host::Lifecycle;
use crate::host::images::{ImageHandle, ImageReady};

/// Diagnostics queries that must run on the owning UI queue.
#[cfg(any(debug_assertions, feature = "devtools-server"))]
#[derive(Debug)]
pub enum DevtoolsQuery {
    JsMemoryDetail,
    JsResources,
    JsRunGc,
    JsEval {
        source: String,
    },
    SetSampler {
        owner: u64,
        config: crate::session::SamplerConfig,
    },
    ClearSampler {
        owner: u64,
    },
    ViewLayoutIssues,
    ViewSnapshot {
        max_nodes: usize,
    },
    ViewProbe {
        x: f32,
        y: f32,
    },
    ViewSetOverlay {
        owner: u64,
        config: crate::diagnostics::devtools_protocol::OverlayConfig,
    },
    ClearOverlay {
        owner: u64,
    },
    ViewRepaintLeaderboard {
        limit: usize,
    },
}

pub enum Command {
    #[cfg(any(debug_assertions, feature = "devtools-server"))]
    Devtools {
        query: DevtoolsQuery,
        reply: tokio::sync::oneshot::Sender<Result<Vec<u8>, String>>,
    },
    Pointer(PointerEvent),
    #[doc(hidden)]
    PointerMoves {
        event: PointerEvent,
        history: Box<crate::input::PointerHistory>,
    },
    Input(InputEvent),
    BackGesture(crate::session::BackGesture),
    /// The user hid the platform keyboard. The session blurs on the next frame.
    ImeDismissed,
    Metrics(Metrics),
    WindowDisplay(crate::session::WindowDisplay),
    PowerSource(crate::host::PowerSource),
    WindowStateChanged(String),
    Settings(PlatformSettings),
    Lifecycle(Lifecycle),
    /// The window is visible again. The installed display list may be off the glass.
    Invalidate,
    /// The platform asked the process to drop caches. The next frame resubmits.
    MemoryWarning,
    WindowFocus(bool),
    PointerExit(PointerEvent),
    SemanticsEnabled(bool),
    AutofillEnabled(bool),
    SemanticsAction(crate::semantics::SemanticsAction),
    /// A URL that arrived after the session exists. The render thread calls `Session::set_launch_url`.
    LaunchUrl(String),
    /// Staged UTF-8 debug update sent by the driver.
    #[cfg(debug_assertions)]
    Development {
        action: crate::host::dev_channel::Action,
        reply: std::sync::mpsc::SyncSender<Result<&'static str, String>>,
    },
    SurfaceReady(SurfaceTarget),
    SurfaceChanged {
        id: SurfaceId,
        metrics: Metrics,
        pixels: crate::raster::PixelSize,
    },
    SurfaceDestroyed {
        id: SurfaceId,
    },
    ImageReady(ImageReady),
    AnimationFrame {
        bucket: u8,
        handle: ImageHandle,
        playback: Arc<embedder::plugin::CancelToken>,
    },
    PrefetchReady {
        source: Arc<str>,
        bucket: u8,
        ready: ImageReady,
    },
    DiskCacheCleared(u64, crate::session::ImageCacheScope),
    ExternalTexture {
        source: String,
        frame: Option<crate::host::images::ExternalFrame>,
    },
    ExternalTextureRejected,
    ExternalTextureGeometry {
        source: String,
        geometry: embedder::plugin::FrameGeometry,
    },
    ExternalGpuTexture {
        source: String,
        frame: Option<crate::host::images::ImportExternalFrame>,
    },
    /// Reclaim retired external GPU texture leases after GPU frame completion.
    PollRetiredTextures,
    /// Drop one cache key and ask the render thread for another frame.
    ReloadImage(String),
    ImageSchemeChanged(String),
    JsIo(crate::session::Delivery),
    /// I/O from hosts that submit work without a runtime route.
    Io(IoEvent),
    /// A timer deadline arrived. The render thread runs one frame.
    Wake,
    /// Delayed UI wake stamped with its scheduling ticket.
    Deadline {
        ticket: u64,
    },
    /// Raster is approaching a list window edge and still owns vsync.
    PrefetchCompositorWindow {
        generation: u64,
        time: FrameTime,
    },
    /// Raster reached a motion or scheduling boundary and returned frame ownership to UI.
    CommitCompositorState {
        generation: u64,
        snapshot: Option<Arc<crate::scene::CompositorSnapshot>>,
        time: Option<FrameTime>,
    },
    Frame {
        token: FrameToken,
        time: FrameTime,
    },
    Shutdown,
}

impl Command {
    /// Whether this command carries interactive user input that should arm vsync
    /// synchronously when posted on the active UI/platform thread.
    #[must_use]
    pub const fn is_interactive_input(&self) -> bool {
        matches!(
            self,
            Self::Pointer(_)
                | Self::PointerMoves { .. }
                | Self::PointerExit(_)
                | Self::Input(_)
                | Self::ImeDismissed
                | Self::BackGesture(_)
                | Self::SemanticsAction(_)
        )
    }
}

impl From<embedder::PlatformCommand> for Command {
    fn from(command: embedder::PlatformCommand) -> Self {
        use embedder::PlatformCommand as P;
        match command {
            P::Pointer(e) => Self::Pointer(e),
            P::PointerMoves { event, history } => Self::PointerMoves { event, history },
            P::Input(e) => Self::Input(e),
            P::BackGesture(g) => Self::BackGesture(g),
            P::ImeDismissed => Self::ImeDismissed,
            P::Metrics(m) => Self::Metrics(m),
            P::WindowDisplay(d) => Self::WindowDisplay(d),
            P::PowerSource(p) => Self::PowerSource(p),
            P::WindowStateChanged(k) => Self::WindowStateChanged(k),
            P::Settings(s) => Self::Settings(s),
            P::Lifecycle(l) => Self::Lifecycle(l),
            P::Invalidate => Self::Invalidate,
            P::MemoryWarning => Self::MemoryWarning,
            P::WindowFocus(f) => Self::WindowFocus(f),
            P::PointerExit(e) => Self::PointerExit(e),
            P::SemanticsEnabled(e) => Self::SemanticsEnabled(e),
            P::AutofillEnabled(e) => Self::AutofillEnabled(e),
            P::SemanticsAction(a) => Self::SemanticsAction(a),
            P::LaunchUrl(u) => Self::LaunchUrl(u),
            #[cfg(debug_assertions)]
            P::Development { action, reply } => Self::Development { action, reply },
            P::SurfaceReady(t) => Self::SurfaceReady(t),
            P::SurfaceChanged {
                id,
                metrics,
                pixels,
            } => Self::SurfaceChanged {
                id,
                metrics,
                pixels,
            },
            P::SurfaceDestroyed { id } => Self::SurfaceDestroyed { id },
            P::ExternalTexture { source, frame } => Self::ExternalTexture { source, frame },
            P::ExternalTextureRejected => Self::ExternalTextureRejected,
            P::ExternalTextureGeometry { source, geometry } => {
                Self::ExternalTextureGeometry { source, geometry }
            }
            P::ExternalGpuTexture { source, frame } => Self::ExternalGpuTexture { source, frame },
            P::ReloadImage(s) => Self::ReloadImage(s),
            P::ImageSchemeChanged(s) => Self::ImageSchemeChanged(s),
            P::Shutdown => Self::Shutdown,
        }
    }
}

/// Short name for the watchdog. Every variant is named so a new command fails to compile.
pub(crate) fn command_tag(command: &Command) -> &'static str {
    match command {
        Command::Pointer(_) | Command::PointerMoves { .. } => "pointer",
        Command::Input(_) => "input",
        Command::BackGesture(_) => "back",
        Command::ImeDismissed => "ime",
        Command::Metrics(_) | Command::WindowDisplay(_) => "metrics",
        Command::Settings(_) | Command::PowerSource(_) => "settings",
        Command::Lifecycle(_) => "lifecycle",
        Command::Invalidate => "invalidate",
        Command::MemoryWarning => "memory",
        Command::WindowFocus(_) => "focus",
        Command::PointerExit(_) => "pointer-exit",
        Command::WindowStateChanged(_) => "window state",
        Command::SemanticsEnabled(_)
        | Command::AutofillEnabled(_)
        | Command::SemanticsAction(_) => "semantics",
        Command::LaunchUrl(_) => "launch",
        #[cfg(debug_assertions)]
        Command::Development { .. } => "development update",
        Command::SurfaceReady(_)
        | Command::SurfaceChanged { .. }
        | Command::SurfaceDestroyed { .. } => "surface",
        Command::ImageReady(_)
        | Command::AnimationFrame { .. }
        | Command::PrefetchReady { .. }
        | Command::DiskCacheCleared(..)
        | Command::ExternalTexture { .. }
        | Command::ExternalTextureRejected
        | Command::ExternalTextureGeometry { .. }
        | Command::ExternalGpuTexture { .. }
        | Command::PollRetiredTextures => "image",
        Command::ReloadImage(_) | Command::ImageSchemeChanged(_) => "reload",
        Command::JsIo(_) => "js io",
        Command::Io(IoEvent::Plugin { .. }) => "plugin",
        Command::Io(IoEvent::NativeStream { .. }) => "native stream",
        Command::Io(IoEvent::Host(_)) => "host event",
        #[cfg(any(debug_assertions, feature = "devtools-server"))]
        Command::Devtools { .. } => "devtools",
        Command::Wake | Command::Deadline { .. } => "wake",
        Command::CommitCompositorState { .. } => "animation handoff",
        Command::PrefetchCompositorWindow { .. } => "list prefetch",
        Command::Frame { .. } => "frame",
        Command::Shutdown => "shutdown",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wake_and_frame_have_stable_tags() {
        assert_eq!(command_tag(&Command::Wake), "wake");
        assert_eq!(
            command_tag(&Command::Frame {
                token: FrameToken(1),
                time: FrameTime::at(0.0),
            }),
            "frame"
        );
        assert_eq!(command_tag(&Command::Shutdown), "shutdown");
    }
}
