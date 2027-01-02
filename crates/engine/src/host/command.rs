pub use embedder::bridge::{SurfaceId, SurfaceTarget};
pub use embedder::vsync::FrameToken;

/// Diagnostics queries that must run on the owning script lane.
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
