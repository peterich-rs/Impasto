use std::cell::{Cell, RefCell};

use crate::Poster;
use crate::types::Rect;
use crate::types::{Button, Modifiers, Phase, PointerEvent, ScrollPhase};
use crate::types::{DragRegionKind, WindowDragRegion};
use crate::types::{InputEvent, Key};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol, Sel};
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSCursor, NSEvent, NSEventModifierFlags, NSEventPhase, NSTextInputClient, NSTrackingArea,
    NSTrackingAreaOptions, NSView, NSWindow, NSWindowStyleMask,
};
use objc2_core_foundation::CGRect;
use objc2_foundation::{
    NSArray, NSAttributedString, NSNotFound, NSPoint, NSRange, NSRect, NSString, NSUInteger,
    NSUserDefaults,
};

use super::accessibility::AccessibilitySubscription;
use super::clipboard::{read_pasteboard, read_pasteboard_html};
use crate::macos::pointer::{
    PointerSample, pointer_event, scene_f32, wheel_delta, wheel_zoom_delta,
};
use crate::macos::text_client::Marked;

fn modifiers_of(event: &NSEvent) -> Modifiers {
    let flags = event.modifierFlags();
    let mut modifiers = Modifiers::empty();
    if flags.contains(NSEventModifierFlags::Shift) {
        modifiers = modifiers.with(Modifiers::SHIFT);
    }
    if flags.contains(NSEventModifierFlags::Control) {
        modifiers = modifiers.with(Modifiers::CONTROL);
    }
    if flags.contains(NSEventModifierFlags::Option) {
        modifiers = modifiers.with(Modifiers::ALT);
    }
    if flags.contains(NSEventModifierFlags::Command) {
        modifiers = modifiers.with(Modifiers::META);
    }
    modifiers
}

fn scroll_phase_of(phase: NSEventPhase, momentum: NSEventPhase) -> ScrollPhase {
    if !phase.is_empty() {
        if phase.contains(NSEventPhase::Cancelled) {
            return ScrollPhase::Cancelled;
        }
        if phase.contains(NSEventPhase::Ended) {
            return ScrollPhase::Ended;
        }
        if phase.contains(NSEventPhase::Began) {
            return ScrollPhase::Began;
        }
        if phase.contains(NSEventPhase::MayBegin) {
            return ScrollPhase::MayBegin;
        }
        return ScrollPhase::Changed;
    }
    if momentum.intersects(NSEventPhase::Ended | NSEventPhase::Cancelled) {
        return ScrollPhase::MomentumEnded;
    }
    if momentum.contains(NSEventPhase::Began) {
        return ScrollPhase::MomentumBegan;
    }
    if momentum.is_empty() {
        ScrollPhase::Discrete
    } else {
        ScrollPhase::MomentumChanged
    }
}

fn shortcut_character(event: &NSEvent) -> Option<char> {
    let text = event.charactersIgnoringModifiers()?;
    let value = text.to_string();
    let mut chars = value.chars();
    let ch = chars.next()?;
    if chars.next().is_some() || ch.is_control() {
        return None;
    }
    Some(ch)
}

pub(super) struct ContentIvars {
    poster: Poster,
    wants_ime: Cell<bool>,
    marked: RefCell<Marked>,
    tracking: RefCell<Option<Retained<NSTrackingArea>>>,
    a11y: crate::macos::a11y::A11yElementCache,
    accessibility: AccessibilitySubscription,
    drag_regions: RefCell<Option<Vec<WindowDragRegion>>>,
    default_titlebar_rect: Cell<Rect>,
    primary_mouse_consumed: Cell<bool>,
    stdin_replay_active: bool,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[ivars = ContentIvars]
    pub(super) struct ContentView;

    // SAFETY: ContentView is an NSView subclass created only on the main thread.
    unsafe impl NSObjectProtocol for ContentView {}

    #[allow(
        non_snake_case,
        reason = "NSTextInputClient method names are the AppKit selectors"
    )]
    // SAFETY: The methods below are the NSTextInputClient selectors AppKit calls on the main thread.
    unsafe impl NSTextInputClient for ContentView {
        #[unsafe(method(insertText:replacementRange:))]
        unsafe fn insertText_replacementRange(
            &self,
            string: &AnyObject,
            _replacement_range: NSRange,
        ) {
            self.insert_marked_text(string);
        }

        #[unsafe(method(doCommandBySelector:))]
        unsafe fn doCommandBySelector(&self, selector: Sel) {
            self.perform_command(selector);
        }

        #[unsafe(method(setMarkedText:selectedRange:replacementRange:))]
        unsafe fn setMarkedText_selectedRange_replacementRange(
            &self,
            string: &AnyObject,
            _selected_range: NSRange,
            _replacement_range: NSRange,
        ) {
            let Some(text) = object_string(string) else {
                return;
            };
            let events = self.ivars().marked.borrow_mut().mark(&text);
            self.post_edits(events);
        }

        #[unsafe(method(unmarkText))]
        fn unmarkText(&self) {
            let events = self.ivars().marked.borrow_mut().unmark();
            self.post_edits(events);
        }

        #[unsafe(method(selectedRange))]
        fn selectedRange(&self) -> NSRange {
            let marked = self.ivars().marked.borrow();
            NSRange {
                location: marked.selection.start as NSUInteger,
                length: marked
                    .selection
                    .end
                    .saturating_sub(marked.selection.start) as NSUInteger,
            }
        }

        #[unsafe(method(markedRange))]
        fn markedRange(&self) -> NSRange {
            match self.ivars().marked.borrow().marked_utf16() {
                Some((start, length)) => NSRange {
                    location: start as NSUInteger,
                    length: length as NSUInteger,
                },
                None => NSRange {
                    location: NSNotFound as NSUInteger,
                    length: 0,
                },
            }
        }

        #[unsafe(method(hasMarkedText))]
        fn hasMarkedText(&self) -> bool {
            self.ivars().marked.borrow().has_marked()
        }

        #[unsafe(method_id(attributedSubstringForProposedRange:actualRange:))]
        unsafe fn attributedSubstringForProposedRange_actualRange(
            &self,
            _range: NSRange,
            _actual_range: *mut NSRange,
        ) -> Option<Retained<NSAttributedString>> {
            None
        }

        #[unsafe(method_id(validAttributesForMarkedText))]
        fn validAttributesForMarkedText(
            &self,
        ) -> Retained<NSArray<objc2_foundation::NSAttributedStringKey>> {
            NSArray::from_slice(&[])
        }

        #[unsafe(method(firstRectForCharacterRange:actualRange:))]
        unsafe fn firstRectForCharacterRange_actualRange(
            &self,
            _range: NSRange,
            actual_range: *mut NSRange,
        ) -> NSRect {
            if !actual_range.is_null() {
                let location = self.ivars().marked.borrow().caret_utf16() as NSUInteger;
                // SAFETY: AppKit passes a writable range; the null pointer returned above.
                unsafe {
                    *actual_range = NSRange {
                        location,
                        length: 0,
                    };
                }
            }
            let caret = self.ivars().marked.borrow().caret;
            if caret.w > 0.0 && caret.h > 0.0 {
                crate::macos::a11y::scene_rect_to_screen(self, caret)
            } else {
                self.screen_bounds()
            }
        }

        #[unsafe(method(characterIndexForPoint:))]
        fn characterIndexForPoint(&self, _point: NSPoint) -> NSUInteger {
            NSNotFound as NSUInteger
        }
    }

    impl ContentView {
        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            self.window().is_some()
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, event: Option<&NSEvent>) -> bool {
            event.is_some_and(|event| self.is_in_drag_region(event))
        }

        #[unsafe(method(isAccessibilityElement))]
        fn is_accessibility_element(&self) -> bool {
            false
        }

        #[unsafe(method_id(accessibilityChildren))]
        fn accessibility_children(&self) -> Retained<NSArray<AnyObject>> {
            self.ivars().accessibility.queried();
            self.ivars().a11y.root_children()
        }

        #[unsafe(method_id(accessibilityHitTest:))]
        fn accessibility_hit_test(&self, point: NSPoint) -> Option<Retained<AnyObject>> {
            self.ivars().accessibility.queried();
            // SAFETY: AppKit's inherited hit test takes a point in screen coordinates.
            unsafe { msg_send![super(self), accessibilityHitTest: point] }
        }

        #[unsafe(method_id(accessibilityFocusedUIElement))]
        fn accessibility_focused_element(&self) -> Option<Retained<AnyObject>> {
            self.ivars().accessibility.queried();
            // SAFETY: AppKit's inherited focus query returns an optional accessibility object.
            unsafe { msg_send![super(self), accessibilityFocusedUIElement] }
        }

        #[unsafe(method(copy:))]
        fn copy_from_menu(&self, _sender: Option<&AnyObject>) {
            self.post_edits(vec![InputEvent::Copy]);
        }

        #[unsafe(method(cut:))]
        fn cut_from_menu(&self, _sender: Option<&AnyObject>) {
            self.post_edits(vec![InputEvent::Cut]);
        }

        #[unsafe(method(paste:))]
        fn paste_from_menu(&self, _sender: Option<&AnyObject>) {
            self.post_edits(vec![InputEvent::Paste {
                plain: read_pasteboard(), html: read_pasteboard_html(),
            }]);
        }

        #[unsafe(method(selectAll:))]
        fn select_all_from_menu(&self, _sender: Option<&AnyObject>) {
            self.post_edits(vec![InputEvent::Key(crate::types::KeyPress {
                key: Key::Char('a'), modifiers: Modifiers::empty().with(Modifiers::META), shift: false,
            })]);
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            let _dispatch = crate::macos::vsync::enter_event_dispatch();
            let modifiers = modifiers_of(event);
            let chord = modifiers.contains(Modifiers::CONTROL)
                || modifiers.contains(Modifiers::ALT)
                || modifiers.contains(Modifiers::META);
            if chord && let Some(ch) = shortcut_character(event) {
                self.post_edits(vec![InputEvent::Key(crate::types::KeyPress {
                    key: Key::Char(ch),
                    shift: modifiers.contains(Modifiers::SHIFT),
                    modifiers,
                })]);
                return;
            }
            let events = NSArray::from_slice(&[event]);
            self.interpretKeyEvents(&events);
        }

        #[unsafe(method(keyUp:))]
        fn key_up(&self, event: &NSEvent) {
            if let Some(ch) = shortcut_character(event) {
                let modifiers = modifiers_of(event);
                self.post_edits(vec![InputEvent::KeyUp(crate::types::KeyPress {
                    key: Key::Char(ch), shift: modifiers.contains(Modifiers::SHIFT), modifiers,
                })]);
            }
        }

        #[unsafe(method(magnifyWithEvent:))]
        fn magnify_with_event(&self, event: &NSEvent) {
            self.enqueue_zoom(event, scene_f32(event.magnification()));
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            if self.ivars().stdin_replay_active {
                eprintln!("@@jank external-input-interference {{\"kind\":\"mouse\"}}");
            }
            self.ivars().primary_mouse_consumed.set(false);
            if let Some(window) = self.window() {
                if self.is_in_drag_region(event) {
                    self.ivars().primary_mouse_consumed.set(true);
                    if event.clickCount() == 2 {
                        perform_titlebar_double_click(&window);
                    } else {
                        window.performWindowDragWithEvent(event);
                    }
                    return;
                }
                window.makeFirstResponder(Some(self));
            }
            self.enqueue(Phase::Down, event, Button::Primary);
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            if self.ivars().primary_mouse_consumed.get() {
                return;
            }
            self.enqueue(Phase::Move, event, Button::Primary);
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, event: &NSEvent) {
            if self.ivars().primary_mouse_consumed.replace(false) {
                return;
            }
            self.enqueue(Phase::Up, event, Button::Primary);
        }

        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, event: &NSEvent) {
            if self.ivars().stdin_replay_active {
                eprintln!("@@jank external-input-interference {{\"kind\":\"mouse\"}}");
            }
            self.enqueue(Phase::Down, event, Button::Secondary);
        }

        #[unsafe(method(rightMouseDragged:))]
        fn right_mouse_dragged(&self, event: &NSEvent) {
            self.enqueue(Phase::Move, event, Button::Secondary);
        }

        #[unsafe(method(rightMouseUp:))]
        fn right_mouse_up(&self, event: &NSEvent) {
            self.enqueue(Phase::Up, event, Button::Secondary);
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            if self.ivars().stdin_replay_active {
                return;
            }
            self.enqueue(Phase::Move, event, Button::None);
        }

        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, event: &NSEvent) {
            if self.ivars().stdin_replay_active {
                return;
            }
            // SAFETY: forwarding NSResponder's mouseEntered: to super on the main thread.
            unsafe { msg_send![super(self), mouseEntered: event] }
        }

        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, event: &NSEvent) {
            if self.ivars().stdin_replay_active {
                return;
            }
            if NSEvent::pressedMouseButtons() == 0 {
                NSCursor::arrowCursor().set();
            }
            self.post_outside(event);
        }

        #[unsafe(method(cursorUpdate:))]
        fn cursor_update(&self, event: &NSEvent) {
            if self.ivars().stdin_replay_active {
                return;
            }
            // SAFETY: forwarding NSResponder's cursorUpdate: to super on the main thread.
            unsafe { msg_send![super(self), cursorUpdate: event] }
        }

        #[unsafe(method(updateTrackingAreas))]
        fn update_tracking_areas(&self) {
            // SAFETY: this is NSView's updateTrackingAreas, called by AppKit on the main thread.
            unsafe { msg_send![super(self), updateTrackingAreas] }
            self.install_tracking_area();
        }

        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, event: &NSEvent) {
            if self.ivars().stdin_replay_active {
                eprintln!("@@jank external-input-interference {{\"kind\":\"wheel\"}}");
            }
            let modifiers = event.modifierFlags();
            if modifiers.intersects(NSEventModifierFlags::Command | NSEventModifierFlags::Control) {
                let dy = wheel_delta(event.scrollingDeltaY(), event.hasPreciseScrollingDeltas());
                self.enqueue_zoom(event, wheel_zoom_delta(dy, event.isDirectionInvertedFromDevice()));
            } else {
                self.enqueue(Phase::Wheel, event, Button::None);
            }
        }
    }
);

impl ContentView {
    pub(super) fn new(mtm: MainThreadMarker, frame: CGRect, poster: Poster) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(ContentIvars {
            accessibility: AccessibilitySubscription::new(poster.clone()),
            poster,
            wants_ime: Cell::new(false),
            marked: RefCell::new(Marked::default()),
            tracking: RefCell::new(None),
            a11y: crate::macos::a11y::A11yElementCache::new(),
            drag_regions: RefCell::new(None),
            default_titlebar_rect: Cell::new(Rect::ZERO),
            primary_mouse_consumed: Cell::new(false),
            stdin_replay_active: std::env::var("IMPASTO_INPUT_STDIN").as_deref() == Ok("1"),
        });
        // SAFETY: initWithFrame: is NSView's designated initializer and the ivars are already installed.
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }

    pub(super) fn set_default_titlebar_rect(&self, rect: Rect) {
        self.ivars().default_titlebar_rect.set(rect);
    }

    pub(super) fn apply_drag_regions(&self, regions: Vec<WindowDragRegion>) {
        *self.ivars().drag_regions.borrow_mut() = Some(regions);
    }

    fn is_in_drag_region(&self, event: &NSEvent) -> bool {
        if self
            .window()
            .is_some_and(|window| window.styleMask().contains(NSWindowStyleMask::FullScreen))
        {
            return false;
        }
        let local = self.convertPoint_fromView(event.locationInWindow(), None);
        let (x, y) =
            crate::macos::pointer::scene_point(local.x, local.y, self.bounds().size.height);
        let regions = self.ivars().drag_regions.borrow();
        hit_test_drag_regions(
            regions.as_deref(),
            self.ivars().default_titlebar_rect.get(),
            x,
            y,
        )
    }

    pub(super) fn accessibility(&self) -> AccessibilitySubscription {
        self.ivars().accessibility.clone()
    }

    fn install_tracking_area(&self) {
        if let Some(old) = self.ivars().tracking.borrow_mut().take() {
            self.removeTrackingArea(&old);
        }
        let options = NSTrackingAreaOptions::MouseEnteredAndExited
            | NSTrackingAreaOptions::MouseMoved
            | NSTrackingAreaOptions::ActiveInKeyWindow
            | NSTrackingAreaOptions::InVisibleRect;
        // SAFETY: the rect is this view's bounds, and `self` is the tracking owner on the main thread.
        let area = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                NSTrackingArea::alloc(),
                self.bounds(),
                options,
                Some(self),
                None,
            )
        };
        self.addTrackingArea(&area);
        *self.ivars().tracking.borrow_mut() = Some(area);
    }

    fn post_outside(&self, event: &NSEvent) {
        let _dispatch = crate::macos::vsync::enter_event_dispatch();
        let local = self.convertPoint_fromView(event.locationInWindow(), None);
        let (x, y) =
            crate::macos::pointer::scene_point(local.x, local.y, self.bounds().size.height);
        self.ivars()
            .poster
            .post(crate::PlatformCommand::PointerExit(PointerEvent {
                pointer: crate::types::PointerId(0),
                kind: crate::types::PointerKind::Mouse,
                phase: Phase::Move,
                x,
                y,
                time_ms: event.timestamp() * 1000.0,
                button: Button::None,
                buttons: crate::types::Buttons::empty(),
                modifiers: modifiers_of(event),
                dx: 0.0,
                dy: 0.0,
                scroll_phase: ScrollPhase::Discrete,
                zoom: 0.0,
                pen: None,
            }));
    }

    fn enqueue_zoom(&self, event: &NSEvent, delta: f32) {
        if !delta.is_finite() {
            return;
        }
        let scale = delta.exp().clamp(0.1, 10.0);
        if scale != 1.0 {
            let _dispatch = crate::macos::vsync::enter_event_dispatch();
            let local = self.convertPoint_fromView(event.locationInWindow(), None);
            let (x, y) =
                crate::macos::pointer::scene_point(local.x, local.y, self.bounds().size.height);
            self.ivars()
                .poster
                .post(crate::PlatformCommand::Pointer(PointerEvent::zoom(
                    x,
                    y,
                    event.timestamp() * 1000.0,
                    scale,
                )));
        }
    }

    fn enqueue(&self, phase: Phase, event: &NSEvent, button: Button) {
        let _dispatch = crate::macos::vsync::enter_event_dispatch();
        let local = self.convertPoint_fromView(event.locationInWindow(), None);
        let height = self.bounds().size.height;
        let modifiers = modifiers_of(event);
        let (dx, dy, scroll_phase) = if phase == Phase::Wheel {
            let precise = event.hasPreciseScrollingDeltas();
            (
                wheel_delta(event.scrollingDeltaX(), precise),
                wheel_delta(event.scrollingDeltaY(), precise),
                scroll_phase_of(event.phase(), event.momentumPhase()),
            )
        } else {
            (0.0, 0.0, ScrollPhase::Discrete)
        };
        self.ivars()
            .poster
            .post(crate::PlatformCommand::Pointer(pointer_event(
                PointerSample {
                    phase,
                    local_x: local.x,
                    local_y: local.y,
                    view_height: height,
                    time_ms: event.timestamp() * 1000.0,
                    scroll_phase,
                },
                button,
                modifiers,
                dx,
                dy,
            )));
    }

    fn post_edits(&self, events: Vec<InputEvent>) {
        if events.is_empty() {
            return;
        }
        let _dispatch = crate::macos::vsync::enter_event_dispatch();
        self.ivars()
            .poster
            .post_batch(events.into_iter().map(crate::PlatformCommand::Input));
    }

    fn insert_marked_text(&self, object: &AnyObject) {
        let Some(text) = object_string(object) else {
            return;
        };
        let events = self.ivars().marked.borrow_mut().insert(&text);
        self.post_edits(events);
    }

    fn perform_command(&self, selector: Sel) {
        let name = selector_name(selector);
        if let Some(press) = command_key(&name) {
            self.post_edits(vec![InputEvent::Key(press)]);
            return;
        }
        let events = match name.as_str() {
            "deleteBackward:" => self.ivars().marked.borrow_mut().backspace(),
            "copy:" => vec![InputEvent::Copy],
            "cut:" => vec![InputEvent::Cut],
            "paste:" => vec![InputEvent::Paste {
                plain: read_pasteboard(),
                html: read_pasteboard_html(),
            }],
            _ => {
                tracing::debug!(target: "impasto::shell", %name, "text command ignored");
                return;
            }
        };
        self.post_edits(events);
    }

    fn screen_bounds(&self) -> NSRect {
        let bounds = self.bounds();
        let in_window = self.convertRect_toView(bounds, None);
        match self.window() {
            Some(window) => window.convertRectToScreen(in_window),
            None => in_window,
        }
    }

    pub(super) fn apply_semantics(&self, nodes: &[crate::ProjectedNode]) {
        self.ivars()
            .a11y
            .apply(self.mtm(), &self.ivars().poster, self, nodes);
    }

    pub(super) fn apply_ime_update(&self, update: &crate::types::ImeUpdate) {
        let Some(window) = self.window() else {
            return;
        };
        match update {
            crate::types::ImeUpdate::Hide => {
                self.ivars().wants_ime.set(false);
                let _: bool = window.makeFirstResponder(None);
            }
            crate::types::ImeUpdate::Show(state) | crate::types::ImeUpdate::Update(state) => {
                self.ivars().marked.borrow_mut().apply(state);
                self.ivars().wants_ime.set(true);
                if matches!(update, crate::types::ImeUpdate::Show(_)) {
                    let _: bool = window.makeFirstResponder(Some(self));
                }
            }
        }
    }
}

fn object_string(object: &AnyObject) -> Option<String> {
    if let Some(text) = object.downcast_ref::<NSString>() {
        return Some(text.to_string());
    }
    if let Some(text) = object.downcast_ref::<NSAttributedString>() {
        return Some(text.string().to_string());
    }
    None
}

fn selector_name(selector: Sel) -> String {
    selector.name().to_string_lossy().into_owned()
}

/// Trimmed launch URL. Empty is not a URL.
pub(crate) fn command_key(selector: &str) -> Option<crate::types::KeyPress> {
    let (key, shift) = match selector {
        "insertNewline:" => (Key::Enter, false),
        "insertTab:" => (Key::Tab, false),
        "insertBacktab:" => (Key::Tab, true),
        "cancelOperation:" => (Key::Escape, false),
        "deleteForward:" => (Key::Delete, false),
        "deleteWordBackward:" => (Key::DeleteWord, false),
        "deleteWordForward:" => (Key::DeleteWordForward, false),
        "deleteToBeginningOfLine:" => (Key::DeleteToLineStart, false),
        "deleteToEndOfLine:" => (Key::DeleteToLineEnd, false),
        "moveLeft:" => (Key::Left, false),
        "moveRight:" => (Key::Right, false),
        "moveUp:" => (Key::Up, false),
        "moveDown:" => (Key::Down, false),
        "moveLeftAndModifySelection:" => (Key::Left, true),
        "moveRightAndModifySelection:" => (Key::Right, true),
        "moveUpAndModifySelection:" => (Key::Up, true),
        "moveDownAndModifySelection:" => (Key::Down, true),
        "moveWordLeft:" => (Key::WordLeft, false),
        "moveWordRight:" => (Key::WordRight, false),
        "moveWordLeftAndModifySelection:" => (Key::WordLeft, true),
        "moveWordRightAndModifySelection:" => (Key::WordRight, true),
        "moveToBeginningOfLine:" | "moveToBeginningOfParagraph:" => (Key::Home, false),
        "moveToEndOfLine:" | "moveToEndOfParagraph:" => (Key::End, false),
        "moveToBeginningOfLineAndModifySelection:"
        | "moveToBeginningOfParagraphAndModifySelection:" => (Key::Home, true),
        "moveToEndOfLineAndModifySelection:" | "moveToEndOfParagraphAndModifySelection:" => {
            (Key::End, true)
        }
        "moveToBeginningOfDocument:" => (Key::DocumentStart, false),
        "moveToEndOfDocument:" => (Key::DocumentEnd, false),
        "moveToBeginningOfDocumentAndModifySelection:" => (Key::DocumentStart, true),
        "moveToEndOfDocumentAndModifySelection:" => (Key::DocumentEnd, true),
        _ => return None,
    };
    Some(crate::types::KeyPress {
        key,
        shift,
        modifiers: Modifiers::empty(),
    })
}

#[cfg(test)]
mod scroll_tests {
    use super::{NSEventPhase, ScrollPhase, scroll_phase_of};

    #[test]
    fn appkit_contact_and_momentum_keep_separate_phases() {
        use NSEventPhase as Native;
        let empty = Native::empty();
        for (contact, momentum, expected) in [
            (empty, empty, ScrollPhase::Discrete),
            (Native::MayBegin, empty, ScrollPhase::MayBegin),
            (Native::Began, empty, ScrollPhase::Began),
            (Native::Stationary, empty, ScrollPhase::Changed),
            (Native::Ended, empty, ScrollPhase::Ended),
            (Native::Cancelled, empty, ScrollPhase::Cancelled),
            (empty, Native::Began, ScrollPhase::MomentumBegan),
            (empty, Native::Stationary, ScrollPhase::MomentumChanged),
            (empty, Native::Changed, ScrollPhase::MomentumChanged),
            (empty, Native::Ended, ScrollPhase::MomentumEnded),
            (empty, Native::Cancelled, ScrollPhase::MomentumEnded),
        ] {
            assert_eq!(scroll_phase_of(contact, momentum), expected);
        }
    }
}

#[cfg(test)]
mod command_tests {
    use super::{Key, command_key};
    #[test]
    fn backtab_sets_shift_and_tab_does_not() {
        let Some(tab) = command_key("insertTab:") else {
            panic!("tab");
        };
        assert_eq!(tab.key, Key::Tab);
        assert!(!tab.shift);
        let Some(back) = command_key("insertBacktab:") else {
            panic!("backtab");
        };
        assert_eq!(back.key, Key::Tab);
        assert!(back.shift);
        assert!(command_key("copy:").is_none());
    }
}

fn hit_test_drag_regions(
    regions: Option<&[WindowDragRegion]>,
    default_rect: Rect,
    x: f32,
    y: f32,
) -> bool {
    let Some(regions) = regions else {
        return default_rect.contains(x, y);
    };
    for region in regions.iter().rev() {
        if region.bounds.contains(x, y) {
            return region.kind == DragRegionKind::Drag;
        }
    }
    false
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DoubleClickAction {
    Maximize,
    Minimize,
    Fill,
    None,
}

impl DoubleClickAction {
    fn from_pref(pref: Option<&str>) -> Self {
        match pref {
            Some("Minimize") => Self::Minimize,
            Some("None") => Self::None,
            Some("Fill") => Self::Fill,
            _ => Self::Maximize,
        }
    }
}

fn perform_titlebar_double_click(window: &NSWindow) {
    let key = NSString::from_str("AppleActionOnDoubleClick");
    let pref = NSUserDefaults::standardUserDefaults()
        .stringForKey(&key)
        .map(|value| value.to_string());
    match DoubleClickAction::from_pref(pref.as_deref()) {
        DoubleClickAction::Minimize => window.miniaturize(None),
        DoubleClickAction::None => {}
        DoubleClickAction::Fill => {
            if let Some(screen) = window.screen() {
                window.setFrame_display_animate(screen.visibleFrame(), true, true);
            } else {
                window.zoom(None);
            }
        }
        DoubleClickAction::Maximize => window.zoom(None),
    }
}

#[cfg(test)]
mod drag_region_tests {
    use super::{DoubleClickAction, DragRegionKind, Rect, WindowDragRegion, hit_test_drag_regions};

    #[test]
    fn cold_start_uses_default_titlebar_rect_until_engine_publishes() {
        let default = Rect {
            x: 69.0,
            y: 0.0,
            w: 731.0,
            h: 32.0,
        };
        assert!(hit_test_drag_regions(None, default, 120.0, 16.0));
        assert!(!hit_test_drag_regions(None, default, 20.0, 16.0));
        assert!(!hit_test_drag_regions(None, default, 120.0, 32.0));
        // Empty authoritative slice overrides cold-start default (e.g. fullscreen).
        assert!(!hit_test_drag_regions(Some(&[]), default, 120.0, 16.0));
    }

    #[test]
    fn reverse_paint_order_lets_topmost_no_drag_win() {
        let regions = [
            WindowDragRegion {
                bounds: Rect {
                    x: 69.0,
                    y: 0.0,
                    w: 731.0,
                    h: 32.0,
                },
                kind: DragRegionKind::Drag,
            },
            WindowDragRegion {
                bounds: Rect {
                    x: 100.0,
                    y: 4.0,
                    w: 80.0,
                    h: 24.0,
                },
                kind: DragRegionKind::NoDrag,
            },
        ];
        assert!(hit_test_drag_regions(
            Some(&regions),
            Rect::ZERO,
            80.0,
            16.0
        ));
        assert!(!hit_test_drag_regions(
            Some(&regions),
            Rect::ZERO,
            120.0,
            16.0
        ));
    }

    #[test]
    fn double_click_action_parses_all_macos_preferences() {
        assert_eq!(
            DoubleClickAction::from_pref(None),
            DoubleClickAction::Maximize
        );
        assert_eq!(
            DoubleClickAction::from_pref(Some("Maximize")),
            DoubleClickAction::Maximize
        );
        assert_eq!(
            DoubleClickAction::from_pref(Some("Minimize")),
            DoubleClickAction::Minimize
        );
        assert_eq!(
            DoubleClickAction::from_pref(Some("Fill")),
            DoubleClickAction::Fill
        );
        assert_eq!(
            DoubleClickAction::from_pref(Some("None")),
            DoubleClickAction::None
        );
    }
}
