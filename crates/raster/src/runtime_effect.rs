//! Runtime shader diagnostics for custom effects.

use engine::scene::ShaderProgramId;

/// A shader rejected before it can affect the enclosing frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EffectFailure {
    pub shader: ShaderProgramId,
    pub reason: String,
}
