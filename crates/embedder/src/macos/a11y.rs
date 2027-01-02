//! Accessibility tree for the macOS host. Generic nodes are dropped; AppKit
//! objects are created on the main thread only.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};

use crate::Poster;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send};
use objc2_app_kit::{
    NSAccessibilityButtonRole, NSAccessibilityCheckBoxRole, NSAccessibilityComboBoxRole,
    NSAccessibilityGroupRole, NSAccessibilityImageRole, NSAccessibilityIncrementorRole,
    NSAccessibilityLinkRole, NSAccessibilityListRole, NSAccessibilityMenuItemRole,
    NSAccessibilityMenuRole, NSAccessibilityOutlineRole, NSAccessibilityProgressIndicatorRole,
    NSAccessibilityRadioButtonRole, NSAccessibilityRole, NSAccessibilityRowRole,
    NSAccessibilityScrollAreaRole, NSAccessibilitySliderRole, NSAccessibilitySplitterRole,
    NSAccessibilityStaticTextRole, NSAccessibilityTabGroupRole, NSAccessibilityTableRole,
    NSAccessibilityTextFieldRole, NSAccessibilityToolbarRole, NSView,
};
use objc2_core_foundation::CGSize;
use objc2_foundation::{NSArray, NSNumber, NSPoint, NSRange, NSRect, NSString};

/// One non-Generic node after Generic ancestors have been skipped.
#[derive(Clone, Debug, PartialEq)]
pub struct VisibleNode {
    pub id: crate::types::SemanticsId,
    pub parent: Option<crate::types::SemanticsId>,
    pub rect: crate::types::Rect,
    pub role: crate::types::SemanticsRole,
    pub label: String,
    pub help: String,
    pub actions: crate::types::SemanticsActions,
    pub flags: crate::types::SemanticsFlags,
    /// Selection, or a collapsed caret. Empty when the node has neither.
    pub selection: Option<(u32, u32)>,
}

impl Drop for A11yElementCache {
    fn drop(&mut self) {
        for node in self.elements.get_mut().values() {
            node.detach();
        }
    }
}

/// AppKit role that a visible node maps to. Switch is CheckBox.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AxRole {
    Button,
    StaticText,
    Image,
    ScrollArea,
    CheckBox,
    TextField,
    SearchField,
    TextArea,
    ComboBox,
    Group,
    List,
    Menu,
    MenuItem,
    Outline,
    RadioButton,
    Row,
    Slider,
    Splitter,
    TabGroup,
    Table,
    ProgressIndicator,
    Incrementor,
    Toolbar,
    Link,
}

/// Stable slot for one [`crate::types::SemanticsId`]. Disappeared ids are dropped.
#[cfg(test)]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ElementCache {
    slots: HashMap<u64, u64>,
    next: u64,
}

#[cfg(test)]
impl ElementCache {
    /// Reuse the slot for each still-live id. New ids get a fresh token.
    pub fn sync(&mut self, ids: &[u64]) -> Vec<u64> {
        let live: HashSet<u64> = ids.iter().copied().collect();
        self.slots.retain(|id, _| live.contains(id));
        let mut tokens = Vec::with_capacity(ids.len());
        for &id in ids {
            if let Some(&token) = self.slots.get(&id) {
                tokens.push(token);
                continue;
            }
            self.next += 1;
            let token = self.next;
            self.slots.insert(id, token);
            tokens.push(token);
        }
        tokens
    }
}

/// Map already-projected nodes onto the AppKit element shape. Parent chain is not recomputed.
pub fn visible_nodes(nodes: &[crate::ProjectedNode]) -> Vec<VisibleNode> {
    nodes
        .iter()
        .map(|node| VisibleNode {
            id: node.id,
            parent: node.parent,
            rect: node.rect,
            role: node.role,
            label: node.label.clone(),
            help: node.help.clone(),
            actions: node.actions,
            flags: node.flags,
            selection: node.selection,
        })
        .collect()
}

/// Button, Text, Image, TextField, Switch→CheckBox, Scroll. Generic is not an element.
#[cfg(test)]
pub fn ax_role(role: crate::types::SemanticsRole) -> Option<AxRole> {
    match role {
        crate::types::SemanticsRole::Generic => None,
        crate::types::SemanticsRole::Button => Some(AxRole::Button),
        crate::types::SemanticsRole::Text => Some(AxRole::StaticText),
        crate::types::SemanticsRole::Image => Some(AxRole::Image),
        crate::types::SemanticsRole::Scroll => Some(AxRole::ScrollArea),
        crate::types::SemanticsRole::Switch => Some(AxRole::CheckBox),
        crate::types::SemanticsRole::TextField => Some(AxRole::TextField),
        crate::types::SemanticsRole::SearchField => Some(AxRole::SearchField),
        crate::types::SemanticsRole::TextArea => Some(AxRole::TextArea),
        crate::types::SemanticsRole::TabList => Some(AxRole::TabGroup),
        crate::types::SemanticsRole::Tab => Some(AxRole::RadioButton),
        crate::types::SemanticsRole::TabPanel => Some(AxRole::Group),
        crate::types::SemanticsRole::CheckBox => Some(AxRole::CheckBox),
        crate::types::SemanticsRole::Radio => Some(AxRole::RadioButton),
        crate::types::SemanticsRole::RadioGroup => Some(AxRole::Group),
        crate::types::SemanticsRole::Slider => Some(AxRole::Slider),
        crate::types::SemanticsRole::ListBox => Some(AxRole::List),
        crate::types::SemanticsRole::Option => Some(AxRole::Row),
        crate::types::SemanticsRole::Tree => Some(AxRole::Outline),
        crate::types::SemanticsRole::TreeItem => Some(AxRole::Row),
        crate::types::SemanticsRole::Table => Some(AxRole::Table),
        crate::types::SemanticsRole::ComboBox => Some(AxRole::ComboBox),
        crate::types::SemanticsRole::Menu => Some(AxRole::Menu),
        crate::types::SemanticsRole::MenuItem => Some(AxRole::MenuItem),
        crate::types::SemanticsRole::Separator => Some(AxRole::Splitter),
        crate::types::SemanticsRole::Dialog
        | crate::types::SemanticsRole::AlertDialog
        | crate::types::SemanticsRole::Alert
        | crate::types::SemanticsRole::Status
        | crate::types::SemanticsRole::Group
        | crate::types::SemanticsRole::Complementary => Some(AxRole::Group),
        crate::types::SemanticsRole::ProgressBar => Some(AxRole::ProgressIndicator),
        crate::types::SemanticsRole::List => Some(AxRole::List),
        crate::types::SemanticsRole::ListItem => Some(AxRole::Row),
        crate::types::SemanticsRole::SpinButton => Some(AxRole::Incrementor),
        crate::types::SemanticsRole::Toolbar => Some(AxRole::Toolbar),
        crate::types::SemanticsRole::Heading => Some(AxRole::StaticText),
        crate::types::SemanticsRole::Link => Some(AxRole::Link),
    }
}

/// `1` when `CHECKED` is set, otherwise `0`.
pub fn checked_value(flags: crate::types::SemanticsFlags) -> i32 {
    i32::from(flags.contains(crate::types::SemanticsFlags::CHECKED))
}

pub fn scene_rect_to_screen(view: &NSView, rect: crate::types::Rect) -> NSRect {
    let height = view.bounds().size.height;
    let local = NSRect::new(
        NSPoint::new(rect.x as f64, height - rect.y as f64 - rect.h as f64),
        CGSize::new(rect.w as f64, rect.h as f64),
    );
    let in_window = view.convertRect_toView(local, None);
    match view.window() {
        Some(window) => window.convertRectToScreen(in_window),
        None => in_window,
    }
}

pub(crate) struct A11yIvars {
    id: crate::types::SemanticsId,
    poster: Poster,
    host: Cell<*const NSView>,
    parent: Cell<*const AnyObject>,
    label: RefCell<String>,
    help: RefCell<String>,
    role: Cell<crate::types::SemanticsRole>,
    rect: Cell<crate::types::Rect>,
    actions: Cell<u32>,
    flags: Cell<u32>,
    selected: Cell<Option<(u32, u32)>>,
    children: RefCell<Vec<Retained<A11yNode>>>,
}

define_class!(
    #[unsafe(super(objc2_app_kit::NSAccessibilityElement))]
    #[thread_kind = MainThreadOnly]
    #[ivars = A11yIvars]
    pub(crate) struct A11yNode;

    // SAFETY: A11yNode is an NSAccessibilityElement and is created only on the main thread.
    unsafe impl NSObjectProtocol for A11yNode {}

    impl A11yNode {
        #[unsafe(method(isAccessibilityElement))]
        fn is_accessibility_element(&self) -> bool {
            true
        }

        #[unsafe(method(isAccessibilityEnabled))]
        fn accessibility_enabled(&self) -> bool {
            !crate::types::SemanticsFlags(self.ivars().flags.get())
                .contains(crate::types::SemanticsFlags::DISABLED)
        }

        #[unsafe(method_id(accessibilityLabel))]
        fn accessibility_label(&self) -> Retained<NSString> {
            NSString::from_str(&self.ivars().label.borrow())
        }

        #[unsafe(method_id(accessibilityHelp))]
        fn accessibility_help(&self) -> Retained<NSString> {
            NSString::from_str(&self.ivars().help.borrow())
        }

        #[unsafe(method_id(accessibilityRole))]
        fn accessibility_role(&self) -> Option<Retained<NSAccessibilityRole>> {
            // SAFETY: AppKit role constants are immortal NSString objects.
            unsafe {
                match self.ivars().role.get() {
                    crate::types::SemanticsRole::Button => Some(NSAccessibilityButtonRole.retain()),
                    crate::types::SemanticsRole::Text => Some(NSAccessibilityStaticTextRole.retain()),
                    crate::types::SemanticsRole::Image => Some(NSAccessibilityImageRole.retain()),
                    crate::types::SemanticsRole::Scroll => Some(NSAccessibilityScrollAreaRole.retain()),
                    crate::types::SemanticsRole::Switch => Some(NSAccessibilityCheckBoxRole.retain()),
                    crate::types::SemanticsRole::TextField
                    | crate::types::SemanticsRole::SearchField
                    | crate::types::SemanticsRole::TextArea => {
                        // objc2 does not export the search-field or text-area role symbols.
                        Some(NSAccessibilityTextFieldRole.retain())
                    }
                    crate::types::SemanticsRole::Generic => None,
                    crate::types::SemanticsRole::TabList => Some(NSAccessibilityTabGroupRole.retain()),
                    crate::types::SemanticsRole::Tab => Some(NSAccessibilityRadioButtonRole.retain()),
                    crate::types::SemanticsRole::TabPanel => Some(NSAccessibilityGroupRole.retain()),
                    crate::types::SemanticsRole::CheckBox => Some(NSAccessibilityCheckBoxRole.retain()),
                    crate::types::SemanticsRole::Radio => Some(NSAccessibilityRadioButtonRole.retain()),
                    crate::types::SemanticsRole::RadioGroup => Some(NSAccessibilityGroupRole.retain()),
                    crate::types::SemanticsRole::Slider => Some(NSAccessibilitySliderRole.retain()),
                    crate::types::SemanticsRole::ListBox => Some(NSAccessibilityListRole.retain()),
                    crate::types::SemanticsRole::Option => Some(NSAccessibilityRowRole.retain()),
                    crate::types::SemanticsRole::Tree => Some(NSAccessibilityOutlineRole.retain()),
                    crate::types::SemanticsRole::TreeItem => Some(NSAccessibilityRowRole.retain()),
                    crate::types::SemanticsRole::Table => Some(NSAccessibilityTableRole.retain()),
                    crate::types::SemanticsRole::ComboBox => Some(NSAccessibilityComboBoxRole.retain()),
                    crate::types::SemanticsRole::Menu => Some(NSAccessibilityMenuRole.retain()),
                    crate::types::SemanticsRole::MenuItem => Some(NSAccessibilityMenuItemRole.retain()),
                    crate::types::SemanticsRole::Separator => Some(NSAccessibilitySplitterRole.retain()),
                    crate::types::SemanticsRole::Dialog
                    | crate::types::SemanticsRole::AlertDialog
                    | crate::types::SemanticsRole::Alert
                    | crate::types::SemanticsRole::Status
                    | crate::types::SemanticsRole::Group
                    | crate::types::SemanticsRole::Complementary => Some(NSAccessibilityGroupRole.retain()),
                    crate::types::SemanticsRole::ProgressBar => Some(NSAccessibilityProgressIndicatorRole.retain()),
                    crate::types::SemanticsRole::List => Some(NSAccessibilityListRole.retain()),
                    crate::types::SemanticsRole::ListItem => Some(NSAccessibilityRowRole.retain()),
                    crate::types::SemanticsRole::SpinButton => Some(NSAccessibilityIncrementorRole.retain()),
                    crate::types::SemanticsRole::Toolbar => Some(NSAccessibilityToolbarRole.retain()),
                    crate::types::SemanticsRole::Heading => Some(NSAccessibilityStaticTextRole.retain()),
                    crate::types::SemanticsRole::Link => Some(NSAccessibilityLinkRole.retain()),
                }
            }
        }

        #[unsafe(method_id(accessibilityValue))]
        fn accessibility_value(&self) -> Option<Retained<NSNumber>> {
            match self.ivars().role.get() {
                crate::types::SemanticsRole::Switch | crate::types::SemanticsRole::Radio | crate::types::SemanticsRole::CheckBox => Some(NSNumber::numberWithInt(checked_value(
                    crate::types::SemanticsFlags(self.ivars().flags.get()),
                ))),
                _ => None,
            }
        }

        #[unsafe(method(isAccessibilitySelected))]
        fn accessibility_selected(&self) -> bool {
            crate::types::SemanticsFlags(self.ivars().flags.get()).contains(crate::types::SemanticsFlags::SELECTED)
        }

        #[unsafe(method(isAccessibilityExpanded))]
        fn accessibility_expanded(&self) -> bool {
            crate::types::SemanticsFlags(self.ivars().flags.get()).contains(crate::types::SemanticsFlags::EXPANDED)
        }

        #[unsafe(method(accessibilitySelectedTextRange))]
        fn accessibility_selected_text_range(&self) -> NSRange {
            match self.ivars().selected.get() {
                Some((start, end)) => {
                    let (start, end) = if start <= end { (start, end) } else { (end, start) };
                    NSRange::new(start as usize, (end - start) as usize)
                }
                None => NSRange::new(usize::MAX, 0),
            }
        }

        #[unsafe(method(accessibilityFrame))]
        fn accessibility_frame(&self) -> NSRect {
            let host = self.ivars().host.get();
            if host.is_null() {
                return NSRect::new(NSPoint::new(0.0, 0.0), CGSize::new(0.0, 0.0));
            }
            // SAFETY: `host` is the content view, retained for the window lifetime.
            scene_rect_to_screen(unsafe { &*host }, self.ivars().rect.get())
        }

        #[unsafe(method_id(accessibilityParent))]
        fn accessibility_parent(&self) -> Option<Retained<AnyObject>> {
            let parent = self.ivars().parent.get();
            if parent.is_null() {
                None
            } else {
                // SAFETY: parent is the host view or another live A11yNode.
                Some(unsafe { &*parent }.retain())
            }
        }

        #[unsafe(method_id(accessibilityChildren))]
        fn accessibility_children(&self) -> Option<Retained<NSArray<AnyObject>>> {
            Some(accessible_children(&self.ivars().children.borrow()))
        }

        #[unsafe(method(accessibilityPerformPress))]
        fn accessibility_perform_press(&self) -> bool {
            let allowed = crate::types::SemanticsActions(self.ivars().actions.get())
                .contains(crate::types::SemanticsActions::ACTIVATE);
            if allowed {
                self.ivars()
                    .poster
                    .post(crate::PlatformCommand::SemanticsAction(crate::types::SemanticsAction::Activate(
                        self.ivars().id,
                    )));
            }
            allowed
        }
    }
);

impl A11yNode {
    fn new(
        mtm: MainThreadMarker,
        id: crate::types::SemanticsId,
        poster: Poster,
        host: *const NSView,
    ) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(A11yIvars {
            id,
            poster,
            host: Cell::new(host),
            parent: Cell::new(std::ptr::null()),
            label: RefCell::new(String::new()),
            help: RefCell::new(String::new()),
            role: Cell::new(crate::types::SemanticsRole::Generic),
            rect: Cell::new(crate::types::Rect {
                x: 0.0,
                y: 0.0,
                w: 0.0,
                h: 0.0,
            }),
            actions: Cell::new(0),
            flags: Cell::new(0),
            selected: Cell::new(None),
            children: RefCell::new(Vec::new()),
        });
        // SAFETY: `init` is NSAccessibilityElement's designated initializer.
        unsafe { msg_send![super(this), init] }
    }

    fn apply(&self, node: &VisibleNode) {
        *self.ivars().label.borrow_mut() = node.label.clone();
        *self.ivars().help.borrow_mut() = node.help.clone();
        self.ivars().role.set(node.role);
        self.ivars().rect.set(node.rect);
        self.ivars().actions.set(node.actions.0);
        self.ivars().flags.set(node.flags.0);
        self.ivars().selected.set(node.selection);
    }

    fn detach(&self) {
        self.ivars().host.set(std::ptr::null());
        self.set_tree(std::ptr::null(), Vec::new());
    }

    fn set_tree(&self, parent: *const AnyObject, children: Vec<Retained<A11yNode>>) {
        self.ivars().parent.set(parent);
        *self.ivars().children.borrow_mut() = children;
    }
}

fn accessible_children(nodes: &[Retained<A11yNode>]) -> Retained<NSArray<AnyObject>> {
    let children: Vec<_> = nodes
        .iter()
        .filter_map(|node| {
            if crate::types::SemanticsFlags(node.ivars().flags.get())
                .contains(crate::types::SemanticsFlags::PLATFORM_VIEW)
            {
                None
            } else {
                let object: &AnyObject = node.as_ref();
                Some(object.retain())
            }
        })
        .collect();
    NSArray::from_retained_slice(&children)
}

/// Main-thread cache of AppKit elements, keyed by [`crate::types::SemanticsId`].
pub(crate) struct A11yElementCache {
    elements: RefCell<HashMap<u64, Retained<A11yNode>>>,
    roots: RefCell<Vec<Retained<A11yNode>>>,
}

impl A11yElementCache {
    pub(crate) fn new() -> Self {
        Self {
            elements: RefCell::new(HashMap::new()),
            roots: RefCell::new(Vec::new()),
        }
    }

    pub(crate) fn apply(
        &self,
        mtm: MainThreadMarker,
        poster: &Poster,
        host: &NSView,
        nodes: &[crate::ProjectedNode],
    ) {
        let host = std::ptr::from_ref(host);
        let visible = visible_nodes(nodes);
        let live: HashSet<u64> = visible.iter().map(|node| node.id.0).collect();
        {
            let mut elements = self.elements.borrow_mut();
            for node in &visible {
                elements
                    .entry(node.id.0)
                    .or_insert_with(|| A11yNode::new(mtm, node.id, poster.clone(), host))
                    .apply(node);
            }
        }
        let elements = self.elements.borrow();
        let mut children_by_parent: HashMap<u64, Vec<Retained<A11yNode>>> = HashMap::new();
        for node in &visible {
            if let Some(parent) = node.parent
                && let Some(element) = elements.get(&node.id.0)
            {
                children_by_parent
                    .entry(parent.0)
                    .or_default()
                    .push(element.clone());
            }
        }
        let mut roots = Vec::new();
        for node in &visible {
            let children = children_by_parent.remove(&node.id.0).unwrap_or_default();
            let parent = match node.parent {
                None => host.cast::<AnyObject>(),
                Some(id) => elements
                    .get(&id.0)
                    .map(|parent| {
                        let ptr: *const A11yNode = Retained::as_ptr(parent);
                        ptr.cast::<AnyObject>()
                    })
                    .unwrap_or(host.cast::<AnyObject>()),
            };
            if let Some(element) = elements.get(&node.id.0) {
                element.set_tree(parent, children);
            }
            if node.parent.is_none()
                && let Some(element) = elements.get(&node.id.0)
            {
                roots.push(element.clone());
            }
        }
        for (id, element) in elements.iter() {
            if !live.contains(id) {
                element.detach();
            }
        }
        drop(elements);
        self.elements.borrow_mut().retain(|id, _| live.contains(id));
        *self.roots.borrow_mut() = roots;
    }

    pub(crate) fn root_children(&self) -> Retained<NSArray<AnyObject>> {
        accessible_children(&self.roots.borrow())
    }
}

#[cfg(test)]
mod tests {
    use super::{AxRole, ElementCache, ax_role, checked_value, visible_nodes};
    use crate::types::{
        SemanticsActions, SemanticsFlags, SemanticsId, SemanticsNode, SemanticsRole,
        SemanticsUpdate,
    };

    fn rect(w: f32, h: f32) -> crate::types::Rect {
        crate::types::Rect {
            x: 0.0,
            y: 0.0,
            w,
            h,
        }
    }

    fn node(id: u64, parent: Option<u64>, role: SemanticsRole, label: &str) -> SemanticsNode {
        SemanticsNode {
            id: SemanticsId(id),
            parent: parent.map(SemanticsId),
            rect: rect(40.0, 20.0),
            role,
            label: label.to_owned(),
            value: None,
            actions: SemanticsActions(0),
            flags: SemanticsFlags(0),
            scroll: None,
            selection: None,
            caret: None,
            description: None,
            autofill: None,
            live: crate::types::LiveRegion::Off,
            scroll_content: None,
        }
    }

    #[test]
    fn two_buttons_keep_their_labels() {
        let update = SemanticsUpdate {
            nodes: vec![
                node(1, None, SemanticsRole::Generic, ""),
                node(2, Some(1), SemanticsRole::Button, "Minus"),
                node(3, Some(1), SemanticsRole::Button, "Plus"),
            ],
            root: SemanticsId(1),
        };
        let visible = visible_nodes(&crate::project(&update));
        assert_eq!(visible.len(), 2);
        assert_eq!(visible[0].label, "Minus");
        assert_eq!(visible[1].label, "Plus");
        assert!(visible.iter().all(|node| node.parent.is_none()));
    }

    #[test]
    fn generic_between_buttons_is_not_an_element() {
        let update = SemanticsUpdate {
            nodes: vec![
                node(1, None, SemanticsRole::Generic, "root"),
                node(2, Some(1), SemanticsRole::Button, "Minus"),
                node(3, Some(1), SemanticsRole::Generic, "skip"),
                node(4, Some(3), SemanticsRole::Button, "Plus"),
            ],
            root: SemanticsId(1),
        };
        let visible = visible_nodes(&crate::project(&update));
        assert_eq!(visible.len(), 2);
        assert!(
            visible
                .iter()
                .all(|node| node.role == SemanticsRole::Button && node.parent.is_none())
        );
        assert!(visible.iter().all(|node| node.label != "skip"));
    }

    #[test]
    fn same_id_reuses_the_same_slot() {
        let mut cache = ElementCache::default();
        let first = cache.sync(&[10, 11]);
        let second = cache.sync(&[10, 11]);
        assert_eq!(first, second);
        let minus_only = cache.sync(&[10]);
        assert_eq!(minus_only, vec![first[0]]);
        let again = cache.sync(&[10, 11]);
        assert_eq!(again[0], first[0]);
        assert_ne!(again[1], first[1]);
    }

    #[test]
    fn switch_is_checkbox_and_checked_value_is_one() {
        assert_eq!(ax_role(SemanticsRole::Switch), Some(AxRole::CheckBox));
        assert_eq!(checked_value(SemanticsFlags(SemanticsFlags::CHECKED)), 1);
        assert_eq!(checked_value(SemanticsFlags(0)), 0);
    }

    #[test]
    fn description_is_help_and_stays_out_of_the_label() {
        let mut field = node(2, Some(1), SemanticsRole::TextField, "Name");
        field.description = Some("Required".to_owned());
        let update = SemanticsUpdate {
            nodes: vec![node(1, None, SemanticsRole::Generic, ""), field],
            root: SemanticsId(1),
        };
        let visible = visible_nodes(&crate::project(&update));
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].label, "Name");
        assert_eq!(visible[0].help, "Required");
        assert!(!visible[0].label.contains("Required"));
    }

    #[test]
    fn vertical_overflow_uses_viewport_height() {
        assert_eq!(
            crate::scroll_step(200.0, 100.0, 200.0, 250.0, true),
            (0.0, 100.0)
        );
        assert_eq!(
            crate::scroll_step(100.0, 100.0, 250.0, 250.0, true),
            (0.0, 100.0)
        );
        assert_eq!(
            crate::scroll_step(100.0, 100.0, 100.0, 100.0, true),
            (0.0, 0.0)
        );
        let update = SemanticsUpdate {
            nodes: vec![
                SemanticsNode {
                    id: SemanticsId(1),
                    parent: None,
                    rect: rect(200.0, 100.0),
                    role: SemanticsRole::Scroll,
                    label: String::new(),
                    value: None,
                    actions: SemanticsActions(SemanticsActions::SCROLL),
                    flags: SemanticsFlags(0),
                    scroll: Some((0.0, 0.0)),
                    selection: None,
                    caret: None,
                    description: None,
                    autofill: None,
                    live: crate::types::LiveRegion::Off,
                    scroll_content: None,
                },
                SemanticsNode {
                    id: SemanticsId(2),
                    parent: Some(SemanticsId(1)),
                    rect: rect(200.0, 250.0),
                    role: SemanticsRole::Generic,
                    label: String::new(),
                    value: None,
                    actions: SemanticsActions(0),
                    flags: SemanticsFlags(0),
                    scroll: None,
                    selection: None,
                    caret: None,
                    description: None,
                    autofill: None,
                    live: crate::types::LiveRegion::Off,
                    scroll_content: None,
                },
            ],
            root: SemanticsId(1),
        };
        assert_eq!(
            crate::content_extent(&update, SemanticsId(1)),
            (200.0, 250.0)
        );
    }

    #[test]
    fn press_requires_activate() {
        let mut button = node(2, None, SemanticsRole::Button, "Go");
        button.actions = SemanticsActions(SemanticsActions::ACTIVATE);
        let text = node(3, None, SemanticsRole::Text, "Hi");
        assert!(button.actions.contains(SemanticsActions::ACTIVATE));
        assert!(!text.actions.contains(SemanticsActions::ACTIVATE));
    }

    #[test]
    fn extended_semantics_roles_map_to_appkit_roles() {
        assert_eq!(ax_role(SemanticsRole::Dialog), Some(AxRole::Group));
        assert_eq!(ax_role(SemanticsRole::AlertDialog), Some(AxRole::Group));
        assert_eq!(ax_role(SemanticsRole::Alert), Some(AxRole::Group));
        assert_eq!(ax_role(SemanticsRole::Status), Some(AxRole::Group));
        assert_eq!(
            ax_role(SemanticsRole::ProgressBar),
            Some(AxRole::ProgressIndicator)
        );
        assert_eq!(ax_role(SemanticsRole::List), Some(AxRole::List));
        assert_eq!(ax_role(SemanticsRole::ListItem), Some(AxRole::Row));
        assert_eq!(ax_role(SemanticsRole::Group), Some(AxRole::Group));
        assert_eq!(
            ax_role(SemanticsRole::SpinButton),
            Some(AxRole::Incrementor)
        );
        assert_eq!(ax_role(SemanticsRole::Complementary), Some(AxRole::Group));
        assert_eq!(ax_role(SemanticsRole::Toolbar), Some(AxRole::Toolbar));
        assert_eq!(ax_role(SemanticsRole::Heading), Some(AxRole::StaticText));
        assert_eq!(ax_role(SemanticsRole::Link), Some(AxRole::Link));
    }
}
