//! Paint sources. Gradients keep authoring coordinates until prepare.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use super::{CanvasError, CanvasErrorCode, MAX_STOPS, finite};

/// One gradient stop in authoring order. Offsets are `0..=1`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColorStop {
    pub offset: f64,
    pub color: [u8; 4],
}

#[derive(Clone, Debug, PartialEq)]
pub enum GradientKind {
    Linear {
        x0: f64,
        y0: f64,
        x1: f64,
        y1: f64,
    },
    Radial {
        x0: f64,
        y0: f64,
        r0: f64,
        x1: f64,
        y1: f64,
        r1: f64,
    },
    Conic {
        angle: f64,
        x: f64,
        y: f64,
    },
}

/// Immutable gradient captured by one drawing call.
#[derive(Clone, Debug, PartialEq)]
pub struct GradientSnap {
    pub kind: GradientKind,
    pub stops: Arc<[ColorStop]>,
}

/// Immutable pattern captured by one drawing call.
#[derive(Clone, Debug, PartialEq)]
pub struct PatternSnap {
    pub source: Arc<str>,
    pub repeat: crate::scene::PatternRepeat,
    pub transform: kurbo::Affine,
}

/// Fill or stroke source stored on the recorder.
#[derive(Clone, Debug, PartialEq)]
pub enum PaintSource {
    Color([u8; 4]),
    Gradient(GradientSnap),
    Pattern(PatternSnap),
}

#[derive(Debug)]
struct PatternBody {
    source: Arc<str>,
    repeat: crate::scene::PatternRepeat,
    transform: kurbo::Affine,
    generation: u64,
}

/// A reusable image pattern with an optional local affine matrix.
#[derive(Clone, Debug)]
pub struct Pattern {
    body: Rc<RefCell<PatternBody>>,
}

impl Pattern {
    pub fn new(source: impl Into<Arc<str>>, repeat: crate::scene::PatternRepeat) -> Self {
        Self {
            body: Rc::new(RefCell::new(PatternBody {
                source: source.into(),
                repeat,
                transform: kurbo::Affine::IDENTITY,
                generation: 1,
            })),
        }
    }

    pub fn generation(&self) -> u64 {
        self.body.borrow().generation
    }

    pub fn set_transform(&mut self, coeffs: [f64; 6]) -> Result<(), CanvasError> {
        if !coeffs.iter().all(|v| finite(*v)) {
            return Err(CanvasError::argument(
                "setTransform",
                "non-finite matrix entry",
            ));
        }
        let mut body = self.body.borrow_mut();
        body.transform = kurbo::Affine::new(coeffs);
        body.generation = body.generation.wrapping_add(1);
        Ok(())
    }

    pub(crate) fn snapshot(&self) -> PatternSnap {
        let body = self.body.borrow();
        PatternSnap {
            source: Arc::clone(&body.source),
            repeat: body.repeat,
            transform: body.transform,
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Kind {
    Linear {
        x0: f64,
        y0: f64,
        x1: f64,
        y1: f64,
    },
    Radial {
        x0: f64,
        y0: f64,
        r0: f64,
        x1: f64,
        y1: f64,
        r1: f64,
    },
    Conic {
        angle: f64,
        x: f64,
        y: f64,
    },
}

#[derive(Debug)]
struct GradientBody {
    kind: Kind,
    stops: Vec<ColorStop>,
    generation: u64,
}

/// A reusable gradient. Copies share the stop list. Each drawing call snapshots it.
#[derive(Clone, Debug)]
pub struct Gradient {
    body: Rc<RefCell<GradientBody>>,
}

impl Gradient {
    pub fn linear(x0: f64, y0: f64, x1: f64, y1: f64) -> Result<Self, CanvasError> {
        if ![x0, y0, x1, y1].iter().all(|value| finite(*value)) {
            return Err(CanvasError::argument(
                "createLinearGradient",
                "non-finite coordinate",
            ));
        }
        Ok(Self::from_kind(Kind::Linear { x0, y0, x1, y1 }))
    }

    pub fn radial(
        x0: f64,
        y0: f64,
        r0: f64,
        x1: f64,
        y1: f64,
        r1: f64,
    ) -> Result<Self, CanvasError> {
        if r0 < 0.0 || r1 < 0.0 {
            return Err(CanvasError::argument(
                "createRadialGradient",
                "negative radius",
            ));
        }
        if ![x0, y0, r0, x1, y1, r1].iter().all(|value| finite(*value)) {
            return Err(CanvasError::argument(
                "createRadialGradient",
                "non-finite coordinate",
            ));
        }
        Ok(Self::from_kind(Kind::Radial {
            x0,
            y0,
            r0,
            x1,
            y1,
            r1,
        }))
    }

    pub fn conic(angle: f64, x: f64, y: f64) -> Result<Self, CanvasError> {
        if ![angle, x, y].iter().all(|value| finite(*value)) {
            return Err(CanvasError::argument(
                "createConicGradient",
                "non-finite coordinate",
            ));
        }
        Ok(Self::from_kind(Kind::Conic { angle, x, y }))
    }

    fn from_kind(kind: Kind) -> Self {
        Self {
            body: Rc::new(RefCell::new(GradientBody {
                kind,
                stops: Vec::new(),
                generation: 1,
            })),
        }
    }

    pub fn generation(&self) -> u64 {
        self.body.borrow().generation
    }

    pub fn add_color_stop(&mut self, offset: f64, color: &str) -> Result<(), CanvasError> {
        if !finite(offset) || !(0.0..=1.0).contains(&offset) {
            return Err(CanvasError::argument(
                "addColorStop",
                "offset is outside 0..=1",
            ));
        }
        let mut body = self.body.borrow_mut();
        if body.stops.len() >= MAX_STOPS {
            return Err(CanvasError::limit("addColorStop"));
        }
        let Some(color) = parse_color(color) else {
            return Err(CanvasError::argument("addColorStop", "invalid color"));
        };
        body.stops.push(ColorStop { offset, color });
        body.generation = body.generation.wrapping_add(1);
        Ok(())
    }

    pub(crate) fn snapshot(&self) -> GradientSnap {
        let body = self.body.borrow();
        let mut stops = body.stops.clone();
        stops.sort_by(|left, right| left.offset.total_cmp(&right.offset));
        GradientSnap {
            kind: match body.kind {
                Kind::Linear { x0, y0, x1, y1 } => GradientKind::Linear { x0, y0, x1, y1 },
                Kind::Radial {
                    x0,
                    y0,
                    r0,
                    x1,
                    y1,
                    r1,
                } => GradientKind::Radial {
                    x0,
                    y0,
                    r0,
                    x1,
                    y1,
                    r1,
                },
                Kind::Conic { angle, x, y } => GradientKind::Conic { angle, x, y },
            },
            stops: Arc::from(stops),
        }
    }
}

pub(crate) fn parse_color(input: &str) -> Option<[u8; 4]> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("currentcolor") || lower.contains("var(") {
        return None;
    }
    let parsed = crate::style::css::parse_color(trimmed)?;
    Some(parsed.0.to_be_bytes())
}

#[derive(Default)]
pub(crate) struct ColorCache {
    entries: rustc_hash::FxHashMap<String, [u8; 4]>,
    order: std::collections::VecDeque<String>,
}

impl ColorCache {
    pub(crate) fn parse(&mut self, input: &str) -> Option<[u8; 4]> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return None;
        }
        if trimmed.bytes().all(|b| !b.is_ascii_uppercase()) {
            if let Some(&color) = self.entries.get(trimmed) {
                return Some(color);
            }
            if trimmed.contains("currentcolor") || trimmed.contains("var(") {
                return None;
            }
            let parsed = crate::style::css::parse_color(trimmed)?;
            let color = parsed.0.to_be_bytes();
            self.insert(trimmed.to_owned(), color);
            return Some(color);
        }
        let lower = trimmed.to_ascii_lowercase();
        if lower.contains("currentcolor") || lower.contains("var(") {
            return None;
        }
        if let Some(&color) = self.entries.get(&lower) {
            return Some(color);
        }
        let parsed = crate::style::css::parse_color(trimmed)?;
        let color = parsed.0.to_be_bytes();
        self.insert(lower, color);
        Some(color)
    }

    fn insert(&mut self, key: String, color: [u8; 4]) {
        if self.entries.len() >= 256
            && let Some(evicted) = self.order.pop_front()
        {
            self.entries.remove(&evicted);
        }
        self.order.push_back(key.clone());
        self.entries.insert(key, color);
    }
}

pub(crate) fn alpha_byte(alpha: f64) -> u8 {
    let scaled = (alpha.clamp(0.0, 1.0) * 255.0).round();
    if !scaled.is_finite() {
        return 255;
    }
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "globalAlpha is clamped to 0..=1 before scaling into a byte"
    )]
    {
        scaled as u8
    }
}

pub(crate) fn text_unavailable(api: &'static str) -> CanvasError {
    CanvasError::new(
        CanvasErrorCode::TextUnavailable,
        api,
        "text metrics are unavailable",
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn canvas_colors_accept_css_color_mix_and_oklch() {
        use super::parse_color;
        assert_eq!(parse_color("oklch(1 0 0)"), Some([255, 255, 255, 255]));
        assert_eq!(
            parse_color("color-mix(in srgb, red 25%, blue)"),
            Some([64, 0, 191, 255])
        );
    }
}
