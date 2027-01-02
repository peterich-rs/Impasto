//! Accessibility tree produced from a laid-out render tree.

/// How much of the scene the platform currently subscribes to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SemanticsMode {
    #[default]
    Off,
    AutofillOnly,
    Full,
}

impl SemanticsMode {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::AutofillOnly => "AutofillOnly",
            Self::Full => "Full",
        }
    }
}

use super::geometry::{NodeId, Rect};

/// Stable id for one semantics node. The value is [`NodeId::to_raw`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SemanticsId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SemanticsRole {
    Generic,
    Button,
    Text,
    Image,
    Scroll,
    Switch,
    TextField,
    SearchField,
    TextArea,
    TabList,
    Tab,
    TabPanel,
    CheckBox,
    Radio,
    RadioGroup,
    Slider,
    ListBox,
    Option,
    Tree,
    TreeItem,
    Table,
    ComboBox,
    Menu,
    MenuItem,
    Separator,
    Dialog,
    AlertDialog,
    Alert,
    Status,
    ProgressBar,
    List,
    ListItem,
    Group,
    SpinButton,
    Complementary,
    Toolbar,
    Heading,
    Link,
}

/// How a live region announces changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveRegion {
    Off,
    Polite,
    Assertive,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct SemanticsActions(pub u32);

impl SemanticsActions {
    pub const ACTIVATE: u32 = 1;
    pub const SCROLL: u32 = 2;
    pub const SET_TEXT: u32 = 4;
    pub const SET_SELECTION: u32 = 8;

    pub const fn contains(self, bit: u32) -> bool {
        self.0 & bit == bit
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct SemanticsFlags(pub u32);

impl SemanticsFlags {
    pub const FOCUSABLE: u32 = 1;
    pub const CHECKED: u32 = 2;
    pub const DISABLED: u32 = 4;
    pub const EDITABLE: u32 = 8;
    pub const READ_ONLY: u32 = 16;
    pub const FOCUSED: u32 = 32;
    pub const PASSWORD: u32 = 64;
    pub const PLATFORM_VIEW: u32 = 128;
    pub const SELECTED: u32 = 256;
    pub const EXPANDED: u32 = 512;
    pub const INVALID: u32 = 1024;

    pub const fn contains(self, bit: u32) -> bool {
        self.0 & bit == bit
    }
}

/// Opt-in field data for the system autofill service.
#[derive(Clone, PartialEq)]
pub struct AutofillField {
    pub hint: &'static str,
    pub value: String,
}

impl std::fmt::Debug for AutofillField {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AutofillField")
            .field("hint", &self.hint)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SemanticsNode {
    pub id: SemanticsId,
    pub parent: Option<SemanticsId>,
    pub rect: Rect,
    pub role: SemanticsRole,
    pub label: String,
    pub value: Option<String>,
    pub actions: SemanticsActions,
    pub flags: SemanticsFlags,
    /// Scroll offset in scene points, when `role` is [`SemanticsRole::Scroll`].
    pub scroll: Option<(f32, f32)>,
    /// UTF-16 selection inside [`SemanticsNode::value`].
    pub selection: Option<(u32, u32)>,
    /// Collapsed caret, UTF-16 extent of the focused editor. Other nodes leave this empty.
    pub caret: Option<u32>,
    /// Extra description, such as a field error. Never the password text.
    pub description: Option<String>,
    pub autofill: Option<AutofillField>,
    pub live: LiveRegion,
    pub scroll_content: Option<(f32, f32)>,
}

/// Optional override of the inferred semantics for one node.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SemanticsHint {
    pub role: Option<SemanticsRole>,
    pub label: Option<String>,
    pub value: Option<String>,
    pub checked: Option<bool>,
    pub selection: Option<(u32, u32)>,
    pub disabled: Option<bool>,
    pub editable: Option<bool>,
    pub read_only: Option<bool>,
    pub password: bool,
    pub description: Option<String>,
    pub autofill: Option<AutofillField>,
    /// Focus traversal weight. Missing keeps tree order.
    pub order: Option<i32>,
    pub live: Option<LiveRegion>,
}

/// An action coming back from the platform accessibility bridge.
#[derive(Clone, Debug, PartialEq)]
pub enum SemanticsAction {
    Activate(SemanticsId),
    Focus(SemanticsId),
    Scroll {
        id: SemanticsId,
        dx: f32,
        dy: f32,
    },
    SetText {
        id: SemanticsId,
        text: String,
    },
    Autofill {
        id: SemanticsId,
        text: String,
    },
    SetSelection {
        id: SemanticsId,
        start: u32,
        end: u32,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct SemanticsUpdate {
    pub nodes: Vec<SemanticsNode>,
    pub root: SemanticsId,
}

/// One change since the previous semantics patch.
#[derive(Clone, Debug, PartialEq)]
pub enum SemanticsOp {
    Upsert(SemanticsNode),
    Remove(SemanticsId),
}

/// Nodes that changed, plus traversal order when the tree structure changes.
#[derive(Clone, Debug, PartialEq)]
pub struct SemanticsPatch {
    pub root: SemanticsId,
    pub ops: Vec<SemanticsOp>,
    pub order: Option<Vec<SemanticsId>>,
}

/// Live image sources. `generation` bumps on insert and removal, not on `Arc::strong_count`.
#[derive(Clone, Debug, PartialEq)]
pub struct ImageCensus {
    pub generation: u64,
    pub counts: std::sync::Arc<std::collections::HashMap<std::sync::Arc<str>, u32>>,
}

impl SemanticsId {
    pub fn from_node(id: NodeId) -> Self {
        Self(id.to_raw())
    }
}
