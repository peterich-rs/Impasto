use thiserror::Error;

#[derive(Debug, Error)]
pub enum LayoutError {
    #[error("invalid layout node {0}")]
    InvalidNode(u32),
}

#[derive(Debug, Error)]
pub enum Error {
    #[error("layout must complete before recording")]
    LayoutRequired,
    #[error(transparent)]
    Layout(#[from] LayoutError),
    #[error("node is not in this tree")]
    UnknownNode,
    #[error("node identity space exhausted")]
    NodeIdsExhausted,
    #[error("the tree has no root")]
    NoRoot,
    #[error("this node cannot have children")]
    NotAParent,
    #[error("node is not a child of this parent")]
    NotAChild,
    #[error("this node is not text")]
    NotText,
    #[error("node is the wrong kind for this operation")]
    WrongKind,
    #[error("node is not focusable")]
    NotFocusable,
    #[error("flex grow must be non-negative")]
    NegativeGrow,
    #[error("numeric value is not usable")]
    BadNumber,
    #[error(transparent)]
    Style(#[from] crate::style::StyleError),
    #[error(transparent)]
    Canvas(#[from] crate::canvas::CanvasError),
    #[error(transparent)]
    Shader(#[from] crate::scene::ShaderError),
}
