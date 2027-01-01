//! Shared native ES module exports for the JSX compiler and QuickJS host.

/// Value exports of the root `"impasto"` native module.
pub const IMPASTO_EXPORTS: &[&str] = &[
    // Reactive core
    "signal",
    "computed",
    "effect",
    "flush",
    "untracked",
    "cleanup",
    "resource",
    "selector",
    "store",
    "reconcile",
    "produce",
    "unwrap",
    "context",
    "ErrorBoundary",
    "Loading",
    "isPending",
    "split",
    "If",
    "Each",
    // Core UI primitives
    "mount",
    "View",
    "Stack",
    "Text",
    "Scroll",
    "Image",
    "Overlay",
    "Input",
    "Canvas",
    "ShaderEffect",
    "PlatformView",
    "List",
    // Theme & environment
    "setTheme",
    "setColorScheme",
    "token",
    "colorScheme",
    "windowMetrics",
    "pointerPosition",
    "compositionCapabilities",
    "platformSettings",
    // Layout, frame & interaction
    "onLayout",
    "onFrame",
    "requestFrame",
    "createFrameClock",
    "createAnimationLoop",
    "createScrollController",
    "createListPool",
    "createListStore",
    "prefetchImage",
    "clearImageCache",
    "onBack",
    "onBackGesture",
    "setBackEnabled",
    "setFrameRatePolicy",
    "requestFrameRate",
    "bindKeymap",
    "focused",
    "dismissKeyboard",
    "registerTopLayer",
];

/// Value exports of the `"impasto/motion"` native module.
pub const IMPASTO_MOTION_EXPORTS: &[&str] = &[
    "animate",
    "motionValue",
    "add",
    "sub",
    "mul",
    "div",
    "mod",
    "interpolate",
    "diffClamp",
    "bindMotion",
    "bindScroll",
    "timing",
    "spring",
    "decay",
    "keyframes",
    "delay",
    "sequence",
    "parallel",
    "stagger",
    "loop",
    "play",
    "createMotion",
];

/// Value exports of the `"impasto/canvas"` native module.
pub const IMPASTO_CANVAS_EXPORTS: &[&str] = &[
    "Path2D",
    "createOffscreenCanvas",
    "invalidateCanvas",
    "registerShaderProgram",
];

/// Value exports of the `"impasto/debug"` native module.
pub const IMPASTO_DEBUG_EXPORTS: &[&str] = &["debug"];

/// Value exports used by compiled JSX, assets, and hot reload.
pub const IMPASTO_RT_EXPORTS: &[&str] = &[
    "list",
    "element",
    "text",
    "append",
    "insert",
    "prop",
    "bindProp",
    "spread",
    "component",
    "cond",
    "each",
    "merge",
    "setup",
    "metaUrl",
    "ref",
    "font",
    "vector",
    "compileHotFactory",
];

/// Native module declarations used by the player, bundler, declarations, and both IQJS compilation modes.
pub const MODULES: [(&str, &[&str]); 5] = [
    ("impasto", IMPASTO_EXPORTS),
    ("impasto/motion", IMPASTO_MOTION_EXPORTS),
    ("impasto/canvas", IMPASTO_CANVAS_EXPORTS),
    ("impasto/debug", IMPASTO_DEBUG_EXPORTS),
    ("impasto:rt", IMPASTO_RT_EXPORTS),
];

/// Returns the exports of an Impasto native module.
pub fn exports(module: &str) -> Option<&'static [&'static str]> {
    MODULES
        .iter()
        .find(|(name, _)| *name == module)
        .map(|(_, names)| *names)
}

/// Returns the public native module exporting `symbol`, excluding `"impasto:rt"`.
pub fn module_of(symbol: &str) -> Option<&'static str> {
    MODULES
        .iter()
        .find(|(name, names)| *name != "impasto:rt" && names.contains(&symbol))
        .map(|(name, _)| *name)
}

pub use impasto::shader::{MAX_SHADER_SOURCE_BYTES, MAX_SHADER_UNIFORM_BYTES};
