//! Typed UI event kinds, dispatch phases, and compact listener masks.

/// Canonical event kind shared between the engine tree and JS event routing.
///
/// Discriminants (`0..32`) define bit positions in [`EventMask`]: bubble phase
/// uses bits `0..32` and capture phase uses bits `32..64`.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EventKind {
    Click = 0,
    Press = 1,
    Release = 2,
    DragBegin = 3,
    DragBy = 4,
    DragEnd = 5,
    Focus = 6,
    Blur = 7,
    Key = 8,
    Text = 9,
    Composing = 10,
    Hover = 11,
    Leave = 12,
    Wheel = 13,
    SecondaryClick = 14,
    Scroll = 15,
    TextReplaced = 16,
    Link = 17,
    LongPress = 18,
    DoubleTap = 19,
    Zoom = 20,
    ScrollPhase = 21,
    ScrollOffset = 22,
    KeyUp = 23,
    PointerDown = 24,
    PointerMove = 25,
    PointerUp = 26,
    PointerCancel = 27,
    KeyDown = 28,
    Swipe = 29,
    Rotate = 30,
    ImeAction = 31,
}

/// Event propagation phase.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EventPhase {
    Bubble,
    Capture,
}

impl EventKind {
    pub const COUNT: usize = 32;

    #[inline]
    pub const fn as_index(self) -> usize {
        self as usize
    }

    #[inline]
    pub const fn bit(self, phase: EventPhase) -> u64 {
        let shift = match phase {
            EventPhase::Bubble => self as u32,
            EventPhase::Capture => (self as u32) + 32,
        };
        1u64 << shift
    }

    #[inline]
    pub const fn is_pointer(self) -> bool {
        matches!(
            self,
            Self::Click
                | Self::Press
                | Self::Release
                | Self::DragBegin
                | Self::DragBy
                | Self::DragEnd
                | Self::Hover
                | Self::Leave
                | Self::Wheel
                | Self::SecondaryClick
                | Self::LongPress
                | Self::DoubleTap
                | Self::Zoom
                | Self::PointerDown
                | Self::PointerMove
                | Self::PointerUp
                | Self::PointerCancel
                | Self::Swipe
                | Self::Rotate
        )
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Click => "click",
            Self::Press => "press",
            Self::Release => "release",
            Self::DragBegin => "dragBegin",
            Self::DragBy => "dragBy",
            Self::DragEnd => "dragEnd",
            Self::Focus => "focus",
            Self::Blur => "blur",
            Self::Key => "key",
            Self::Text => "text",
            Self::Composing => "composing",
            Self::Hover => "hover",
            Self::Leave => "leave",
            Self::Wheel => "wheel",
            Self::SecondaryClick => "secondaryClick",
            Self::Scroll => "scroll",
            Self::TextReplaced => "textReplaced",
            Self::Link => "link",
            Self::LongPress => "longPress",
            Self::DoubleTap => "doubleTap",
            Self::Zoom => "zoom",
            Self::ScrollPhase => "scrollPhase",
            Self::ScrollOffset => "scrollOffset",
            Self::KeyUp => "keyUp",
            Self::PointerDown => "pointerDown",
            Self::PointerMove => "pointerMove",
            Self::PointerUp => "pointerUp",
            Self::PointerCancel => "pointerCancel",
            Self::KeyDown => "keyDown",
            Self::Swipe => "swipe",
            Self::Rotate => "rotate",
            Self::ImeAction => "imeAction",
        }
    }
}

/// Bitset of registered listeners on a node across bubble and capture phases.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EventMask(u64);

impl EventMask {
    const POINTER_BUBBLE_BITS: u64 = EventKind::Click.bit(EventPhase::Bubble)
        | EventKind::Press.bit(EventPhase::Bubble)
        | EventKind::Release.bit(EventPhase::Bubble)
        | EventKind::DragBegin.bit(EventPhase::Bubble)
        | EventKind::DragBy.bit(EventPhase::Bubble)
        | EventKind::DragEnd.bit(EventPhase::Bubble)
        | EventKind::Hover.bit(EventPhase::Bubble)
        | EventKind::Leave.bit(EventPhase::Bubble)
        | EventKind::Wheel.bit(EventPhase::Bubble)
        | EventKind::SecondaryClick.bit(EventPhase::Bubble)
        | EventKind::LongPress.bit(EventPhase::Bubble)
        | EventKind::DoubleTap.bit(EventPhase::Bubble)
        | EventKind::Zoom.bit(EventPhase::Bubble)
        | EventKind::PointerDown.bit(EventPhase::Bubble)
        | EventKind::PointerMove.bit(EventPhase::Bubble)
        | EventKind::PointerUp.bit(EventPhase::Bubble)
        | EventKind::PointerCancel.bit(EventPhase::Bubble)
        | EventKind::Swipe.bit(EventPhase::Bubble)
        | EventKind::Rotate.bit(EventPhase::Bubble);

    const POINTER_ALL_BITS: u64 = Self::POINTER_BUBBLE_BITS | (Self::POINTER_BUBBLE_BITS << 32);

    const PRIMARY_DRAG_BLOCKING_BUBBLE_BITS: u64 = EventKind::Click.bit(EventPhase::Bubble)
        | EventKind::Press.bit(EventPhase::Bubble)
        | EventKind::Release.bit(EventPhase::Bubble)
        | EventKind::DragBegin.bit(EventPhase::Bubble)
        | EventKind::DragBy.bit(EventPhase::Bubble)
        | EventKind::DragEnd.bit(EventPhase::Bubble)
        | EventKind::LongPress.bit(EventPhase::Bubble)
        | EventKind::DoubleTap.bit(EventPhase::Bubble)
        | EventKind::PointerDown.bit(EventPhase::Bubble)
        | EventKind::PointerUp.bit(EventPhase::Bubble)
        | EventKind::Swipe.bit(EventPhase::Bubble)
        | EventKind::Rotate.bit(EventPhase::Bubble);

    const PRIMARY_DRAG_BLOCKING_ALL_BITS: u64 =
        Self::PRIMARY_DRAG_BLOCKING_BUBBLE_BITS | (Self::PRIMARY_DRAG_BLOCKING_BUBBLE_BITS << 32);

    pub const EMPTY: Self = Self(0);

    #[inline]
    pub const fn blocks_window_drag(self) -> bool {
        (self.0 & Self::PRIMARY_DRAG_BLOCKING_ALL_BITS) != 0
    }

    #[inline]
    pub fn set(&mut self, kind: EventKind, phase: EventPhase, enabled: bool) {
        let bit = kind.bit(phase);
        if enabled {
            self.0 |= bit;
        } else {
            self.0 &= !bit;
        }
    }

    #[inline]
    pub const fn contains(self, kind: EventKind, phase: EventPhase) -> bool {
        self.0 & kind.bit(phase) != 0
    }

    #[inline]
    pub const fn has_any_pointer(self) -> bool {
        self.0 & Self::POINTER_ALL_BITS != 0
    }
}

#[cfg(test)]
mod tests {
    use super::{EventKind, EventMask, EventPhase};

    #[test]
    fn pointer_mask_matches_legacy_bit_layout() {
        const LEGACY_POINTER_KINDS: u64 =
            0x3f | (0xf << 11) | (0x7 << 18) | (0xf << 24) | (0x3 << 29);
        assert_eq!(EventMask::POINTER_BUBBLE_BITS, LEGACY_POINTER_KINDS);
    }

    #[test]
    fn bubble_and_capture_phases_do_not_collide() {
        let mut mask = EventMask::EMPTY;
        mask.set(EventKind::Click, EventPhase::Capture, true);
        assert!(!mask.contains(EventKind::Click, EventPhase::Bubble));
        assert!(mask.contains(EventKind::Click, EventPhase::Capture));
        assert!(mask.has_any_pointer());

        mask.set(EventKind::Click, EventPhase::Capture, false);
        assert!(!mask.has_any_pointer());

        mask.set(EventKind::KeyDown, EventPhase::Bubble, true);
        assert!(!mask.has_any_pointer());
        assert!(mask.contains(EventKind::KeyDown, EventPhase::Bubble));
    }
}
