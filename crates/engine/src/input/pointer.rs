/// Identifies one physical pointer for as long as it is down.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PointerId(pub u64);

/// Where the sample came from. Hosts set this before the event reaches the tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerKind {
    Mouse,
    Touch,
    Pen,
    Trackpad,
}

impl PointerKind {
    /// Name used by the scene API.
    pub fn name(self) -> &'static str {
        match self {
            Self::Mouse => "mouse",
            Self::Touch => "touch",
            Self::Pen => "pen",
            Self::Trackpad => "trackpad",
        }
    }
}

/// Buttons held down after this sample. Bits are independent of [`Button`],
/// which is the button that changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Buttons(u8);

impl Buttons {
    pub const PRIMARY: u8 = 1;
    pub const SECONDARY: u8 = 2;
    pub const AUXILIARY: u8 = 4;

    pub const fn empty() -> Self {
        Self(0)
    }

    pub const fn from_bits(bits: u8) -> Self {
        Self(bits)
    }

    pub const fn bits(self) -> u8 {
        self.0
    }

    pub const fn from_button(button: Button) -> Self {
        match button {
            Button::None => Self(0),
            Button::Primary => Self(Self::PRIMARY),
            Button::Secondary => Self(Self::SECONDARY),
            Button::Auxiliary => Self(Self::AUXILIARY),
        }
    }

    pub const fn contains(self, bit: u8) -> bool {
        self.0 & bit == bit
    }
}

/// Phase of a scroll-wheel or trackpad scroll stream.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScrollPhase {
    /// Discrete mouse wheel click without trackpad begin/end boundaries.
    #[default]
    Discrete,
    /// Contact may start. No scroll displacement belongs to this event.
    MayBegin,
    Began,
    Changed,
    Ended,
    Cancelled,
    /// The platform began generating scroll deltas after release.
    MomentumBegan,
    MomentumChanged,
    MomentumEnded,
}

/// A pointer sample in scene points, origin at the top left.
///
/// `time_ms` is the host event time in milliseconds. Drag velocity is the
/// difference of two samples on this clock. The epoch does not matter.
/// `dx` and `dy` are wheel deltas in scene points. Other phases leave them at zero.
/// Scene Y grows downward, so a wheel that moves content downward is a positive `dy`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PointerEvent {
    pub pointer: PointerId,
    pub kind: PointerKind,
    pub phase: Phase,
    pub x: f32,
    pub y: f32,
    pub time_ms: f64,
    /// The button that changed on this sample.
    pub button: Button,
    /// Buttons held after this sample.
    pub buttons: Buttons,
    pub modifiers: Modifiers,
    pub dx: f32,
    pub dy: f32,
    /// Trackpad/wheel gesture phase when `phase == Phase::Wheel`.
    pub scroll_phase: ScrollPhase,
    /// Relative magnification. Zero unless [`Phase::Zoom`].
    pub zoom: f32,
    pub pen: Option<PenSample>,
}

/// A position and timestamp used to estimate motion independently of dispatch.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PointerSample {
    pub x: f32,
    pub y: f32,
    pub time_ms: f64,
}

impl From<PointerEvent> for PointerSample {
    fn from(event: PointerEvent) -> Self {
        Self {
            x: event.x,
            y: event.y,
            time_ms: event.time_ms,
        }
    }
}

/// Recent positions from a platform move batch, in chronological order.
#[derive(Debug, Default, PartialEq)]
pub struct PointerHistory {
    samples: [PointerSample; Self::CAPACITY],
    len: usize,
}

impl PointerHistory {
    pub const CAPACITY: usize = 12;

    pub fn push(&mut self, sample: PointerSample) {
        if self.len == Self::CAPACITY {
            self.samples.copy_within(1.., 0);
            self.len -= 1;
        }
        self.samples[self.len] = sample;
        self.len += 1;
    }

    pub fn as_slice(&self) -> &[PointerSample] {
        &self.samples[..self.len]
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PenSample {
    /// Normalized pressure, radius in scene points, angles in radians.
    pub force: f32,
    pub radius: f32,
    pub altitude: f32,
    pub azimuth: f32,
}

impl PointerEvent {
    pub fn new(phase: Phase, x: f32, y: f32, time_ms: f64) -> Self {
        Self {
            pointer: PointerId(0),
            kind: PointerKind::Mouse,
            phase,
            x,
            y,
            time_ms,
            button: Button::Primary,
            buttons: Buttons::from_button(Button::Primary),
            modifiers: Modifiers::empty(),
            dx: 0.0,
            dy: 0.0,
            scroll_phase: ScrollPhase::Discrete,
            zoom: 0.0,
            pen: None,
        }
    }

    pub fn wheel(x: f32, y: f32, time_ms: f64, dx: f32, dy: f32) -> Self {
        Self::wheel_with_phase(x, y, time_ms, dx, dy, ScrollPhase::Discrete)
    }

    pub fn wheel_with_phase(
        x: f32,
        y: f32,
        time_ms: f64,
        dx: f32,
        dy: f32,
        scroll_phase: ScrollPhase,
    ) -> Self {
        Self {
            pointer: PointerId(0),
            kind: PointerKind::Mouse,
            phase: Phase::Wheel,
            x,
            y,
            time_ms,
            button: Button::None,
            buttons: Buttons::empty(),
            modifiers: Modifiers::empty(),
            dx,
            dy,
            scroll_phase,
            zoom: 0.0,
            pen: None,
        }
    }

    /// Magnification sample. `scale` is the relative factor for this event.
    pub fn zoom(x: f32, y: f32, time_ms: f64, scale: f32) -> Self {
        Self {
            pointer: PointerId(0),
            kind: PointerKind::Mouse,
            phase: Phase::Zoom,
            x,
            y,
            time_ms,
            button: Button::None,
            buttons: Buttons::empty(),
            modifiers: Modifiers::empty(),
            dx: 0.0,
            dy: 0.0,
            scroll_phase: ScrollPhase::Discrete,
            zoom: scale,
            pen: None,
        }
    }
}

/// Which button produced the sample. [`Button::None`] is a move with no button held.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Button {
    #[default]
    None,
    Primary,
    Secondary,
    Auxiliary,
}

/// Modifier keys held with the sample. Bits are independent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Modifiers {
    bits: u8,
}

impl Modifiers {
    pub const SHIFT: u8 = 1;
    pub const CONTROL: u8 = 2;
    pub const ALT: u8 = 4;
    pub const META: u8 = 8;

    pub const fn empty() -> Self {
        Self { bits: 0 }
    }

    pub const fn from_bits(bits: u8) -> Self {
        Self { bits }
    }

    pub const fn bits(self) -> u8 {
        self.bits
    }

    pub const fn contains(self, bit: u8) -> bool {
        self.bits & bit == bit
    }

    pub const fn with(self, bit: u8) -> Self {
        Self {
            bits: self.bits | bit,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Down,
    Move,
    Up,
    Cancel,
    Wheel,
    /// Magnification. The factor is [`PointerEvent::zoom`], not a payload here,
    /// so [`Phase`] stays [`Eq`].
    Zoom,
}
