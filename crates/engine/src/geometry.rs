//! Node identity and scene-space geometry shared by input, semantics and the UI tree.

/// Leaves the upper bits of a raw identity available for picture IDs and JS handles.
pub(crate) const MAX_GENERATION: u32 = (1 << 21) - 1;

/// A node in one [`crate::tree::Tree`]. The slot index is stable. `generation` changes when
/// the slot is recycled, so a stale id cannot address the node that replaced it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct NodeId {
    #[doc(hidden)]
    pub index: u32,
    #[doc(hidden)]
    pub generation: u32,
}

impl NodeId {
    pub fn to_raw(self) -> u64 {
        (u64::from(self.generation) << 32) | u64::from(self.index)
    }

    pub fn from_raw(raw: u64) -> Self {
        Self {
            index: u32::try_from(raw & 0xffff_ffff).unwrap_or(0),
            generation: (raw >> 32) as u32,
        }
    }

    #[doc(hidden)]
    pub fn slot(self) -> usize {
        self.index as usize
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const ZERO: Self = Self {
        x: 0.0,
        y: 0.0,
        w: 0.0,
        h: 0.0,
    };

    #[inline]
    pub fn is_empty(self) -> bool {
        !(self.w > 0.0 && self.h > 0.0)
    }

    #[inline]
    pub fn contains(self, x: f32, y: f32) -> bool {
        !self.is_empty() && x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }

    #[inline]
    pub fn intersects(self, other: Self) -> bool {
        !self.is_empty()
            && !other.is_empty()
            && self.x < other.x + other.w
            && other.x < self.x + self.w
            && self.y < other.y + other.h
            && other.y < self.y + self.h
    }
}
