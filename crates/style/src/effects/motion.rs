//! Cursors, transitions, keyframe animations, springs, and combined [`Effects`].

use super::*;

/// The pointer's look over a view (`cursor`; iPad, Mac Catalyst and
/// Android with a mouse).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]

pub enum Cursor {
    #[default]
    Auto,
    Default,
    Pointer,
    Text,
    Wait,
    Progress,
    Help,
    Crosshair,
    Move,
    Grab,
    Grabbing,
    NotAllowed,
    ZoomIn,
    ZoomOut,
    ColResize,
    RowResize,
    None,
    /// Resize along the northwest–southeast diagonal (`nwse-resize`).
    NwseResize,
    /// Resize along the northeast–southwest diagonal (`nesw-resize`).
    NeswResize,
}

impl Cursor {
    /// Its CSS name ([`Cursor::parse`]'s input).
    pub fn name(self) -> &'static str {
        match self {
            Cursor::Auto => "auto",
            Cursor::Default => "default",
            Cursor::Pointer => "pointer",
            Cursor::Text => "text",
            Cursor::Wait => "wait",
            Cursor::Progress => "progress",
            Cursor::Help => "help",
            Cursor::Crosshair => "crosshair",
            Cursor::Move => "move",
            Cursor::Grab => "grab",
            Cursor::Grabbing => "grabbing",
            Cursor::NotAllowed => "not-allowed",
            Cursor::ZoomIn => "zoom-in",
            Cursor::ZoomOut => "zoom-out",
            Cursor::ColResize => "col-resize",
            Cursor::RowResize => "row-resize",
            Cursor::None => "none",
            Cursor::NwseResize => "nwse-resize",
            Cursor::NeswResize => "nesw-resize",
        }
    }

    /// Parses a CSS cursor name (resize directions map to their axis).
    pub fn parse(s: &str) -> Option<Cursor> {
        Some(match s {
            "auto" => Cursor::Auto,
            "default" | "context-menu" | "alias" | "copy" | "cell" => Cursor::Default,
            "pointer" => Cursor::Pointer,
            "text" | "vertical-text" => Cursor::Text,
            "wait" => Cursor::Wait,
            "progress" => Cursor::Progress,
            "help" => Cursor::Help,
            "crosshair" => Cursor::Crosshair,
            "move" | "all-scroll" => Cursor::Move,
            "grab" => Cursor::Grab,
            "grabbing" => Cursor::Grabbing,
            "not-allowed" | "no-drop" => Cursor::NotAllowed,
            "zoom-in" => Cursor::ZoomIn,
            "zoom-out" => Cursor::ZoomOut,
            "col-resize" | "e-resize" | "w-resize" | "ew-resize" => Cursor::ColResize,
            "row-resize" | "n-resize" | "s-resize" | "ns-resize" => Cursor::RowResize,
            "nw-resize" | "se-resize" | "nwse-resize" => Cursor::NwseResize,
            "ne-resize" | "sw-resize" | "nesw-resize" => Cursor::NeswResize,
            "none" => Cursor::None,
            _ => return None,
        })
    }
}

/// Whether a view participates in desktop window dragging (`appRegion`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AppRegion {
    #[default]
    None,
    Drag,
    NoDrag,
}

impl AppRegion {
    /// Its CSS name ([`AppRegion::parse`]'s input).
    pub fn name(self) -> &'static str {
        match self {
            AppRegion::None => "none",
            AppRegion::Drag => "drag",
            AppRegion::NoDrag => "no-drag",
        }
    }

    /// Parses an `appRegion` keyword (`"none"`, `"drag"`, or `"no-drag"`).
    pub fn parse(s: &str) -> Option<AppRegion> {
        Some(match s {
            "none" => AppRegion::None,
            "drag" => AppRegion::Drag,
            "no-drag" => AppRegion::NoDrag,
            _ => return None,
        })
    }
}

/// Which property groups a [`Transition`] animates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TransitionProps(pub u8);

impl TransitionProps {
    /// Background, border, outline, shadow and text colors.
    pub const COLORS: u8 = 1;
    /// `opacity`.
    pub const OPACITY: u8 = 2;
    /// `transform`.
    pub const TRANSFORM: u8 = 4;
    /// Box shadows.
    pub const SHADOW: u8 = 8;
    /// Corner radii and border widths.
    pub const SHAPE: u8 = 16;
    /// `clipPath` (CSS's `clip-path`).
    pub const CLIP_PATH: u8 = 32;
    /// `maskImage` (CSS's `mask-image`): gradients of the same shape and
    /// stop count, stop by stop.
    pub const MASK: u8 = 64;
    /// Everything that can transition.
    pub const ALL: u8 = 0x7f;

    /// True if `group` is included.
    #[inline]
    pub fn has(self, group: u8) -> bool {
        self.0 & group != 0
    }
}

/// The timing curve of a transition.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TimingFunction {
    /// Cubic Bézier control points.
    CubicBezier([f32; 4]),
    /// A spring simulation.
    Spring(Spring),
}

/// `transition*`: style changes animate natively instead of jumping.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct Transition {
    /// Properties that animate.
    pub properties: TransitionProps,
    /// Milliseconds.
    pub duration: f32,
    /// Milliseconds before it starts.
    pub delay: f32,
    /// Cubic Bézier `x1, y1, x2, y2` (a `y` outside 0..1 overshoots).
    pub easing: [f32; 4],
    /// A spring's physics it runs on instead of `easing`
    /// (`transitionTimingFunction: "spring(stiffness, damping, mass)"`),
    /// released at rest: it times itself, lasting until it settles
    /// ([`Spring::settle_ms`](Spring::settle_ms)), so
    /// `duration` is not used, nor the spring's `velocity` and
    /// `frame_rate`. A change that arrives mid-way starts again from what
    /// is on screen, at rest.
    pub spring: Option<Spring>,
}

impl Default for Transition {
    /// CSS's initial values: every property, no time, `ease`.
    fn default() -> Self {
        Self {
            properties: TransitionProps(TransitionProps::ALL),
            duration: 0.0,
            delay: 0.0,
            easing: Self::EASE,
            spring: None,
        }
    }
}

impl Transition {
    /// CSS's default curve (`ease`).
    pub const EASE: [f32; 4] = [0.25, 0.1, 0.25, 1.0];

    /// The authored curve or spring.
    pub fn timing_function(&self) -> TimingFunction {
        self.spring.map_or(
            TimingFunction::CubicBezier(self.easing),
            TimingFunction::Spring,
        )
    }

    /// How long it runs once started, in milliseconds: the duration, or
    /// the time its spring takes to settle (its delay not included).
    pub fn run_ms(&self) -> f32 {
        match self.spring {
            Some(spring) => spring.settle_ms(),
            None => self.duration.max(0.0),
        }
    }
}

/// A built-in keyframe animation (Tailwind's `animate-*`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Keyframes {
    /// One turn clockwise.
    Spin,
    /// Scales up to 2× and fades out.
    Ping,
    /// Fades to half opacity and back.
    Pulse,
    /// Jumps up by a quarter of its height and lands.
    Bounce,
}

/// `animation*`: a keyframe animation running natively, forever by default.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct KeyframeAnimation {
    /// What runs.
    pub keyframes: Keyframes,
    /// Milliseconds per iteration.
    pub duration: f32,
    /// Milliseconds before it starts.
    pub delay: f32,
    /// Cubic Bézier `x1, y1, x2, y2` (Bounce uses its own per half).
    pub easing: [f32; 4],
    /// `None` repeats forever.
    pub iterations: Option<u32>,
    /// The highest frame rate it needs, in Hz (`animationFrameRate`);
    /// `None`: the screen's highest. Platforms that can lower their frame
    /// rate honor it.
    pub frame_rate: Option<f32>,
}

impl KeyframeAnimation {
    /// `keyframes` as TS's `animationName` alone runs them: a second per
    /// iteration at a constant pace, forever.
    pub const fn new(keyframes: Keyframes) -> Self {
        Self {
            keyframes,
            duration: 1000.0,
            delay: 0.0,
            easing: [0.0, 0.0, 1.0, 1.0],
            iterations: None,
            frame_rate: None,
        }
    }

    /// `ms` milliseconds per iteration.
    pub const fn duration(mut self, ms: f32) -> Self {
        self.duration = ms;
        self
    }

    /// Starts after `ms` milliseconds.
    pub const fn delay(mut self, ms: f32) -> Self {
        self.delay = ms;
        self
    }

    /// Along the cubic Bézier curve `x1, y1, x2, y2`.
    pub const fn easing(mut self, curve: [f32; 4]) -> Self {
        self.easing = curve;
        self
    }

    /// `count` iterations, then it stops.
    pub const fn iterations(mut self, count: u32) -> Self {
        self.iterations = Some(count);
        self
    }

    /// Needs at most `hz` frames per second (a slow spinner: 30), so the
    /// screen may refresh less often while it is all that moves.
    pub const fn frame_rate(mut self, hz: f32) -> Self {
        self.frame_rate = Some(hz);
        self
    }
}

/// The list-valued effects of a view, shared between equal styles.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Effects {
    /// Box shadows, top layer first (CSS order).
    pub box_shadows: Vec<BoxShadow>,
    /// Gradient backgrounds, top layer first, over `backgroundColor`.
    pub background_images: Vec<Gradient>,
    /// Filters applied to the view and its content, in order.
    pub filters: Vec<Filter>,
    /// Filters applied to what is behind the view (blur only on iOS).
    pub backdrop_filters: Vec<Filter>,
    /// `maskImage`: gradients whose alpha decides how much of the view is
    /// drawn, top layer first (CSS order). Only gradients: CSS also takes
    /// images and shapes here, which no platform of Impasto draws yet.
    pub mask_images: Vec<Gradient>,
    /// `clipPath`: the shape everything the view draws is clipped to, and
    /// outside which nothing of it is hit.
    pub clip_path: Option<ClipShape>,
}

impl Effects {
    /// True if nothing is set.
    pub fn is_empty(&self) -> bool {
        self.box_shadows.is_empty()
            && self.background_images.is_empty()
            && self.filters.is_empty()
            && self.backdrop_filters.is_empty()
            && self.mask_images.is_empty()
            && self.clip_path.is_none()
    }
}

/// [`Effects`] behind a cheap shared pointer (`None` when empty).
pub(crate) fn shared(effects: Effects) -> Option<Arc<Effects>> {
    (!effects.is_empty()).then(|| Arc::new(effects))
}

/// Parameters of a spring timing function.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spring {
    /// Stiffness `k`.
    pub stiffness: f32,
    /// Damping coefficient `c`. The damping ratio is `c / (2 √(k m))`.
    pub damping: f32,
    /// Mass `m`.
    pub mass: f32,
    /// The velocity it starts with (per second); `None` keeps the current
    /// one.
    pub velocity: Option<f32>,
    /// The highest frame rate it needs in Hz (TS's `frameRate`).
    /// `None` uses the screen's highest frame rate.
    pub frame_rate: Option<f32>,
}

impl Default for Spring {
    fn default() -> Self {
        Self {
            stiffness: 170.0,
            damping: 26.0,
            mass: 1.0,
            velocity: None,
            frame_rate: None,
        }
    }
}

impl Spring {
    /// How long it takes, in milliseconds, released at rest, to stay within
    /// a thousandth of its travel: how long a layout animation on it lasts.
    /// 0 for a spring that never settles.
    pub fn settle_ms(self) -> f32 {
        let Some((zeta, omega)) = self.oscillator() else {
            return 0.0;
        };
        let seconds = if (zeta - 1.0).abs() < CRITICAL {
            // (1 + ω t) e^(-ω t) falls to 1/1000 at ω t = 9.233.
            9.233 / omega
        } else if zeta < 1.0 {
            SETTLE / (zeta * omega)
        } else {
            // The slow root's term, whose weight is above 1, outlasts the fast one's.
            let root = (zeta * zeta - 1.0).sqrt();
            let weight = (zeta + root) / (2.0 * root);
            (SETTLE + weight.ln()) / (omega * (zeta - root))
        };
        seconds * 1000.0
    }

    /// The damping ratio and the natural angular frequency (radians per
    /// second); `None` when it never settles.
    fn oscillator(self) -> Option<(f32, f32)> {
        let Spring {
            stiffness,
            damping,
            mass,
            ..
        } = self;
        if !(stiffness > 0.0 && mass > 0.0 && damping > 0.0)
            || !(stiffness.is_finite() && mass.is_finite() && damping.is_finite())
        {
            return None;
        }
        let zeta = damping / (2.0 * (stiffness * mass).sqrt());
        Some((zeta, (stiffness / mass).sqrt()))
    }
}

const SETTLE: f32 = 6.907_755;
const CRITICAL: f32 = 1e-3;
