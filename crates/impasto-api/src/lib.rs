//! Shared native ES module exports for the JSX compiler and QuickJS host.

/// Value exports of the public native module.
pub const IMPASTO_EXPORTS: &[&str] = &[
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
    "setTheme",
    "setColorScheme",
    "token",
    "colorScheme",
    "onLayout",
    "onFrame",
    "requestFrame",
    "createFrameClock",
    "createAnimationLoop",
    "createScrollController",
    "createListPool",
    "createListStore",
    "windowMetrics",
    "pointerPosition",
    "compositionCapabilities",
    "platformSettings",
    "Path2D",
    "createOffscreenCanvas",
    "prefetchImage",
    "clearImageCache",
    "registerShaderProgram",
    "onBack",
    "onBackGesture",
    "setBackEnabled",
    "setFrameRatePolicy",
    "requestFrameRate",
    "bindKeymap",
    "focused",
    "dismissKeyboard",
    "registerTopLayer",
    "animate",
    "stopAnimation",
    "motionValue",
    "add",
    "subtract",
    "multiply",
    "divide",
    "modulo",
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
    "invalidateCanvas",
    "debug",
];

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

/// Native module declarations used by the player and both IQJS compilation modes.
pub const MODULES: [(&str, &[&str]); 2] = [
    ("impasto", IMPASTO_EXPORTS),
    ("impasto:rt", IMPASTO_RT_EXPORTS),
];

/// Returns the exports of an Impasto native module.
pub fn exports(module: &str) -> Option<&'static [&'static str]> {
    MODULES
        .iter()
        .find(|(name, _)| *name == module)
        .map(|(_, names)| *names)
}

/// Maximum length of an SkSL program accepted by the linker and player.
pub const MAX_SHADER_SOURCE_BYTES: usize = 64 * 1024;
/// Maximum length of a packed shader uniform buffer.
pub const MAX_SHADER_UNIFORM_BYTES: usize = 32 * size_of::<f32>();
