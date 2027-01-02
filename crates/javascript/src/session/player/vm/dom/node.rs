//! Node identities are generational tree handles backed by safe managed instances.

mod staged;

#[cfg(test)]
pub(crate) use staged::test_set_fail_stage_edge;
pub(super) use staged::{StagedDetach, StagedInsert, StagedRange};

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use rustc_hash::{FxHashMap, FxHashSet};

use super::js::{self, FromJs};
use super::kernel::{
    AtomId, AtomKey, ClassBuilder, ClassToken, EdgeMut, EdgeSlot, EdgeView, GcAtom, InstanceHandle,
    WeakInstance,
};
use super::protocol::PropId;
use super::*;
use impasto::ui::tree::ops::CreateKind;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::session::player::vm) enum Tag {
    View,
    Stack,
    Text,
    Literal,
    Scroll,
    Image,
    Overlay,
    Input,
    Canvas,
    ShaderEffect,
    PlatformView,
}

impl Tag {
    pub(super) fn parse(tag: &str) -> Option<Self> {
        Some(match tag {
            "view" => Self::View,
            "stack" => Self::Stack,
            "text" => Self::Text,
            "scroll" => Self::Scroll,
            "image" => Self::Image,
            "overlay" => Self::Overlay,
            "input" => Self::Input,
            "canvas" => Self::Canvas,
            "shadereffect" => Self::ShaderEffect,
            "platformview" => Self::PlatformView,
            _ => return None,
        })
    }
}

bitflags::bitflags! {
    #[derive(Clone, Copy, Default)]
    pub(in crate::session::player::vm) struct NodeFlags: u16 {
        const SELECTABLE = 1 << 0;
        const FOCUSABLE = 1 << 1;
        const MULTILINE = 1 << 3;
        const SEMANTICS_INITIALIZED = 1 << 5;
        const HAS_STYLE_EXTRAS = 1 << 6;
        const HAS_CLASS_LIST = 1 << 7;
        const HAS_INLINE_OBJECT = 1 << 8;
        const STYLE_WRITTEN = 1 << 9;
        const TEST_ID_WRITTEN = 1 << 10;
    }
}

#[derive(Default)]
pub(in crate::session::player::vm) struct SemanticsProps {
    pub role: Option<String>,
    pub label: Option<String>,
    pub value: Option<String>,
    pub hint: Option<String>,
    pub autofill: Option<String>,
    pub return_key_type: Option<String>,
    pub keyboard_type: Option<String>,
    pub placeholder: Option<String>,
    pub read_only: Option<bool>,
    pub secure: Option<bool>,
    pub order: Option<i32>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::session::player::vm) enum HandlerId {
    Prop(PropId),
    Route(bindings::EventRoute),
    Keymap(u64),
    Threshold(u32),
}

#[derive(Default)]
struct RareNodeData {
    class_list: Option<EdgeSlot>,
    canvas: Option<EdgeSlot>,
    scroll_controller: Option<EdgeSlot>,
    list: Option<Box<list::ListData>>,
    semantics: SemanticsProps,
    handlers: Vec<(HandlerId, EdgeSlot)>,
    props: Option<EdgeSlot>,
}

pub(in crate::session::player::vm) struct NodeData {
    id: impasto::ui::NodeId,
    tag: Tag,
    flags: NodeFlags,
    index: Weak<RefCell<NodeIndex>>,
    style: Option<EdgeSlot>,
    class: Option<EdgeSlot>,
    children: Vec<(impasto::ui::NodeId, EdgeSlot)>,
    rare: Option<Box<RareNodeData>>,
}

const STATE_KEYS: [&str; 8] = [
    "disabled",
    "selected",
    "checked",
    "expanded",
    "invalid",
    "indeterminate",
    "pressed",
    "busy",
];

#[derive(Default)]
struct AtomCatalog {
    states: Option<[GcAtom; 8]>,
    props: FxHashMap<AtomId, PropId>,
    routes: FxHashMap<AtomId, bindings::EventRoute>,
    styles: FxHashMap<AtomId, impasto::style::StyleKey>,
    fixed: FxHashMap<&'static str, GcAtom>,
    pinned: Vec<GcAtom>,
}

impl AtomCatalog {
    fn install(ctx: &Ctx<'_>) -> js::Result<Self> {
        let mut catalog = Self::default();
        let mut states = Vec::with_capacity(STATE_KEYS.len());
        for key in STATE_KEYS {
            states.push(GcAtom::new(ctx, key)?);
        }
        let states: [GcAtom; 8] = states.try_into().map_err(|_| js::Error::Unknown)?;
        catalog.states = Some(states);
        for index in 0..PropId::ALL_CSTR.len() {
            if let Some(prop) = i32::try_from(index).ok().and_then(PropId::from_i32) {
                let atom = GcAtom::new(ctx, prop.as_str())?;
                catalog.props.insert(atom.id(), prop);
                catalog.fixed.insert(prop.as_str(), atom);
            }
        }
        for &(name, route) in bindings::GESTURES {
            let atom = GcAtom::new(ctx, name)?;
            catalog.routes.insert(atom.id(), route);
            catalog.pinned.push(atom);
        }
        for &key in impasto::style::StyleKey::ALL {
            let atom = GcAtom::new(ctx, key.name())?;
            catalog.styles.insert(atom.id(), key);
            catalog.pinned.push(atom);
        }
        for key in [
            "__impasto_hot",
            "length",
            "render",
            "renderItem",
            "set",
            "prevented",
            "stopped",
            "defaultPrevented",
            "uri",
            "width",
            "height",
            "x",
            "y",
            "fromEnd",
            "hysteresis",
            "overscan",
            "columns",
            "gap",
            "estimatedItemHeight",
            "stickyIndices",
            "items",
            "key",
            "header",
            "footer",
            "empty",
        ] {
            let atom = GcAtom::new(ctx, key)?;
            catalog.fixed.insert(key, atom);
        }
        Ok(catalog)
    }
}

#[derive(Default)]
pub(in crate::session::player::vm) struct Dom {
    atoms: RefCell<AtomCatalog>,
    class_strings: RefCell<FxHashMap<AtomId, (GcAtom, Arc<str>)>>,
    pub(super) subscribers: RefCell<HashMap<&'static str, Vec<(u64, Saved)>>>,
    pub(super) signals: RefCell<HashMap<String, Saved>>,
    pub(super) signal_hashes: RefCell<HashMap<String, u64>>,
    pub(super) tokens: RefCell<impasto::style::Tokens>,
    pub(in crate::session::player::vm) dark: Cell<Option<bool>>,
    pub(in crate::session::player::vm) shaders: RefCell<HashMap<String, Saved>>,
    pub(super) lists: RefCell<list::ListIndex>,
    pub(in crate::session::player::vm) list_releases:
        Rc<RefCell<Vec<impasto::ui::tree::list::DriverId>>>,
    pub(in crate::session::player::vm) scroll_controllers: RefCell<FxHashSet<impasto::ui::NodeId>>,
    pub(super) structure_epoch: Cell<u64>,
    index: Rc<RefCell<NodeIndex>>,
    pub(super) hot_invoke: RefCell<Option<Saved>>,
    pub(super) split: RefCell<Option<Saved>>,
    pub(super) if_helper: RefCell<Option<Saved>>,
    pub(super) each_helper: RefCell<Option<Saved>>,
    pub(super) frame_clock_api: RefCell<Option<Saved>>,
    pub(super) motion_api: RefCell<Option<Saved>>,
    pub(in crate::session::player::vm) timeline_resolvers:
        RefCell<HashMap<impasto::ui::motion::TimelineId, Saved>>,
    pub(super) vector_factory: RefCell<Option<Saved>>,
    pub(in crate::session::player::vm) path_constructor: RefCell<Option<Saved>>,
    pub(in crate::session::player::vm) offscreen_constructor: RefCell<Option<Saved>>,
    pub(super) root: RefCell<Option<Saved>>,
    pub(super) root_id: Cell<Option<impasto::ui::NodeId>>,
    pub(super) overlay: RefCell<Option<Saved>>,
    pub(super) overlay_id: Cell<Option<impasto::ui::NodeId>>,
    pub(super) focus_scopes: RefCell<Vec<(impasto::ui::NodeId, bool)>>,
}

#[derive(Clone)]
struct WeakNode {
    id: impasto::ui::NodeId,
    tag: Tag,
    data: WeakInstance<NodeData>,
    input_last_text: Option<String>,
}

#[derive(Default)]
struct NodeIndex {
    slots: Vec<Option<WeakNode>>,
    releases: Vec<impasto::ui::NodeId>,
}

impl NodeIndex {
    fn get(&self, id: impasto::ui::NodeId) -> Option<InstanceHandle<NodeData>> {
        self.slots
            .get(id.slot())?
            .as_ref()
            .filter(|slot| slot.id == id)
            .and_then(|slot| slot.data.upgrade())
    }

    fn slot_mut(&mut self, id: impasto::ui::NodeId) -> Option<&mut WeakNode> {
        self.slots
            .get_mut(id.slot())?
            .as_mut()
            .filter(|slot| slot.id == id)
    }

    fn slot(&self, id: impasto::ui::NodeId) -> Option<&WeakNode> {
        self.slots
            .get(id.slot())?
            .as_ref()
            .filter(|slot| slot.id == id)
    }

    fn reserve(
        &mut self,
        id: impasto::ui::NodeId,
    ) -> Result<(), std::collections::TryReserveError> {
        let len = id.slot() + 1;
        if len > self.slots.len() {
            self.slots.try_reserve(len - self.slots.len())?;
            self.slots.resize(len, None);
        }
        Ok(())
    }

    fn forget(&mut self, id: impasto::ui::NodeId) {
        if let Some(slot) = self.slots.get_mut(id.slot())
            && slot.as_ref().is_some_and(|entry| entry.id == id)
        {
            *slot = None;
        }
    }
}

impl Dom {
    pub(in crate::session::player::vm) fn prop_id(&self, atom: AtomId) -> Option<PropId> {
        self.atoms.borrow().props.get(&atom).copied()
    }

    pub(in crate::session::player::vm) fn forget_list(
        &self,
        driver: impasto::ui::tree::list::DriverId,
    ) {
        self.lists.borrow_mut().remove(driver);
    }

    pub(in crate::session::player::vm) fn take_releases(&self) -> Vec<impasto::ui::NodeId> {
        std::mem::take(&mut self.index.borrow_mut().releases)
    }

    pub(in crate::session::player::vm) fn route_kind(
        &self,
        atom: AtomId,
    ) -> Option<bindings::EventRoute> {
        self.atoms.borrow().routes.get(&atom).copied()
    }

    pub(in crate::session::player::vm) fn state_atoms(
        &self,
        ctx: &Ctx<'_>,
    ) -> js::Result<[GcAtom; 8]> {
        self.atoms
            .borrow()
            .states
            .clone()
            .ok_or_else(|| type_error(ctx, "DOM atoms not installed"))
    }

    pub(in crate::session::player::vm) fn fixed_atom(
        &self,
        ctx: &Ctx<'_>,
        name: &str,
    ) -> js::Result<GcAtom> {
        if let Some(atom) = self.atoms.borrow().fixed.get(name) {
            return Ok(atom.clone());
        }
        GcAtom::new(ctx, name)
    }

    pub(in crate::session::player::vm) fn style_key(
        &self,
        atom: AtomId,
    ) -> Option<impasto::style::StyleKey> {
        self.atoms.borrow().styles.get(&atom).copied()
    }

    pub(in crate::session::player::vm) fn class_string(
        &self,
        ctx: &Ctx<'_>,
        value: &Value<'_>,
    ) -> js::Result<Arc<str>> {
        const MAX_ENTRIES: usize = 256;
        const MAX_KEY_BYTES: usize = 512;
        let atom = GcAtom::from_value(ctx, value)?;
        if let Some((_, class)) = self.class_strings.borrow().get(&atom.id()) {
            return Ok(Arc::clone(class));
        }
        let class: Arc<str> = with_string(ctx, value, |s| Arc::from(s))?;
        let mut cached = self.class_strings.borrow_mut();
        if cached.len() < MAX_ENTRIES && class.len() <= MAX_KEY_BYTES {
            cached.insert(atom.id(), (atom, Arc::clone(&class)));
        }
        Ok(class)
    }

    pub(in crate::session::player::vm) fn clear(&self, _ctx: &Ctx<'_>) {
        self.root.take();
        self.root_id.set(None);
        self.overlay.take();
        self.overlay_id.set(None);
        self.focus_scopes.borrow_mut().clear();
        self.lists.take();
        self.scroll_controllers.borrow_mut().clear();
        self.subscribers.borrow_mut().clear();
        self.signals.borrow_mut().clear();
        self.shaders.borrow_mut().clear();
        self.index.borrow_mut().slots.clear();
        self.hot_invoke.take();
        self.split.take();
        self.if_helper.take();
        self.each_helper.take();
        self.frame_clock_api.take();
        self.motion_api.take();
        self.timeline_resolvers.borrow_mut().clear();
        self.vector_factory.take();
        self.path_constructor.take();
        self.offscreen_constructor.take();
        self.class_strings.borrow_mut().clear();
        self.atoms.take();
    }

    pub(in crate::session::player::vm) fn forget(&self, node: impasto::ui::NodeId) {
        self.index.borrow_mut().forget(node);
    }
}

fn set_edge_slot(
    edges: &mut EdgeMut<'_>,
    ctx: &Ctx<'_>,
    slot: &mut Option<EdgeSlot>,
    value: &Value<'_>,
) -> js::Result<()> {
    if value.is_undefined() {
        if let Some(prev) = slot.take() {
            edges.remove(ctx, prev)?;
        }
        return Ok(());
    }
    if let Some(existing) = *slot {
        edges.set(ctx, existing, value)?;
    } else {
        *slot = Some(edges.push(ctx, value)?);
    }
    Ok(())
}

fn get_edge_slot<'js>(
    edges: &EdgeView<'_>,
    ctx: &Ctx<'js>,
    slot: Option<EdgeSlot>,
) -> js::Result<Value<'js>> {
    match slot {
        Some(s) => edges.get(ctx, s),
        None => Ok(Value::new_undefined(ctx.clone())),
    }
}

pub(super) fn install<'js>(host: &Host, ctx: &Ctx<'js>) -> js::Result<()> {
    *host.dom.tokens.borrow_mut() = impasto::style::theme_vars::tokens_of(None).unwrap_or_default();
    let mut builder = ClassBuilder::<NodeData>::new("Node").on_finalize(|data| {
        if let Some(index) = data.index.upgrade() {
            let mut index = index.borrow_mut();
            index.forget(data.id);
            index.releases.push(data.id);
        }
    });
    for &(name, _) in NODE_METHODS {
        builder = builder.method(name, move |ctx, instance, args| {
            let host = host_from_ctx(ctx)?;
            host.with_current(ctx, || {
                let id = instance.borrow(ctx, |data, _| Ok(data.id))?;
                let receiver = instance.value(ctx)?;
                method(&host, ctx, name, &receiver, id, args)
            })
        });
    }
    builder.build(ctx)?;
    *host.dom.atoms.borrow_mut() = AtomCatalog::install(ctx)?;
    Ok(())
}

fn instance(ctx: &Ctx<'_>, value: &Value<'_>) -> Option<InstanceHandle<NodeData>> {
    ClassToken::<NodeData>::of(ctx)
        .ok()
        .and_then(|token| token.instance(ctx, value))
}

pub(in crate::session::player::vm) struct ResolvedNode {
    pub(in crate::session::player::vm) handle: InstanceHandle<NodeData>,
    pub(in crate::session::player::vm) id: impasto::ui::NodeId,
    pub(in crate::session::player::vm) tag: Tag,
    pub(in crate::session::player::vm) flags: NodeFlags,
}

/// Resolves a JS node handle and verifies tree liveness in a single class lookup and tree check.
pub(in crate::session::player::vm) fn resolve_live_node(
    host: &Host,
    ctx: &Ctx<'_>,
    value: &Value<'_>,
    add_flags: NodeFlags,
) -> js::Result<ResolvedNode> {
    let handle = instance(ctx, value).ok_or_else(|| type_error(ctx, "expected a Node"))?;
    let (id, tag, flags) = if add_flags.is_empty() {
        handle.borrow(ctx, |data, _| Ok((data.id, data.tag, data.flags)))?
    } else {
        handle.borrow_mut(ctx, |data, _| {
            data.flags.insert(add_flags);
            Ok((data.id, data.tag, data.flags))
        })?
    };
    if !host.inner().tree.borrow().is_live(id) {
        return Err(type_error(ctx, "retired Node"));
    }
    if host.dom.index.borrow().slot(id).is_none() {
        return Err(type_error(ctx, "node is not in this tree"));
    }
    Ok(ResolvedNode {
        handle,
        id,
        tag,
        flags,
    })
}

pub(in crate::session::player::vm) fn write_style_slot(
    ctx: &Ctx<'_>,
    handle: &InstanceHandle<NodeData>,
    value: &Value<'_>,
) -> js::Result<NodeFlags> {
    handle.borrow_mut(ctx, |data, edges| {
        data.flags.insert(NodeFlags::STYLE_WRITTEN);
        set_edge_slot(edges, ctx, &mut data.style, value)?;
        Ok(data.flags)
    })
}

pub(in crate::session::player::vm) fn write_class_slot(
    ctx: &Ctx<'_>,
    handle: &InstanceHandle<NodeData>,
    value: &Value<'_>,
) -> js::Result<NodeFlags> {
    handle.borrow_mut(ctx, |data, edges| {
        set_edge_slot(edges, ctx, &mut data.class, value)?;
        Ok(data.flags)
    })
}

pub(in crate::session::player::vm) fn set_flag_handle(
    ctx: &Ctx<'_>,
    handle: &InstanceHandle<NodeData>,
    flag: NodeFlags,
    enabled: bool,
) -> js::Result<NodeFlags> {
    handle.borrow_mut(ctx, |data, _| {
        data.flags.set(flag, enabled);
        Ok(data.flags)
    })
}

pub(in crate::session::player::vm) fn flags_handle(
    ctx: &Ctx<'_>,
    handle: &InstanceHandle<NodeData>,
) -> js::Result<NodeFlags> {
    handle.borrow(ctx, |data, _| Ok(data.flags))
}

pub(in crate::session::player::vm) fn id(
    host: &Host,
    ctx: &Ctx<'_>,
    value: &Value<'_>,
) -> js::Result<impasto::ui::NodeId> {
    let inst = instance(ctx, value).ok_or_else(|| type_error(ctx, "expected a Node"))?;
    let id = inst.borrow(ctx, |data, _| Ok(data.id))?;
    if !host.inner().tree.borrow().is_live(id) {
        return Err(type_error(ctx, "retired Node"));
    }
    Ok(id)
}

pub(in crate::session::player::vm) fn tag(
    _host: &Host,
    ctx: &Ctx<'_>,
    value: &Value<'_>,
) -> Option<Tag> {
    let inst = instance(ctx, value)?;
    inst.borrow(ctx, |data, _| Ok(data.tag)).ok()
}

pub(in crate::session::player::vm) fn lookup<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    id: impasto::ui::NodeId,
) -> js::Result<Value<'js>> {
    let handle = host.dom.index.borrow().get(id);
    match handle {
        Some(inst) => inst.value(ctx),
        None => Ok(Value::new_null(ctx.clone())),
    }
}

pub(in crate::session::player::vm) fn lookup_tag(
    host: &Host,
    id: impasto::ui::NodeId,
) -> Option<Tag> {
    host.dom
        .index
        .borrow()
        .slot(id)
        .filter(|_| host.inner().tree.borrow().is_live(id))
        .map(|slot| slot.tag)
}

pub(in crate::session::player::vm) fn parent(
    host: &Host,
    id: impasto::ui::NodeId,
) -> Option<impasto::ui::NodeId> {
    host.inner().tree.borrow().parent(id).ok().flatten()
}

pub(super) fn single_literal(host: &Host, id: impasto::ui::NodeId) -> Option<impasto::ui::NodeId> {
    if lookup_tag(host, id) != Some(Tag::Text) {
        return None;
    }
    let child = {
        let tree = host.inner().tree.borrow();
        let links = tree.links(id).ok()?;
        let child = links.first?;
        (links.last == Some(child)).then_some(child)?
    };
    (lookup_tag(host, child) == Some(Tag::Literal)).then_some(child)
}

#[cfg(any(test, feature = "test-support"))]
pub(in crate::session::player::vm) fn verify_topology(host: &Host, ctx: &Ctx<'_>) {
    use impasto::ui::tree::topology::Topology;
    let live_ids: Vec<(impasto::ui::NodeId, InstanceHandle<NodeData>)> = {
        let index = host.dom.index.borrow();
        index
            .slots
            .iter()
            .flatten()
            .filter_map(|slot| Some((slot.id, slot.data.upgrade()?)))
            .collect()
    };
    let tree = host.inner().tree.borrow();
    for (id, inst) in live_ids {
        if !tree.is_live(id) {
            continue;
        }
        let mut expected = Vec::new();
        let Ok(links) = tree.links(id) else {
            panic!("live node links missing for {id:?}");
        };
        let mut cursor = links.first;
        while let Some(child) = cursor {
            expected.push(child);
            let Ok(child_links) = tree.links(child) else {
                panic!("live child links missing for {child:?}");
            };
            cursor = child_links.next;
        }
        let Ok(actual) = inst.borrow(ctx, |data, _| {
            Ok(data
                .children
                .iter()
                .map(|&(child, _)| child)
                .collect::<Vec<_>>())
        }) else {
            panic!("failed to borrow live node {id:?}");
        };
        assert_eq!(actual, expected, "node {id:?} JS/Tree children diverged");
    }
}

pub(in crate::session::player::vm) fn flags(
    _host: &Host,
    ctx: &Ctx<'_>,
    node: &Value<'_>,
) -> js::Result<Option<NodeFlags>> {
    let Some(inst) = instance(ctx, node) else {
        return Ok(None);
    };
    inst.borrow(ctx, |data, _| Ok(Some(data.flags)))
}

pub(in crate::session::player::vm) fn set_flag(
    _host: &Host,
    ctx: &Ctx<'_>,
    node: &Value<'_>,
    flag: NodeFlags,
    enabled: bool,
) -> js::Result<()> {
    if let Some(inst) = instance(ctx, node) {
        inst.borrow_mut(ctx, |data, _| {
            data.flags.set(flag, enabled);
            Ok(())
        })?;
    }
    Ok(())
}

pub(in crate::session::player::vm) fn style_value<'js>(
    _host: &Host,
    ctx: &Ctx<'js>,
    node: &Value<'js>,
) -> js::Result<Value<'js>> {
    let Some(inst) = instance(ctx, node) else {
        return Ok(Value::new_undefined(ctx.clone()));
    };
    inst.borrow(ctx, |data, edges| get_edge_slot(edges, ctx, data.style))
}

pub(in crate::session::player::vm) fn class_value<'js>(
    _host: &Host,
    ctx: &Ctx<'js>,
    node: &Value<'js>,
) -> js::Result<Value<'js>> {
    let Some(inst) = instance(ctx, node) else {
        return Ok(Value::new_undefined(ctx.clone()));
    };
    inst.borrow(ctx, |data, edges| get_edge_slot(edges, ctx, data.class))
}

pub(in crate::session::player::vm) fn swap_class_list<'js>(
    _host: &Host,
    ctx: &Ctx<'js>,
    node: &Value<'js>,
    value: &Value<'js>,
) -> js::Result<()> {
    let Some(inst) = instance(ctx, node) else {
        return Ok(());
    };
    let is_set = !value.is_undefined() && !value.is_null();
    inst.borrow_mut(ctx, |data, edges| {
        data.flags.set(NodeFlags::HAS_CLASS_LIST, is_set);
        let rare = data.rare.get_or_insert_with(Default::default);
        set_edge_slot(edges, ctx, &mut rare.class_list, value)
    })
}

pub(in crate::session::player::vm) fn class_list_value<'js>(
    _host: &Host,
    ctx: &Ctx<'js>,
    node: &Value<'js>,
) -> js::Result<Value<'js>> {
    let Some(inst) = instance(ctx, node) else {
        return Ok(Value::new_undefined(ctx.clone()));
    };
    inst.borrow(ctx, |data, edges| {
        get_edge_slot(edges, ctx, data.rare.as_ref().and_then(|r| r.class_list))
    })
}

pub(super) fn init_list(
    ctx: &Ctx<'_>,
    node: &Value<'_>,
    build: impl FnOnce(&mut EdgeMut<'_>) -> js::Result<list::ListData>,
) -> js::Result<()> {
    let inst = instance(ctx, node).ok_or_else(|| type_error(ctx, "expected a Node"))?;
    inst.borrow_mut(ctx, |data, edges| {
        let rare = data.rare.get_or_insert_with(Default::default);
        debug_assert!(rare.list.is_none());
        rare.list = Some(Box::new(build(edges)?));
        Ok(())
    })
}

pub(super) fn with_list<R>(
    ctx: &Ctx<'_>,
    node: &Value<'_>,
    f: impl FnOnce(&list::ListData, &EdgeView<'_>) -> js::Result<R>,
) -> js::Result<Option<R>> {
    let Some(inst) = instance(ctx, node) else {
        return Ok(None);
    };
    inst.borrow(ctx, |data, edges| {
        let Some(list) = data.rare.as_ref().and_then(|r| r.list.as_deref()) else {
            return Ok(None);
        };
        f(list, edges).map(Some)
    })
}

pub(super) fn with_list_mut<R>(
    ctx: &Ctx<'_>,
    node: &Value<'_>,
    f: impl FnOnce(&mut list::ListData, &mut EdgeMut<'_>) -> js::Result<R>,
) -> js::Result<Option<R>> {
    let Some(inst) = instance(ctx, node) else {
        return Ok(None);
    };
    inst.borrow_mut(ctx, |data, edges| {
        let Some(list) = data.rare.as_mut().and_then(|r| r.list.as_deref_mut()) else {
            return Ok(None);
        };
        f(list, edges).map(Some)
    })
}

pub(in crate::session::player::vm) fn scroll_controller<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    id: impasto::ui::NodeId,
) -> Option<Value<'js>> {
    let inst = host.dom.index.borrow().get(id)?;
    inst.borrow(ctx, |data, edges| {
        let slot = data.rare.as_ref().and_then(|r| r.scroll_controller);
        match slot {
            Some(s) => edges.get(ctx, s).map(Some),
            None => Ok(None),
        }
    })
    .ok()?
}

pub(in crate::session::player::vm) fn set_scroll_controller(
    host: &Host,
    ctx: &Ctx<'_>,
    id: impasto::ui::NodeId,
    value: &Value<'_>,
) -> js::Result<()> {
    let Some(inst) = host.dom.index.borrow().get(id) else {
        return Ok(());
    };
    inst.borrow_mut(ctx, |data, edges| {
        let rare = data.rare.get_or_insert_with(Default::default);
        set_edge_slot(edges, ctx, &mut rare.scroll_controller, value)
    })
}

pub(in crate::session::player::vm) fn take_canvas<'js>(
    _host: &Host,
    ctx: &Ctx<'js>,
    node: &Value<'js>,
) -> js::Result<Value<'js>> {
    let Some(inst) = instance(ctx, node) else {
        return Ok(Value::new_undefined(ctx.clone()));
    };
    inst.borrow_mut(ctx, |data, edges| {
        let Some(slot) = data.rare.as_mut().and_then(|r| r.canvas.take()) else {
            return Ok(Value::new_undefined(ctx.clone()));
        };
        let value = edges.get(ctx, slot)?;
        edges.remove(ctx, slot)?;
        Ok(value)
    })
}

pub(in crate::session::player::vm) fn set_canvas<'js>(
    _host: &Host,
    ctx: &Ctx<'js>,
    node: &Value<'js>,
    controller: &Value<'js>,
) -> js::Result<()> {
    let Some(inst) = instance(ctx, node) else {
        return Ok(());
    };
    inst.borrow_mut(ctx, |data, edges| {
        let rare = data.rare.get_or_insert_with(Default::default);
        set_edge_slot(edges, ctx, &mut rare.canvas, controller)
    })
}

pub(in crate::session::player::vm) fn set_handler<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    node: &Value<'js>,
    key: &'static str,
    value: &Value<'js>,
) -> js::Result<()> {
    if let Some(key) = PropId::parse(key) {
        replace_handler(host, ctx, node, HandlerId::Prop(key), value)?;
    }
    Ok(())
}

pub(in crate::session::player::vm) fn replace_handler<'js>(
    _host: &Host,
    ctx: &Ctx<'js>,
    node: &Value<'js>,
    key: HandlerId,
    value: &Value<'js>,
) -> js::Result<()> {
    let Some(inst) = instance(ctx, node) else {
        return Ok(());
    };
    let is_fn = value.is_function();
    inst.borrow_mut(ctx, |data, edges| {
        if is_fn {
            let rare = data.rare.get_or_insert_with(Default::default);
            if let Some((_, slot)) = rare.handlers.iter_mut().find(|(id, _)| *id == key) {
                edges.set(ctx, *slot, value)?;
            } else {
                let slot = edges.push(ctx, value)?;
                rare.handlers.push((key, slot));
            }
        } else if let Some(rare) = data.rare.as_mut()
            && let Some(index) = rare.handlers.iter().position(|(id, _)| *id == key)
        {
            let (_, slot) = rare.handlers.swap_remove(index);
            edges.remove(ctx, slot)?;
        }
        Ok(())
    })
}

fn handler_slot(data: &NodeData, key: HandlerId) -> Option<EdgeSlot> {
    data.rare
        .as_ref()?
        .handlers
        .iter()
        .find_map(|&(id, slot)| (id == key).then_some(slot))
}

pub(in crate::session::player::vm) fn handler<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    id: impasto::ui::NodeId,
    key: HandlerId,
) -> Option<Value<'js>> {
    let inst = host.dom.index.borrow().get(id)?;
    inst.borrow(ctx, |data, edges| {
        let Some(slot) = handler_slot(data, key) else {
            return Ok(None);
        };
        edges.get(ctx, slot).map(Some)
    })
    .ok()?
}

pub(in crate::session::player::vm) fn get_handler<'js>(
    _host: &Host,
    ctx: &Ctx<'js>,
    node: &Value<'js>,
    key: &str,
) -> js::Result<Option<Function<'js>>> {
    let Some(key) = PropId::parse(key).map(HandlerId::Prop) else {
        return Ok(None);
    };
    let Some(inst) = instance(ctx, node) else {
        return Ok(None);
    };
    let val = inst.borrow(ctx, |data, edges| {
        let Some(slot) = handler_slot(data, key) else {
            return Ok(None);
        };
        edges.get(ctx, slot).map(Some)
    })?;
    Ok(val.and_then(|v| Function::from_value(v).ok()))
}

pub(in crate::session::player::vm) fn has_handler(
    _host: &Host,
    ctx: &Ctx<'_>,
    node: &Value<'_>,
    key: &str,
) -> bool {
    let Some(key) = PropId::parse(key) else {
        return false;
    };
    let Some(inst) = instance(ctx, node) else {
        return false;
    };
    inst.borrow(ctx, |data, _| {
        Ok(handler_slot(data, HandlerId::Prop(key)).is_some())
    })
    .unwrap_or(false)
}

pub(in crate::session::player::vm) fn set_rare_prop<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    node: &Value<'js>,
    key: &str,
    value: Value<'js>,
) -> js::Result<()> {
    let atom = host.dom.fixed_atom(ctx, key)?;
    set_rare_prop_atom(host, ctx, node, &atom, &value)
}

pub(in crate::session::player::vm) fn set_rare_prop_atom<'js>(
    _host: &Host,
    ctx: &Ctx<'js>,
    node: &Value<'js>,
    atom: &impl AtomKey,
    value: &Value<'js>,
) -> js::Result<()> {
    let inst = instance(ctx, node).ok_or_else(|| type_error(ctx, "expected a Node"))?;
    let existing = inst.borrow(ctx, |data, edges| {
        match data.rare.as_ref().and_then(|r| r.props) {
            Some(slot) => edges.get(ctx, slot).map(Some),
            None => Ok(None),
        }
    })?;
    let props = match existing {
        None => {
            if value.is_undefined() {
                return Ok(());
            }
            let object = kernel::null_object(ctx)?;
            inst.borrow_mut(ctx, |data, edges| {
                let rare = data.rare.get_or_insert_with(Default::default);
                set_edge_slot(edges, ctx, &mut rare.props, object.as_value())
            })?;
            object.into_value()
        }
        Some(existing) => existing,
    };
    kernel::define_atom(ctx, &props, atom, value)
}

pub(in crate::session::player::vm) fn rare_prop<'js>(
    _host: &Host,
    ctx: &Ctx<'js>,
    node: &Value<'js>,
    key: &str,
) -> js::Result<Value<'js>> {
    let Some(inst) = instance(ctx, node) else {
        return Ok(Value::new_undefined(ctx.clone()));
    };
    let existing = inst.borrow(ctx, |data, edges| {
        match data.rare.as_ref().and_then(|r| r.props) {
            Some(slot) => edges.get(ctx, slot).map(Some),
            None => Ok(None),
        }
    })?;
    let Some(existing) = existing else {
        return Ok(Value::new_undefined(ctx.clone()));
    };
    let Some(props_obj) = existing.as_object() else {
        return Ok(Value::new_undefined(ctx.clone()));
    };
    props_obj.get(key)
}

pub(super) struct PreparedInlineObject {
    id: impasto::ui::NodeId,
    align: impasto::ui::text::InlineAlign,
    alt: Option<Arc<str>>,
    present: bool,
    had_inline: bool,
}

impl PreparedInlineObject {
    pub(super) fn apply_to_tree(
        &self,
        tree: &mut impasto::ui::tree::Tree,
    ) -> Result<(), impasto::ui::Error> {
        if self.present || self.had_inline {
            tree.set_inline_object(self.id, self.align, self.alt.clone())?;
        }
        Ok(())
    }

    pub(super) fn commit_flag(&self, host: &Host, ctx: &Ctx<'_>) -> js::Result<()> {
        if (self.present || self.had_inline)
            && let Some(inst) = host.dom.index.borrow().get(self.id)
        {
            inst.borrow_mut(ctx, |data, _| {
                data.flags.set(NodeFlags::HAS_INLINE_OBJECT, self.present);
                Ok(())
            })?;
        }
        Ok(())
    }
}

pub(super) fn prepare_inline_object(
    host: &Host,
    ctx: &Ctx<'_>,
    id: impasto::ui::NodeId,
) -> js::Result<Option<PreparedInlineObject>> {
    use impasto::ui::text::InlineAlign;

    let Some(inst) = host.dom.index.borrow().get(id) else {
        return Ok(None);
    };
    let (tag, flags, props) = inst.borrow(ctx, |data, edges| {
        let props = match data.rare.as_ref().and_then(|r| r.props) {
            Some(slot) => edges.get(ctx, slot).map(Some)?,
            None => None,
        };
        Ok((data.tag, data.flags, props))
    })?;
    if matches!(tag, Tag::Text | Tag::Literal | Tag::Input) {
        return Ok(None);
    }
    let Some(props) = props.filter(|p| !p.is_null() && !p.is_undefined()) else {
        return Ok(None);
    };
    let align_atom = host.dom.fixed_atom(ctx, "inlineAlign")?;
    let alt_atom = host.dom.fixed_atom(ctx, "inlineAlt")?;
    let align = get_atom(ctx, &props, &align_atom)?;
    let alt = get_atom(ctx, &props, &alt_atom)?;
    let align = match kernel::optional_string(ctx, &align)?.as_deref() {
        Some("middle") => InlineAlign::Middle,
        Some("top") => InlineAlign::Top,
        Some("bottom") => InlineAlign::Bottom,
        _ => InlineAlign::Baseline,
    };
    let alt = kernel::optional_string(ctx, &alt)?.map(Arc::from);
    let present = align != InlineAlign::Baseline || alt.is_some();
    let had_inline = flags.contains(NodeFlags::HAS_INLINE_OBJECT);
    Ok(Some(PreparedInlineObject {
        id,
        align,
        alt,
        present,
        had_inline,
    }))
}

pub(in crate::session::player::vm) fn queue_inline_object(
    host: &Host,
    ctx: &Ctx<'_>,
    id: impasto::ui::NodeId,
) -> js::Result<()> {
    let Some(prepared) = prepare_inline_object(host, ctx, id)? else {
        return Ok(());
    };
    if prepared.present || prepared.had_inline {
        prepared.commit_flag(host, ctx)?;
        host.enqueue(Op::SetInlineObject {
            id: prepared.id,
            align: prepared.align,
            alt: prepared.alt,
        });
    }
    Ok(())
}

pub(in crate::session::player::vm) fn input_last_text(
    host: &Host,
    id: impasto::ui::NodeId,
) -> Option<String> {
    host.dom.index.borrow().slot(id)?.input_last_text.clone()
}

pub(in crate::session::player::vm) fn set_input_last_text(
    host: &Host,
    id: impasto::ui::NodeId,
    text: String,
) {
    if let Some(slot) = host.dom.index.borrow_mut().slot_mut(id) {
        slot.input_last_text = Some(text);
    }
}

pub(in crate::session::player::vm) fn with_semantics<R>(
    _host: &Host,
    ctx: &Ctx<'_>,
    node: &Value<'_>,
    f: impl FnOnce(NodeFlags, &SemanticsProps) -> R,
) -> js::Result<Option<R>> {
    let Some(inst) = instance(ctx, node) else {
        return Ok(None);
    };
    inst.borrow(ctx, |data, _| {
        let result = match data.rare.as_ref() {
            Some(rare) => f(data.flags, &rare.semantics),
            None => f(data.flags, &SemanticsProps::default()),
        };
        Ok(Some(result))
    })
}

pub(in crate::session::player::vm) fn with_semantics_mut(
    _host: &Host,
    ctx: &Ctx<'_>,
    node: &Value<'_>,
    f: impl FnOnce(&mut NodeFlags, &mut SemanticsProps),
) -> js::Result<()> {
    if let Some(inst) = instance(ctx, node) {
        inst.borrow_mut(ctx, |data, _| {
            let rare = data.rare.get_or_insert_with(Default::default);
            f(&mut data.flags, &mut rare.semantics);
            Ok(())
        })?;
    }
    Ok(())
}

pub(super) fn create<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    tag: Tag,
    text: String,
) -> js::Result<Value<'js>> {
    let value = create_basic(host, ctx, tag, text)?;
    let id = id(host, ctx, &value)?;
    if tag == Tag::Overlay && reactive::owner_handle(ctx)?.is_some() {
        let cleanup = Function::new(ctx.clone(), move |ctx: Ctx<'js>| {
            let host = host_from_ctx(&ctx)?;
            detach_overlay(&host, &ctx, id)
        })?;
        reactive::on_cleanup(ctx, &cleanup)?;
    }
    if tag == Tag::Input {
        protocol::semantics_from_node(host, ctx, &value, id, tag)?;
    }
    Ok(value)
}

pub(super) fn create_basic<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    tag: Tag,
    text: String,
) -> js::Result<Value<'js>> {
    let creation = match tag {
        Tag::View | Tag::Canvas | Tag::ShaderEffect | Tag::PlatformView => CreateKind::View,
        Tag::Stack | Tag::Overlay => CreateKind::Stack,
        Tag::Scroll => CreateKind::Scroll(impasto::ui::motion::ScrollAxis::Vertical),
        Tag::Text => CreateKind::Paragraph(Arc::from(text)),
        Tag::Literal => CreateKind::Literal(Arc::from(text)),
        Tag::Input => CreateKind::Input,
        Tag::Image => CreateKind::Image(Box::new(impasto::ui::tree::ops::ImageCreation {
            source: Arc::from(""),
            intrinsic: [0.0, 0.0],
            required: false,
        })),
    };
    create_kind(host, ctx, tag, creation)
}

pub(super) fn create_list_cell<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    axis: impasto::ui::tree::list::ListAxis,
) -> js::Result<Value<'js>> {
    create_kind(host, ctx, Tag::View, CreateKind::ListCell(axis))
}

fn create_kind<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    tag: Tag,
    creation: CreateKind,
) -> js::Result<Value<'js>> {
    let token = ClassToken::<NodeData>::of(ctx)?;
    let id = host
        .inner()
        .tree
        .borrow_mut()
        .create_node(creation)
        .map_err(|_| js::Error::Allocation)?;
    host.dom
        .structure_epoch
        .set(host.dom.structure_epoch.get().wrapping_add(1));
    let marks = &host.inner().marks;
    marks
        .nodes_created
        .set(marks.nodes_created.get().saturating_add(1));
    host.inner().nodes_changed_since_gc.set(true);

    let reserve_res = host
        .dom
        .index
        .borrow_mut()
        .reserve(id)
        .map_err(|_| js::Error::Allocation);
    if let Err(err) = reserve_res {
        let _ = host.inner().tree.borrow_mut().discard(id);
        return Err(err);
    }
    let created = token.instantiate_with_ref(
        ctx,
        NodeData {
            id,
            tag,
            flags: NodeFlags::empty(),
            index: Rc::downgrade(&host.dom.index),
            style: None,
            class: None,
            children: Vec::new(),
            rare: None,
        },
    );
    let (value, weak) = match created {
        Ok(pair) => pair,
        Err(err) => {
            let _ = host.inner().tree.borrow_mut().discard(id);
            return Err(err);
        }
    };
    host.dom.index.borrow_mut().slots[id.slot()] = Some(WeakNode {
        id,
        tag,
        data: weak,
        input_last_text: None,
    });
    Ok(value)
}

const NODE_METHODS: &[(&str, usize)] = &[
    ("focus", 0),
    ("blur", 0),
    ("rect", 0),
    ("sceneRect", 0),
    ("toLocal", 1),
    ("scrollTo", 3),
    ("fling", 2),
    ("selectAll", 0),
    ("clearSelection", 0),
    ("copySelection", 0),
    ("getText", 0),
    ("setText", 1),
    ("setSelection", 2),
    ("textLength", 0),
    ("caretAt", 1),
    ("wordRange", 1),
    ("selectionRects", 2),
    ("copyTextRange", 2),
];

fn method<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    name: &str,
    node: &Value<'js>,
    id: impasto::ui::NodeId,
    args: &[Value<'js>],
) -> js::Result<Value<'js>> {
    let arg = |i| value(ctx, args, i);
    use impasto::ui::text::Edit;
    match name {
        "focus" | "blur" | "rect" | "sceneRect" => {
            bindings::dispatch_node(host, ctx, name, id, &[])
        }
        "toLocal" => {
            let point = Object::from_js(ctx, arg(0))?;
            let x: f32 = point.get("x")?;
            let y: f32 = point.get("y")?;
            commit_read(host, ctx)?;
            let position = host.inner().tree.borrow().pointer_local(id, x, y);
            let Some((x, y)) = position else {
                return Ok(Value::new_null(ctx.clone()));
            };
            let point = Object::new(ctx.clone())?;
            point.set("x", x)?;
            point.set("y", y)?;
            Ok(point.into_value())
        }
        "scrollTo" => {
            let animate = Option::<bool>::from_js(ctx, arg(2))?.unwrap_or(false);
            bindings::dispatch_node(
                host,
                ctx,
                name,
                id,
                &[arg(0), arg(1), animate.into_js(ctx)?],
            )
        }
        "fling" => bindings::dispatch_node(host, ctx, name, id, &[arg(0), arg(1)]),
        "textLength" => {
            commit_read(host, ctx)?;
            host.inner()
                .tree
                .borrow()
                .text_len(id)
                .map_err(|error| type_error(ctx, &error.to_string()))?
                .into_js(ctx)
        }
        "caretAt" => {
            let point = Object::from_js(ctx, arg(0))?;
            let x: f32 = point.get("x")?;
            let y: f32 = point.get("y")?;
            commit_read(host, ctx)?;
            let caret = host
                .inner()
                .tree
                .borrow_mut()
                .caret_at(id, x, y)
                .map_err(|error| type_error(ctx, &error.to_string()))?;
            caret.unit.into_js(ctx)
        }
        "wordRange" => {
            let unit = u32::from_js(ctx, arg(0))?;
            commit_read(host, ctx)?;
            let (start, end) = host
                .inner()
                .tree
                .borrow_mut()
                .word_range(id, unit)
                .map_err(|error| type_error(ctx, &error.to_string()))?;
            let range = Object::new(ctx.clone())?;
            range.set("start", start)?;
            range.set("end", end)?;
            Ok(range.into_value())
        }
        "selectionRects" => bindings::dispatch_node(host, ctx, name, id, &[arg(0), arg(1)]),
        "copyTextRange" => {
            let start = u32::from_js(ctx, arg(0))?;
            let end = u32::from_js(ctx, arg(1))?;
            commit_read(host, ctx)?;
            let text = host
                .inner()
                .tree
                .borrow()
                .text_plain_copy(id, start, end)
                .map_err(|error| type_error(ctx, &error.to_string()))?;
            text.into_js(ctx)
        }
        "getText" => {
            commit_read(host, ctx)?;
            let tree = host.inner().tree.borrow();
            let text = tree.editor_text(id).or_else(|| tree.paragraph_contents(id));
            drop(tree);
            text.into_js(ctx)
        }
        "selectAll" | "clearSelection" | "copySelection" => selection(host, ctx, node, id, name),
        _ => {
            let edit = match name {
                "setText" => {
                    let text = string(ctx, args, 0)?;
                    if tag(host, ctx, node) != Some(Tag::Input) {
                        set_node_text(host, ctx, id, Arc::from(text))?;
                        if let Some(from) = parent(host, id) {
                            host.enqueue(Op::RefreshParagraphs { from });
                        }
                        return ().into_js(ctx);
                    }
                    Edit::Replace {
                        text,
                        record_undo: false,
                    }
                }
                "setSelection" => Edit::SetSelection {
                    start: u32::from_js(ctx, arg(0))?,
                    end: u32::from_js(ctx, arg(1))?,
                },
                _ => return Err(type_error(ctx, "unknown Node method")),
            };
            let reply = host
                .execute_sync(SyncOp::EditText { id, edit })
                .map_err(|e| type_error(ctx, &e.to_string()))?;
            if name == "setText"
                && let Reply::Edited(edited) = reply
            {
                set_input_last_text(host, id, edited.text);
            }
            ().into_js(ctx)
        }
    }
}

fn selection<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    node: &Value<'js>,
    id: impasto::ui::NodeId,
    command: &str,
) -> js::Result<Value<'js>> {
    use impasto::ui::tree::ops::SelectionAction;
    let group = rare_prop(host, ctx, node, "selectionArea")?
        .as_bool()
        .unwrap_or(false);
    let action = match command {
        "selectAll" => SelectionAction::SelectAll,
        "clearSelection" => SelectionAction::Clear,
        _ => SelectionAction::Copy,
    };
    let reply = host
        .execute_sync(SyncOp::Selection { id, group, action })
        .map_err(|e| type_error(ctx, &e.to_string()))?;
    if command == "copySelection"
        && let Reply::Clipboard(text) = reply
    {
        host.inner().clipboard.replace(text.clone());
        return text.into_js(ctx);
    }
    ().into_js(ctx)
}

pub(in crate::session::player::vm) fn number<'js>(
    ctx: &Ctx<'js>,
    id: impasto::ui::NodeId,
) -> Value<'js> {
    Value::new_float(ctx.clone(), id.to_raw() as f64)
}

pub(in crate::session::player::vm) fn update_input_baseline(
    host: &Host,
    id: impasto::ui::NodeId,
    text: String,
) {
    if let Some(slot) = host.dom.index.borrow_mut().slot_mut(id) {
        slot.input_last_text = Some(text);
    }
}

pub(super) fn copy_props<'js>(ctx: &Ctx<'js>, sources: &[Value<'js>]) -> js::Result<Value<'js>> {
    kernel::copy_own_properties(ctx, sources)
}
