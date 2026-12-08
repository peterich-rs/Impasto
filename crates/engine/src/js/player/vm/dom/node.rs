//! Node identities are generational tree handles. QuickJS traces native node slots.

use std::cell::{Cell, RefCell};
use std::ffi::CStr;
use std::ptr;
use std::rc::{Rc, Weak};

use rquickjs::qjs;
use rustc_hash::FxHashMap;

use super::protocol::PropId;
use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::js::player::vm) enum Tag {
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
    pub(in crate::js::player::vm) struct NodeFlags: u16 {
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
pub(in crate::js::player::vm) struct SemanticsProps {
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
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::js::player::vm) enum HandlerId {
    Prop(PropId),
    Route(i32),
    Keymap(u64),
    Threshold(u32),
}

struct RareNodeData {
    class_list: qjs::JSValue,
    canvas: qjs::JSValue,
    scroll_controller: qjs::JSValue,
    list: Option<Box<RefCell<list::ListData>>>,
    input_last_text: Option<String>,
    semantics: SemanticsProps,
    handlers: Vec<(HandlerId, qjs::JSValue)>,
    props: qjs::JSValue,
}

impl Default for RareNodeData {
    fn default() -> Self {
        Self {
            class_list: qjs::JS_UNDEFINED,
            canvas: qjs::JS_UNDEFINED,
            scroll_controller: qjs::JS_UNDEFINED,
            list: None,
            input_last_text: None,
            semantics: SemanticsProps::default(),
            handlers: Vec::new(),
            props: qjs::JS_UNDEFINED,
        }
    }
}

struct NodeData {
    id: crate::NodeId,
    tag: Tag,
    flags: NodeFlags,
    index: Weak<RefCell<NodeIndex>>,
    object: qjs::JSValue,
    style: qjs::JSValue,
    class: qjs::JSValue,
    children: Vec<(crate::NodeId, qjs::JSValue)>,
    rare: Option<Box<RareNodeData>>,
}

const STATE_KEYS: [&CStr; 8] = [
    c"disabled",
    c"selected",
    c"checked",
    c"expanded",
    c"invalid",
    c"indeterminate",
    c"pressed",
    c"busy",
];

#[derive(Default)]
struct AtomCatalog {
    owned: Vec<qjs::JSAtom>,
    states: [qjs::JSAtom; 8],
    props: FxHashMap<qjs::JSAtom, PropId>,
    routes: FxHashMap<qjs::JSAtom, i32>,
    styles: FxHashMap<qjs::JSAtom, style::StyleKey>,
    fixed: FxHashMap<&'static str, qjs::JSAtom>,
}

impl AtomCatalog {
    fn install(ctx: &Ctx<'_>) -> rquickjs::Result<Self> {
        let mut catalog = Self::default();
        let result = (|| {
            for (index, key) in STATE_KEYS.iter().enumerate() {
                catalog.states[index] = catalog.intern(ctx, key.to_bytes())?;
            }
            for (index, key) in PropId::ALL_CSTR.iter().enumerate() {
                if let Some(prop) = i32::try_from(index).ok().and_then(PropId::from_i32) {
                    let atom = catalog.intern(ctx, key.to_bytes())?;
                    catalog.props.insert(atom, prop);
                    catalog.fixed.insert(prop.as_str(), atom);
                }
            }
            for &(name, route) in bindings::GESTURES {
                let atom = catalog.intern(ctx, name.as_bytes())?;
                catalog.routes.insert(atom, route);
            }
            for &key in style::StyleKey::ALL {
                let atom = catalog.intern(ctx, key.name().as_bytes())?;
                catalog.styles.insert(atom, key);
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
                "horizontal",
                "overscan",
                "columns",
                "gap",
                "estimatedItemHeight",
                "stickyIndices",
                "items",
                "key",
                "header",
                "footer",
                "controller",
                "empty",
            ] {
                let atom = catalog.intern(ctx, key.as_bytes())?;
                catalog.fixed.insert(key, atom);
            }
            Ok(())
        })();
        if result.is_err() {
            catalog.release(ctx);
        }
        result.map(|()| catalog)
    }

    #[expect(
        unsafe_code,
        reason = "name lives through the call and this context owns the new reference"
    )]
    fn intern(&mut self, ctx: &Ctx<'_>, name: &[u8]) -> rquickjs::Result<qjs::JSAtom> {
        // SAFETY: name lives through the call and this context owns the new reference.
        let atom = unsafe {
            qjs::JS_NewAtomLen(
                ctx.as_raw().as_ptr(),
                name.as_ptr().cast(),
                name.len() as qjs::size_t,
            )
        };
        if atom == qjs::JS_ATOM_NULL {
            return Err(rquickjs::Error::Exception);
        }
        self.owned.push(atom);
        Ok(atom)
    }

    #[expect(
        unsafe_code,
        reason = "all entries own one atom reference from this live context"
    )]
    fn release(&mut self, ctx: &Ctx<'_>) {
        for atom in self.owned.drain(..) {
            // SAFETY: all entries own one atom reference from this live context.
            unsafe { qjs::JS_FreeAtom(ctx.as_raw().as_ptr(), atom) };
        }
    }
}

#[derive(Default)]
pub(in crate::js::player::vm) struct Dom {
    class: Cell<qjs::JSClassID>,
    pub(super) each_class: Cell<qjs::JSClassID>,
    pub(super) spread_class: Cell<qjs::JSClassID>,
    pub(in crate::js::player::vm) child_range_class: Cell<qjs::JSClassID>,
    atoms: RefCell<AtomCatalog>,
    class_strings: RefCell<FxHashMap<qjs::JSAtom, (raw::AtomEdge, Arc<str>)>>,
    pub(super) subscribers: RefCell<HashMap<&'static str, Vec<(u64, Saved)>>>,
    pub(super) signals: RefCell<HashMap<String, Saved>>,
    pub(super) tokens: RefCell<style::Tokens>,
    pub(in crate::js::player::vm) dark: Cell<Option<bool>>,
    pub(in crate::js::player::vm) shaders: RefCell<HashMap<String, Saved>>,
    pub(super) lists: RefCell<list::ListIndex>,
    pub(in crate::js::player::vm) list_releases: Rc<RefCell<Vec<crate::tree::list::DriverId>>>,
    pub(in crate::js::player::vm) scroll_class: Cell<qjs::JSClassID>,
    pub(in crate::js::player::vm) scroll_controllers: RefCell<FxHashSet<crate::NodeId>>,
    index: Rc<RefCell<NodeIndex>>,
    pub(in crate::js::player::vm) mirror: RefCell<topology::Mirror>,
    pub(super) hot_invoke: RefCell<Option<Saved>>,
    pub(super) split: RefCell<Option<Persistent<Function<'static>>>>,
    pub(super) vector_factory: RefCell<Option<Persistent<Function<'static>>>>,
    pub(super) path_constructor: RefCell<Option<Saved>>,
    pub(super) root: RefCell<Option<Saved>>,
    pub(super) overlay: RefCell<Option<Saved>>,
    pub(super) overlay_id: Cell<Option<crate::NodeId>>,
}

#[derive(Clone, Copy)]
struct WeakNode {
    id: crate::NodeId,
    data: NonNull<NodeData>,
}

#[derive(Default)]
struct NodeIndex {
    slots: Vec<Option<WeakNode>>,
    releases: Vec<crate::NodeId>,
}

impl NodeIndex {
    fn get(&self, id: crate::NodeId) -> Option<NonNull<NodeData>> {
        self.slots
            .get(id.slot())?
            .filter(|slot| slot.id == id)
            .map(|slot| slot.data)
    }

    fn reserve(&mut self, id: crate::NodeId) -> Result<(), std::collections::TryReserveError> {
        let len = id.slot() + 1;
        if len > self.slots.len() {
            self.slots.try_reserve(len - self.slots.len())?;
            self.slots.resize(len, None);
        }
        Ok(())
    }

    fn forget(&mut self, id: crate::NodeId, pointer: Option<NonNull<NodeData>>) {
        if let Some(slot) = self.slots.get_mut(id.slot())
            && slot.is_some_and(|slot| slot.id == id && pointer.is_none_or(|p| slot.data == p))
        {
            *slot = None;
        }
    }
}

impl Dom {
    pub(in crate::js::player::vm) fn prop_id(&self, atom: qjs::JSAtom) -> Option<PropId> {
        self.atoms.borrow().props.get(&atom).copied()
    }

    pub(in crate::js::player::vm) fn forget_list(&self, driver: crate::tree::list::DriverId) {
        self.lists.borrow_mut().remove(driver);
    }

    pub(in crate::js::player::vm) fn take_releases(&self) -> Vec<crate::NodeId> {
        std::mem::take(&mut self.index.borrow_mut().releases)
    }

    pub(in crate::js::player::vm) fn route_kind(&self, atom: qjs::JSAtom) -> Option<i32> {
        self.atoms.borrow().routes.get(&atom).copied()
    }

    pub(in crate::js::player::vm) fn state_atoms(&self) -> [qjs::JSAtom; 8] {
        self.atoms.borrow().states
    }

    pub(in crate::js::player::vm) fn fixed_atom(&self, name: &str) -> qjs::JSAtom {
        self.atoms
            .borrow()
            .fixed
            .get(name)
            .copied()
            .unwrap_or(qjs::JS_ATOM_NULL)
    }

    pub(in crate::js::player::vm) fn style_key(
        &self,
        atom: qjs::JSAtom,
    ) -> Option<style::StyleKey> {
        self.atoms.borrow().styles.get(&atom).copied()
    }

    pub(in crate::js::player::vm) fn class_string(
        &self,
        context: raw::Context<'_>,
        value: qjs::JSValue,
    ) -> rquickjs::Result<Arc<str>> {
        const MAX_ENTRIES: usize = 256;
        const MAX_KEY_BYTES: usize = 512;
        let atom = context.atom(value)?;
        if let Some((_, class)) = self.class_strings.borrow().get(&atom.raw()) {
            return Ok(Arc::clone(class));
        }
        let class: Arc<str> = context.with_string(value, |class| Arc::from(class))?;
        let mut cached = self.class_strings.borrow_mut();
        if cached.len() < MAX_ENTRIES && class.len() <= MAX_KEY_BYTES {
            cached.insert(atom.raw(), (atom.into_edge(), Arc::clone(&class)));
        }
        Ok(class)
    }

    pub(in crate::js::player::vm) fn clear(&self, ctx: &Ctx<'_>) {
        self.root.take();
        self.overlay.take();
        self.overlay_id.set(None);
        self.lists.take();
        self.scroll_controllers.borrow_mut().clear();
        self.subscribers.borrow_mut().clear();
        self.signals.borrow_mut().clear();
        self.shaders.borrow_mut().clear();
        self.index.borrow_mut().slots.clear();
        self.hot_invoke.take();
        self.split.take();
        self.vector_factory.take();
        self.path_constructor.take();
        self.class_strings.borrow_mut().clear();
        self.atoms.take().release(ctx);
    }

    pub(in crate::js::player::vm) fn forget(&self, node: crate::NodeId) {
        self.index.borrow_mut().forget(node, None);
        self.mirror.borrow_mut().forget(node);
    }
}

#[expect(
    unsafe_code,
    reason = "any class opaque is inspected through a live borrowed JSValue"
)]
fn pointer(value: qjs::JSValue) -> *mut NodeData {
    // SAFETY: any class opaque is inspected through a live borrowed JSValue.
    unsafe { qjs::JS_GetOpaque(value, qjs::JS_GetClassID(value)).cast() }
}

#[expect(
    unsafe_code,
    reason = "only this finalizer takes ownership of the opaque returned by Box::into_raw"
)]
unsafe extern "C" fn finalize(rt: *mut qjs::JSRuntime, value: qjs::JSValue) {
    let data = pointer(value);
    if !data.is_null() {
        // SAFETY: only this finalizer takes ownership of the opaque returned by Box::into_raw.
        let NodeData {
            id,
            index,
            style,
            class,
            children,
            rare,
            ..
        } = *unsafe { Box::from_raw(data) };
        if let Some(index) = index.upgrade() {
            let mut index = index.borrow_mut();
            index.forget(id, NonNull::new(data));
            index.releases.push(id);
        }
        // SAFETY: table borrow is dropped above before freeing children/values, so re-entrant
        // child finalizers cannot double-borrow `table`.
        unsafe {
            qjs::JS_FreeValueRT(rt, style);
            qjs::JS_FreeValueRT(rt, class);
            for (_, child) in children {
                qjs::JS_FreeValueRT(rt, child);
            }
            if let Some(rare) = rare {
                qjs::JS_FreeValueRT(rt, rare.class_list);
                qjs::JS_FreeValueRT(rt, rare.canvas);
                qjs::JS_FreeValueRT(rt, rare.scroll_controller);
                qjs::JS_FreeValueRT(rt, rare.props);
                for (_, handler) in rare.handlers {
                    qjs::JS_FreeValueRT(rt, handler);
                }
            }
        }
    }
}

#[expect(
    unsafe_code,
    reason = "QuickJS invokes mark for its live Node instance on the owning thread"
)]
unsafe extern "C" fn mark(rt: *mut qjs::JSRuntime, value: qjs::JSValue, mark: qjs::JS_MarkFunc) {
    let data = pointer(value);
    if !data.is_null() {
        // SAFETY: QuickJS invokes mark for its live Node instance on the owning thread.
        unsafe {
            let data = &*data;
            if !qjs::JS_IsUndefined(data.style) {
                qjs::JS_MarkValue(rt, data.style, mark);
            }
            if !qjs::JS_IsUndefined(data.class) {
                qjs::JS_MarkValue(rt, data.class, mark);
            }
            for &(_, child) in &data.children {
                qjs::JS_MarkValue(rt, child, mark);
            }
            if let Some(rare) = &data.rare {
                if !qjs::JS_IsUndefined(rare.class_list) {
                    qjs::JS_MarkValue(rt, rare.class_list, mark);
                }
                if !qjs::JS_IsUndefined(rare.canvas) {
                    qjs::JS_MarkValue(rt, rare.canvas, mark);
                }
                qjs::JS_MarkValue(rt, rare.scroll_controller, mark);
                if let Some(list) = &rare.list {
                    list.borrow().mark(mark);
                }
                if !qjs::JS_IsUndefined(rare.props) {
                    qjs::JS_MarkValue(rt, rare.props, mark);
                }
                for &(_, handler) in &rare.handlers {
                    qjs::JS_MarkValue(rt, handler, mark);
                }
            }
        }
    }
}

#[expect(
    unsafe_code,
    reason = "registration uses only the live context and its runtime on the VM thread"
)]
pub(super) fn install<'js>(host: &Host, ctx: &Ctx<'js>) -> rquickjs::Result<()> {
    *host.dom.tokens.borrow_mut() = style::theme_vars::tokens_of(None).unwrap_or_default();
    let prototype = Object::new_proto(ctx.clone(), None)?;
    let context = raw::Context::from_ctx(ctx);
    for (magic, &(name, _)) in NODE_METHODS.iter().enumerate() {
        let magic = c_int::try_from(magic).map_err(|_| rquickjs::Error::Allocation)?;
        let function = context.function(node_method, magic, &mut [])?;
        let function = Function::from_value(context.wrap(ctx, function.raw()))?;
        function.set_name(name)?;
        prototype.set(name, function)?;
    }
    let mut class = 0;
    let raw = ctx.as_raw().as_ptr();
    // SAFETY: registration uses only the live context and its runtime on the VM thread.
    unsafe {
        let rt = qjs::JS_GetRuntime(raw);
        qjs::JS_NewClassID(rt, &mut class);
        let definition = qjs::JSClassDef {
            class_name: c"Node".as_ptr(),
            finalizer: Some(finalize),
            gc_mark: Some(mark),
            call: None,
            exotic: ptr::null_mut(),
        };
        if qjs::JS_NewClass(rt, class, &definition) < 0 {
            return Err(rquickjs::Error::Allocation);
        }
        qjs::JS_SetClassProto(raw, class, qjs::JS_DupValue(raw, prototype.as_raw()));
    }
    host.dom.class.set(class);
    host.dom
        .child_range_class
        .set(register_child_range_class(ctx)?);
    *host.dom.atoms.borrow_mut() = AtomCatalog::install(ctx)?;
    Ok(())
}

fn data(host: &Host, value: &Value<'_>) -> Option<(*mut NodeData, crate::NodeId, Tag)> {
    data_raw(host, value.as_raw())
}

#[expect(
    unsafe_code,
    reason = "the class ID is registered in the same VM and value keeps the object alive"
)]
fn data_raw(host: &Host, value: qjs::JSValue) -> Option<(*mut NodeData, crate::NodeId, Tag)> {
    // SAFETY: the class ID is registered in the same VM and value keeps the object alive.
    let pointer: *mut NodeData = unsafe { qjs::JS_GetOpaque(value, host.dom.class.get()).cast() };
    if pointer.is_null() {
        None
    } else {
        // SAFETY: the pointer belongs to this class and the object is borrowed.
        let data = unsafe { &*pointer };
        Some((pointer, data.id, data.tag))
    }
}

pub(in crate::js::player::vm) fn id(
    host: &Host,
    ctx: &Ctx<'_>,
    value: &Value<'_>,
) -> rquickjs::Result<crate::NodeId> {
    id_raw(host, ctx, value.as_raw())
}

pub(in crate::js::player::vm) fn id_raw(
    host: &Host,
    ctx: &Ctx<'_>,
    value: qjs::JSValue,
) -> rquickjs::Result<crate::NodeId> {
    raw_id(host, raw::Context::from_ctx(ctx), value)
}

pub(in crate::js::player::vm) fn raw_id(
    host: &Host,
    context: raw::Context<'_>,
    value: qjs::JSValue,
) -> rquickjs::Result<crate::NodeId> {
    data_raw(host, value).map(|(_, id, _)| id).ok_or_else(|| {
        context.throw_type(c"expected a Node");
        rquickjs::Error::Exception
    })
}

pub(in crate::js::player::vm) fn tag(host: &Host, value: &Value<'_>) -> Option<Tag> {
    data(host, value).map(|(_, _, tag)| tag)
}

pub(in crate::js::player::vm) fn tag_raw(host: &Host, value: qjs::JSValue) -> Option<Tag> {
    data_raw(host, value).map(|(_, _, tag)| tag)
}

#[expect(
    unsafe_code,
    reason = "lookup_raw returns an owned reference on this context, or JS_NULL"
)]
pub(in crate::js::player::vm) fn lookup<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    id: crate::NodeId,
) -> rquickjs::Result<Value<'js>> {
    let raw = lookup_raw(host, raw::Context::from_ctx(ctx), id);
    // SAFETY: lookup_raw returns an owned reference on this context, or JS_NULL.
    Ok(unsafe { Value::from_raw(ctx.clone(), raw) })
}

#[expect(
    unsafe_code,
    reason = "finalization clears the matching slot before releasing any of its edges"
)]
pub(in crate::js::player::vm) fn lookup_raw(
    host: &Host,
    context: raw::Context<'_>,
    id: crate::NodeId,
) -> qjs::JSValue {
    let index = host.dom.index.borrow();
    index.get(id).map_or(qjs::JS_NULL, |pointer| {
        // SAFETY: finalization clears the matching slot before releasing any of its edges.
        // Duplicating the live object cannot run JS or trigger collection.
        context.dup(unsafe { pointer.as_ref().object })
    })
}

pub(in crate::js::player::vm) fn lookup_tag(host: &Host, id: crate::NodeId) -> Option<Tag> {
    host.dom.mirror.borrow().tag(id)
}

pub(in crate::js::player::vm) fn parent(host: &Host, id: crate::NodeId) -> Option<crate::NodeId> {
    host.dom.mirror.borrow().links(id).ok()?.parent
}

pub(super) fn single_literal(host: &Host, id: crate::NodeId) -> Option<crate::NodeId> {
    let mirror = host.dom.mirror.borrow();
    let links = mirror.links(id).ok()?;
    let child = links.first?;
    (links.last == Some(child)
        && mirror.tag(id) == Some(Tag::Text)
        && mirror.tag(child) == Some(Tag::Literal))
    .then_some(child)
}

#[expect(
    unsafe_code,
    reason = "ptr points to live NodeData while the caller roots node"
)]
pub(in crate::js::player::vm) fn flags_raw(host: &Host, node: qjs::JSValue) -> Option<NodeFlags> {
    data_raw(host, node).map(|(ptr, _, _)| {
        // SAFETY: ptr points to live NodeData while the caller roots node.
        unsafe { (*ptr).flags }
    })
}

pub(in crate::js::player::vm) fn set_flag(
    host: &Host,
    node: &Value<'_>,
    flag: NodeFlags,
    enabled: bool,
) {
    set_flag_raw(host, node.as_raw(), flag, enabled);
}

#[expect(
    unsafe_code,
    reason = "single-threaded VM access; no JS executes while mutating `flags`"
)]
pub(in crate::js::player::vm) fn set_flag_raw(
    host: &Host,
    node: qjs::JSValue,
    flag: NodeFlags,
    enabled: bool,
) {
    if let Some((ptr, _, _)) = data_raw(host, node) {
        // SAFETY: single-threaded VM access; no JS executes while mutating `flags`.
        unsafe { (*ptr).flags.set(flag, enabled) };
    }
}

#[expect(
    unsafe_code,
    reason = "no JS runs while reserving space in the live weak slot"
)]
pub(super) fn reserve_child(host: &Host, parent: crate::NodeId) -> rquickjs::Result<()> {
    let Some(mut pointer) = host.dom.index.borrow().get(parent) else {
        return Ok(());
    };
    // SAFETY: no JS runs while reserving space in the live weak slot.
    unsafe { pointer.as_mut().children.try_reserve(1) }.map_err(|_| rquickjs::Error::Allocation)
}

#[expect(
    unsafe_code,
    reason = "all pointers come from live slots and the topology excludes cycles"
)]
pub(super) fn retain_insert(
    host: &Host,
    context: raw::Context<'_>,
    parent: crate::NodeId,
    child: crate::NodeId,
    before: Option<crate::NodeId>,
    old: Option<crate::NodeId>,
) {
    let displaced = {
        let index = host.dom.index.borrow();
        let Some(child_data) = index.get(child) else {
            return;
        };
        // SAFETY: all pointers come from live slots and the topology excludes cycles.
        // Only one node's children are mutated at a time.
        unsafe {
            let object = child_data.as_ref().object;
            let displaced = old
                .and_then(|id| index.get(id))
                .and_then(|mut data| unlink(data.as_mut(), child));
            if let Some(mut pointer) = index.get(parent) {
                let node = pointer.as_mut();
                let position = before
                    .and_then(|id| node.children.iter().position(|&(child, _)| child == id))
                    .unwrap_or(node.children.len());
                node.children.insert(position, (child, context.dup(object)));
            }
            displaced
        }
    };
    if let Some(value) = displaced {
        let _owned = context.owned(value);
    }
}

#[expect(
    unsafe_code,
    reason = "the weak slot remains valid while no QuickJS code runs"
)]
pub(super) fn retain_detach(
    host: &Host,
    context: raw::Context<'_>,
    parent: crate::NodeId,
    child: crate::NodeId,
) {
    let displaced = {
        let index = host.dom.index.borrow();
        // SAFETY: the weak slot remains valid while no QuickJS code runs.
        unsafe {
            index
                .get(parent)
                .and_then(|mut data| unlink(data.as_mut(), child))
        }
    };
    if let Some(value) = displaced {
        let _owned = context.owned(value);
    }
}

fn unlink(node: &mut NodeData, child: crate::NodeId) -> Option<qjs::JSValue> {
    let position = node.children.iter().position(|&(id, _)| id == child)?;
    Some(node.children.remove(position).1)
}

#[expect(
    unsafe_code,
    reason = "the validated children cannot alias their parent, and dup"
)]
pub(super) fn retain_range(
    host: &Host,
    context: raw::Context<'_>,
    parent: crate::NodeId,
    children: &[crate::NodeId],
) {
    let previous = {
        let index = host.dom.index.borrow();
        let Some(mut pointer) = index.get(parent) else {
            return;
        };
        // SAFETY: the validated children cannot alias their parent, and dup
        // cannot execute JS while these weak slots are in use.
        unsafe {
            let data = pointer.as_mut();
            let previous = std::mem::take(&mut data.children);
            data.children.extend(children.iter().filter_map(|&id| {
                let child = index.get(id)?;
                Some((id, context.dup(child.as_ref().object)))
            }));
            previous
        }
    };
    for (_, value) in previous {
        let _owned = context.owned(value);
    }
}

#[expect(
    unsafe_code,
    reason = "both inputs are rooted on this context and releasing the old"
)]
pub(in crate::js::player::vm) fn set_style_raw(
    host: &Host,
    context: raw::Context<'_>,
    node: qjs::JSValue,
    value: qjs::JSValue,
) {
    if let Some((pointer, _, _)) = data_raw(host, node) {
        // SAFETY: both inputs are rooted on this context and releasing the old
        // value happens after the field borrow ends.
        let old = unsafe {
            let data = &mut *pointer;
            data.flags.insert(NodeFlags::STYLE_WRITTEN);
            std::mem::replace(&mut data.style, context.dup(value))
        };
        let _owned = context.owned(old);
    }
}

#[expect(unsafe_code, reason = "`(*ptr).style` belongs to `ctx`")]
pub(in crate::js::player::vm) fn style_value<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    node: &Value<'js>,
) -> Value<'js> {
    let Some((ptr, _, _)) = data(host, node) else {
        return Value::new_undefined(ctx.clone());
    };
    // SAFETY: `(*ptr).style` belongs to `ctx`.
    unsafe {
        Value::from_raw(
            ctx.clone(),
            qjs::JS_DupValue(ctx.as_raw().as_ptr(), (*ptr).style),
        )
    }
}

#[expect(
    unsafe_code,
    reason = "both inputs are rooted on this context. Release after replacing the edge"
)]
pub(in crate::js::player::vm) fn set_class_raw(
    host: &Host,
    context: raw::Context<'_>,
    node: qjs::JSValue,
    value: qjs::JSValue,
) {
    if let Some((pointer, _, _)) = data_raw(host, node) {
        // SAFETY: both inputs are rooted on this context. Release after replacing the edge.
        let old = unsafe { std::mem::replace(&mut (*pointer).class, context.dup(value)) };
        let _owned = context.owned(old);
    }
}

#[expect(unsafe_code, reason = "`(*ptr).class` belongs to `ctx`")]
pub(in crate::js::player::vm) fn class_value<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    node: &Value<'js>,
) -> Value<'js> {
    let Some((ptr, _, _)) = data(host, node) else {
        return Value::new_undefined(ctx.clone());
    };
    // SAFETY: `(*ptr).class` belongs to `ctx`.
    unsafe {
        Value::from_raw(
            ctx.clone(),
            qjs::JS_DupValue(ctx.as_raw().as_ptr(), (*ptr).class),
        )
    }
}

#[expect(
    unsafe_code,
    reason = "single-threaded access; `prev` is freed after mutable borrow ends"
)]
pub(in crate::js::player::vm) fn swap_class_list<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    node: &Value<'js>,
    value: &Value<'js>,
) {
    let Some((ptr, _, _)) = data(host, node) else {
        return;
    };
    let cx = ctx.as_raw().as_ptr();
    let is_set = !value.is_undefined() && !value.is_null();
    // SAFETY: single-threaded access; `prev` is freed after mutable borrow ends.
    let prev = unsafe {
        (*ptr).flags.set(NodeFlags::HAS_CLASS_LIST, is_set);
        let rare = (*ptr).rare.get_or_insert_with(Default::default);
        let next = qjs::JS_DupValue(cx, value.as_raw());
        std::mem::replace(&mut rare.class_list, next)
    };
    // SAFETY: `prev` was owned by `rare.class_list`.
    unsafe { qjs::JS_FreeValue(cx, prev) };
}

#[expect(unsafe_code, reason = "`ptr` is valid while `node` is live")]
pub(in crate::js::player::vm) fn class_list_value<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    node: &Value<'js>,
) -> Value<'js> {
    let raw = data(host, node).map_or(qjs::JS_UNDEFINED, |(ptr, _, _)| {
        // SAFETY: `ptr` is valid while `node` is live.
        unsafe {
            (*ptr)
                .rare
                .as_ref()
                .map_or(qjs::JS_UNDEFINED, |r| r.class_list)
        }
    });
    // SAFETY: `raw` is undefined or a live JSValue on `ctx`.
    unsafe { Value::from_raw(ctx.clone(), qjs::JS_DupValue(ctx.as_raw().as_ptr(), raw)) }
}

#[expect(
    unsafe_code,
    reason = "node is rooted. Storage is installed once at construction"
)]
pub(super) fn set_list(host: &Host, node: &Value<'_>, list: list::ListData) {
    if let Some((ptr, _, _)) = data(host, node) {
        // SAFETY: node is rooted. Storage is installed once at construction.
        unsafe {
            let rare = (*ptr).rare.get_or_insert_with(Default::default);
            debug_assert!(rare.list.is_none());
            rare.list = Some(Box::new(RefCell::new(list)));
        }
    }
}

#[expect(
    unsafe_code,
    reason = "the borrowed viewport roots its list allocation, whose address"
)]
pub(super) fn list<'node>(
    host: &Host,
    node: &'node Value<'_>,
) -> Option<&'node RefCell<list::ListData>> {
    let (ptr, _, _) = data(host, node)?;
    // SAFETY: the borrowed viewport roots its list allocation, whose address
    // remains stable from installation to finalization.
    unsafe { (*ptr).rare.as_ref()?.list.as_deref() }
}

#[expect(
    unsafe_code,
    reason = "the current weak slot stays live until the controller is duplicated"
)]
pub(in crate::js::player::vm) fn scroll_controller<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    id: crate::NodeId,
) -> Option<Value<'js>> {
    let index = host.dom.index.borrow();
    // SAFETY: the current weak slot stays live until the controller is duplicated.
    let value = unsafe { index.get(id)?.as_ref().rare.as_ref()?.scroll_controller };
    // SAFETY: this checks the tag of a live edge on this context.
    (!unsafe { qjs::JS_IsUndefined(value) }).then(|| raw::Context::from_ctx(ctx).wrap(ctx, value))
}

#[expect(
    unsafe_code,
    reason = "the live slot has exclusive access here, with no reentrant operation"
)]
pub(in crate::js::player::vm) fn set_scroll_controller(
    host: &Host,
    context: raw::Context<'_>,
    id: crate::NodeId,
    value: qjs::JSValue,
) {
    let old = {
        let index = host.dom.index.borrow();
        let Some(mut pointer) = index.get(id) else {
            return;
        };
        // SAFETY: the live slot has exclusive access here, with no reentrant operation.
        unsafe {
            let rare = pointer.as_mut().rare.get_or_insert_with(Default::default);
            std::mem::replace(&mut rare.scroll_controller, context.dup(value))
        }
    };
    let _owned = context.owned(old);
}

#[expect(
    unsafe_code,
    reason = "moves ownership of `rare.canvas` out into `Value::from_raw`"
)]
pub(in crate::js::player::vm) fn take_canvas<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    node: &Value<'js>,
) -> Value<'js> {
    let Some((ptr, _, _)) = data(host, node) else {
        return Value::new_undefined(ctx.clone());
    };
    // SAFETY: moves ownership of `rare.canvas` out into `Value::from_raw`.
    let raw = unsafe {
        (*ptr).rare.as_mut().map_or(qjs::JS_UNDEFINED, |r| {
            std::mem::replace(&mut r.canvas, qjs::JS_UNDEFINED)
        })
    };
    // SAFETY: `raw` is owned (`JS_UNDEFINED` or the taken controller).
    unsafe { Value::from_raw(ctx.clone(), raw) }
}

#[expect(
    unsafe_code,
    reason = "single-threaded access; `prev` is freed after borrow ends"
)]
pub(in crate::js::player::vm) fn set_canvas<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    node: &Value<'js>,
    controller: &Value<'js>,
) {
    let Some((ptr, _, _)) = data(host, node) else {
        return;
    };
    let cx = ctx.as_raw().as_ptr();
    // SAFETY: single-threaded access; `prev` is freed after borrow ends.
    let prev = unsafe {
        let rare = (*ptr).rare.get_or_insert_with(Default::default);
        let next = qjs::JS_DupValue(cx, controller.as_raw());
        std::mem::replace(&mut rare.canvas, next)
    };
    // SAFETY: `prev` was owned by `rare.canvas`.
    unsafe { qjs::JS_FreeValue(cx, prev) };
}

pub(in crate::js::player::vm) fn set_handler<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    node: &Value<'js>,
    key: &'static str,
    value: &Value<'js>,
) {
    if let Some(key) = PropId::parse(key) {
        replace_handler(host, ctx, node, HandlerId::Prop(key), value);
    }
}

pub(in crate::js::player::vm) fn replace_handler<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    node: &Value<'js>,
    key: HandlerId,
    value: &Value<'js>,
) {
    replace_handler_raw(
        host,
        raw::Context::from_ctx(ctx),
        node.as_raw(),
        key,
        value.as_raw(),
    );
}

#[expect(
    unsafe_code,
    reason = "ptr belongs to the rooted node. Mutation ends before dropping"
)]
pub(in crate::js::player::vm) fn replace_handler_raw(
    host: &Host,
    context: raw::Context<'_>,
    node: qjs::JSValue,
    key: HandlerId,
    value: qjs::JSValue,
) {
    let Some((ptr, _, _)) = data_raw(host, node) else {
        return;
    };
    let next = context.is_function(value).then(|| context.dup(value));
    // SAFETY: ptr belongs to the rooted node. Mutation ends before dropping
    // the previous callable, whose finalizer may reenter node storage.
    let previous = unsafe {
        let data = &mut *ptr;
        if let Some(value) = next {
            let rare = data.rare.get_or_insert_with(Default::default);
            if let Some((_, previous)) = rare.handlers.iter_mut().find(|(id, _)| *id == key) {
                Some(std::mem::replace(previous, value))
            } else {
                rare.handlers.push((key, value));
                None
            }
        } else {
            data.rare.as_mut().and_then(|rare| {
                let index = rare.handlers.iter().position(|(id, _)| *id == key)?;
                Some(rare.handlers.swap_remove(index).1)
            })
        }
    };
    if let Some(value) = previous {
        let _owned = context.owned(value);
    }
}

fn handler_value(data: &NodeData, key: HandlerId) -> Option<qjs::JSValue> {
    data.rare
        .as_ref()?
        .handlers
        .iter()
        .find_map(|&(id, value)| (id == key).then_some(value))
}

#[expect(
    unsafe_code,
    reason = "wraps a live node from the indexed slot and duplicates its reference"
)]
pub(in crate::js::player::vm) fn handler<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    id: crate::NodeId,
    key: HandlerId,
) -> Option<Value<'js>> {
    let index = host.dom.index.borrow();
    // SAFETY: wraps a live node from the indexed slot and duplicates its reference
    // callable before anything can reenter JS or release node references.
    let value = handler_value(unsafe { index.get(id)?.as_ref() }, key)?;
    Some(raw::Context::from_ctx(ctx).wrap(ctx, value))
}

#[expect(
    unsafe_code,
    reason = "the borrowed node roots its callable until the duplicate is made"
)]
pub(in crate::js::player::vm) fn get_handler<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    node: &Value<'js>,
    key: &str,
) -> Option<Function<'js>> {
    let key = HandlerId::Prop(PropId::parse(key)?);
    let (ptr, _, _) = data(host, node)?;
    // SAFETY: the borrowed node roots its callable until the duplicate is made.
    let value = handler_value(unsafe { &*ptr }, key)?;
    Function::from_value(raw::Context::from_ctx(ctx).wrap(ctx, value)).ok()
}

#[expect(
    unsafe_code,
    reason = "the borrowed node keeps its opaque storage live"
)]
pub(in crate::js::player::vm) fn has_handler(host: &Host, node: &Value<'_>, key: &str) -> bool {
    let Some(key) = PropId::parse(key) else {
        return false;
    };
    data(host, node).is_some_and(|(ptr, _, _)| {
        // SAFETY: the borrowed node keeps its opaque storage live.
        handler_value(unsafe { &*ptr }, HandlerId::Prop(key)).is_some()
    })
}

pub(in crate::js::player::vm) fn set_rare_prop<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    node: &Value<'js>,
    key: &str,
    value: Value<'js>,
) -> rquickjs::Result<()> {
    let context = raw::Context::from_ctx(ctx);
    let interned = host.dom.fixed_atom(key);
    if interned != qjs::JS_ATOM_NULL {
        return set_rare_prop_raw(host, context, node.as_raw(), interned, value.as_raw());
    }
    let name = key.into_js(ctx)?;
    let atom = context.atom(name.as_raw())?;
    set_rare_prop_raw(host, context, node.as_raw(), atom.raw(), value.as_raw())
}

#[expect(
    unsafe_code,
    reason = "the caller roots the node, and the field borrow ends before an allocation"
)]
pub(in crate::js::player::vm) fn set_rare_prop_raw(
    host: &Host,
    context: raw::Context<'_>,
    node: qjs::JSValue,
    atom: qjs::JSAtom,
    value: qjs::JSValue,
) -> rquickjs::Result<()> {
    let (pointer, _, _) =
        data_raw(host, node).ok_or_else(|| context.type_error("expected a Node"))?;
    // SAFETY: the caller roots the node, and the field borrow ends before an allocation.
    let existing = unsafe {
        (*pointer)
            .rare
            .as_ref()
            .map_or(qjs::JS_UNDEFINED, |rare| rare.props)
    };
    let props = if context.is_nullish(existing) {
        if context.equal(value, qjs::JS_UNDEFINED) {
            return Ok(());
        }
        let object = context.null_object()?;
        // SAFETY: the node still roots its opaque data, and the new object becomes a traced edge.
        let displaced = unsafe {
            let rare = (*pointer).rare.get_or_insert_with(Default::default);
            std::mem::replace(&mut rare.props, context.dup(object.raw()))
        };
        let _owned = context.owned(displaced)?;
        object
    } else {
        context.owned(context.dup(existing))?
    };
    context.define(props.raw(), atom, value)
}

#[expect(
    unsafe_code,
    reason = "reads pointer field without holding borrow across QuickJS calls"
)]
pub(in crate::js::player::vm) fn rare_prop<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    node: &Value<'js>,
    key: &str,
) -> rquickjs::Result<Value<'js>> {
    let Some((ptr, _, _)) = data(host, node) else {
        return Ok(Value::new_undefined(ctx.clone()));
    };
    // SAFETY: reads pointer field without holding borrow across QuickJS calls.
    let existing = unsafe { (*ptr).rare.as_ref().map_or(qjs::JS_UNDEFINED, |r| r.props) };
    // SAFETY: checks QuickJS undefined tag.
    if unsafe { qjs::JS_IsUndefined(existing) } {
        return Ok(Value::new_undefined(ctx.clone()));
    }
    // SAFETY: `existing` is a live JS Object.
    let props_obj = Object::from_js(ctx, unsafe {
        Value::from_raw(
            ctx.clone(),
            qjs::JS_DupValue(ctx.as_raw().as_ptr(), existing),
        )
    })?;
    props_obj.get(key)
}

#[expect(
    unsafe_code,
    reason = "object owns a reference and the field is read without calling JavaScript"
)]
pub(in crate::js::player::vm) fn queue_inline_object(
    host: &Host,
    context: raw::Context<'_>,
    id: crate::NodeId,
) -> rquickjs::Result<()> {
    use crate::text::InlineAlign;

    let object = lookup_raw(host, context, id);
    let object = context.owned(object)?;
    let Some((pointer, _, tag)) = data_raw(host, object.raw()) else {
        return Ok(());
    };
    if matches!(tag, Tag::Text | Tag::Literal | Tag::Input) {
        return Ok(());
    }
    // SAFETY: object owns a reference and the field is read without calling JavaScript.
    let props = unsafe {
        (*pointer)
            .rare
            .as_ref()
            .map_or(qjs::JS_UNDEFINED, |rare| rare.props)
    };
    if context.is_nullish(props) {
        return Ok(());
    }
    let align = context.get(props, host.dom.fixed_atom("inlineAlign"))?;
    let alt = context.get(props, host.dom.fixed_atom("inlineAlt"))?;
    let align = match context.optional_string(align.raw())?.as_deref() {
        Some("middle") => InlineAlign::Middle,
        Some("top") => InlineAlign::Top,
        Some("bottom") => InlineAlign::Bottom,
        _ => InlineAlign::Baseline,
    };
    let alt = context.optional_string(alt.raw())?.map(Arc::from);
    let present = align != InlineAlign::Baseline || alt.is_some();
    let had_inline = flags_raw(host, object.raw())
        .is_some_and(|flags| flags.contains(NodeFlags::HAS_INLINE_OBJECT));
    if present || had_inline {
        set_flag_raw(host, object.raw(), NodeFlags::HAS_INLINE_OBJECT, present);
        host.enqueue(Op::SetInlineObject { id, align, alt });
    }
    Ok(())
}

#[expect(
    unsafe_code,
    reason = "`ptr` is valid; string is cloned out before returning"
)]
pub(in crate::js::player::vm) fn input_last_text(host: &Host, node: &Value<'_>) -> Option<String> {
    let (ptr, _, _) = data(host, node)?;
    // SAFETY: `ptr` is valid; string is cloned out before returning.
    unsafe { (*ptr).rare.as_ref()?.input_last_text.clone() }
}

#[expect(
    unsafe_code,
    reason = "single-threaded access; mutates `RareNodeData::input_last_text`"
)]
pub(in crate::js::player::vm) fn set_input_last_text(host: &Host, node: &Value<'_>, text: String) {
    if let Some((ptr, _, _)) = data(host, node) {
        // SAFETY: single-threaded access; mutates `RareNodeData::input_last_text`.
        unsafe {
            (*ptr)
                .rare
                .get_or_insert_with(Default::default)
                .input_last_text = Some(text);
        }
    }
}

pub(in crate::js::player::vm) fn with_semantics<R>(
    host: &Host,
    node: &Value<'_>,
    f: impl FnOnce(NodeFlags, &SemanticsProps) -> R,
) -> Option<R> {
    with_semantics_raw(host, node.as_raw(), f)
}

#[expect(
    unsafe_code,
    reason = "`ptr` is live; caller only reads flags and semantics strings"
)]
pub(in crate::js::player::vm) fn with_semantics_raw<R>(
    host: &Host,
    node: qjs::JSValue,
    f: impl FnOnce(NodeFlags, &SemanticsProps) -> R,
) -> Option<R> {
    let (ptr, _, _) = data_raw(host, node)?;
    // SAFETY: `ptr` is live; caller only reads flags and semantics strings.
    let (flags, rare) = unsafe { ((*ptr).flags, (*ptr).rare.as_ref()) };
    if let Some(rare) = rare {
        Some(f(flags, &rare.semantics))
    } else {
        Some(f(flags, &SemanticsProps::default()))
    }
}

pub(in crate::js::player::vm) fn with_semantics_mut(
    host: &Host,
    node: &Value<'_>,
    f: impl FnOnce(&mut NodeFlags, &mut SemanticsProps),
) {
    with_semantics_raw_mut(host, node.as_raw(), f);
}

#[expect(
    unsafe_code,
    reason = "single-threaded access; no QuickJS calls occur inside `f`"
)]
pub(in crate::js::player::vm) fn with_semantics_raw_mut(
    host: &Host,
    node: qjs::JSValue,
    f: impl FnOnce(&mut NodeFlags, &mut SemanticsProps),
) {
    if let Some((ptr, _, _)) = data_raw(host, node) {
        // SAFETY: single-threaded access; no QuickJS calls occur inside `f`.
        unsafe {
            let rare = (*ptr).rare.get_or_insert_with(Default::default);
            f(&mut (*ptr).flags, &mut rare.semantics);
        }
    }
}

#[expect(unsafe_code, reason = "create_raw returns an owned Node on ctx")]
pub(super) fn create<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    tag: Tag,
    text: String,
) -> rquickjs::Result<Value<'js>> {
    let context = raw::Context::from_ctx(ctx);
    let raw = create_raw(host, context, tag, text)?;
    // SAFETY: create_raw returns an owned Node on ctx.
    let value = unsafe { Value::from_raw(ctx.clone(), raw) };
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

pub(super) fn create_raw(
    host: &Host,
    context: raw::Context<'_>,
    tag: Tag,
    text: String,
) -> rquickjs::Result<qjs::JSValue> {
    let creation = match tag {
        Tag::View | Tag::Canvas | Tag::ShaderEffect | Tag::PlatformView => CreateKind::View,
        Tag::Stack | Tag::Overlay => CreateKind::Stack,
        Tag::Scroll => CreateKind::Scroll(crate::motion::ScrollAxis::Vertical),
        Tag::Text => CreateKind::Paragraph(Arc::from(text)),
        Tag::Literal => CreateKind::Literal(Arc::from(text)),
        Tag::Input => CreateKind::Input,
        Tag::Image => CreateKind::Image(Box::new(crate::tree::ops::ImageCreation {
            source: Arc::from(""),
            intrinsic: [0.0, 0.0],
            required: false,
        })),
    };
    create_raw_node(host, context, tag, creation)
}

pub(super) fn create_list_cell(
    host: &Host,
    context: raw::Context<'_>,
    axis: crate::tree::list::ListAxis,
) -> rquickjs::Result<qjs::JSValue> {
    create_raw_node(host, context, Tag::View, CreateKind::ListCell(axis))
}

#[expect(
    unsafe_code,
    reason = "this context is locked and the Node class was installed before entry"
)]
fn create_raw_node(
    host: &Host,
    context: raw::Context<'_>,
    tag: Tag,
    creation: CreateKind,
) -> rquickjs::Result<qjs::JSValue> {
    // SAFETY: this context is locked and the Node class was installed before entry.
    let value =
        context.owned(unsafe { qjs::JS_NewObjectClass(context.cx, host.dom.class.get()) })?;
    let reserved = host
        .ids
        .reserve()
        .map_err(|_| rquickjs::Error::Allocation)?;
    let id = reserved.id();
    host.dom
        .index
        .borrow_mut()
        .reserve(id)
        .map_err(|_| rquickjs::Error::Allocation)?;
    let data = Box::new(NodeData {
        id,
        tag,
        flags: NodeFlags::empty(),
        index: Rc::downgrade(&host.dom.index),
        object: value.raw(),
        style: qjs::JS_UNDEFINED,
        class: qjs::JS_UNDEFINED,
        children: Vec::new(),
        rare: None,
    });
    let pointer = NonNull::from(Box::leak(data));
    // SAFETY: the live Node object takes ownership of the box only on success.
    if unsafe { qjs::JS_SetOpaque(value.raw(), pointer.as_ptr().cast()) } < 0 {
        // SAFETY: setting opaque failed and this code is still the only box owner.
        drop(unsafe { Box::from_raw(pointer.as_ptr()) });
        return Err(rquickjs::Error::Allocation);
    }
    host.dom.index.borrow_mut().slots[id.slot()] = Some(WeakNode { id, data: pointer });
    host.dom.mirror.borrow_mut().create(id, tag);
    host.enqueue(Op::Create {
        reserved,
        kind: creation,
    });
    Ok(value.take())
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

#[expect(unsafe_code, reason = "uses the borrowed native Node method frame")]
unsafe extern "C" fn node_method(
    cx: *mut qjs::JSContext,
    this: qjs::JSValue,
    argc: c_int,
    argv: *mut qjs::JSValue,
    magic: c_int,
    _captures: *mut qjs::JSValue,
) -> qjs::JSValue {
    // SAFETY: the receiver and argument array are rooted by the native frame.
    unsafe {
        raw::enter(cx, argc, argv, |frame| {
            let id = raw_id(frame.host, frame.context, this)?;
            let &(name, arity) = NODE_METHODS
                .get(magic as usize)
                .ok_or(rquickjs::Error::Unknown)?;
            frame.context.local(|ctx| {
                let receiver = frame.context.wrap(ctx, this);
                let args: Vec<_> = (0..arity)
                    .map(|i| frame.context.wrap(ctx, frame.arg(i)))
                    .collect();
                method(frame.host, ctx, name, &receiver, id, &args)
                    .map(|result| frame.context.dup(result.as_raw()))
            })
        })
    }
}

fn method<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    name: &str,
    node: &Value<'js>,
    id: crate::NodeId,
    args: &[Value<'js>],
) -> rquickjs::Result<Value<'js>> {
    let arg = |i| value(ctx, args, i);
    use crate::text::Edit;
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
            let stiffness = if animate { 250 } else { 0 };
            let damping = if animate { 30 } else { 0 };
            bindings::dispatch_node(
                host,
                ctx,
                name,
                id,
                &[
                    arg(0),
                    arg(1),
                    stiffness.into_js(ctx)?,
                    damping.into_js(ctx)?,
                ],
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
                    if tag(host, node) != Some(Tag::Input) {
                        set_node_text(host, raw::Context::from_ctx(ctx), id, Arc::from(text))?;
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
                set_input_last_text(host, node, edited.text);
            }
            ().into_js(ctx)
        }
    }
}

fn selection<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    node: &Value<'js>,
    id: crate::NodeId,
    command: &str,
) -> rquickjs::Result<Value<'js>> {
    use crate::tree::ops::SelectionAction;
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

pub(in crate::js::player::vm) fn number<'js>(ctx: &Ctx<'js>, id: crate::NodeId) -> Value<'js> {
    Value::new_float(ctx.clone(), id.to_raw() as f64)
}

#[expect(
    unsafe_code,
    reason = "the ID selects a live weak slot and no JS runs while updating it"
)]
pub(in crate::js::player::vm) fn update_input_baseline(
    host: &Host,
    id: crate::NodeId,
    text: String,
) {
    let index = host.dom.index.borrow();
    if let Some(mut pointer) = index.get(id) {
        // SAFETY: the ID selects a live weak slot and no JS runs while updating it.
        unsafe { pointer.as_mut() }
            .rare
            .get_or_insert_with(Default::default)
            .input_last_text = Some(text);
    }
}

#[expect(
    unsafe_code,
    reason = "allocate a fresh JS object on the live context for the copied descriptors"
)]
pub(super) fn copy_props(
    context: raw::Context<'_>,
    sources: &[qjs::JSValue],
) -> rquickjs::Result<qjs::JSValue> {
    let raw = context.cx;
    // SAFETY: allocate a fresh JS object on the live context for the copied descriptors.
    let out = context.owned(unsafe { qjs::JS_NewObject(raw) })?;
    for &source in sources {
        // SAFETY: the QuickJS frame roots every source.
        if !unsafe { qjs::JS_IsObject(source) } {
            continue;
        }

        let properties = context.properties(
            source,
            qjs::JS_GPN_STRING_MASK | qjs::JS_GPN_SYMBOL_MASK | qjs::JS_GPN_ENUM_ONLY,
        )?;
        for atom in properties.atoms() {
            let mut descriptor = std::mem::MaybeUninit::uninit();
            // SAFETY: QuickJS initializes the descriptor on success and transfers the three values.
            let result =
                unsafe { qjs::JS_GetOwnProperty(raw, descriptor.as_mut_ptr(), source, atom) };
            if result < 0 {
                return Err(rquickjs::Error::Exception);
            }
            if result == 0 {
                continue;
            }
            // SAFETY: JS_GetOwnProperty returned success.
            let descriptor = unsafe { descriptor.assume_init() };
            let mut flags = qjs::JS_PROP_HAS_CONFIGURABLE
                | qjs::JS_PROP_CONFIGURABLE
                | qjs::JS_PROP_HAS_ENUMERABLE
                | qjs::JS_PROP_ENUMERABLE
                | qjs::JS_PROP_THROW;
            if descriptor.flags & qjs::JS_PROP_GETSET as i32 != 0 {
                flags |= qjs::JS_PROP_HAS_GET | qjs::JS_PROP_HAS_SET;
            } else {
                flags |= qjs::JS_PROP_HAS_VALUE | qjs::JS_PROP_HAS_WRITABLE | qjs::JS_PROP_WRITABLE;
            }
            // SAFETY: define borrows the descriptor values. They are freed here on either result.
            let status = unsafe {
                let status = qjs::JS_DefineProperty(
                    raw,
                    out.raw(),
                    atom,
                    descriptor.value,
                    descriptor.getter,
                    descriptor.setter,
                    flags as i32,
                );
                for value in [descriptor.value, descriptor.getter, descriptor.setter] {
                    qjs::JS_FreeValue(raw, value);
                }
                status
            };
            if status < 0 {
                return Err(rquickjs::Error::Exception);
            }
        }
    }
    Ok(out.take())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_release_cannot_clear_a_reused_node_slot() {
        let old = crate::NodeId {
            index: 8,
            generation: 10,
        };
        let new = crate::NodeId {
            index: 8,
            generation: 11,
        };
        let mut index = NodeIndex::default();
        index.reserve(new).unwrap();
        let current = NonNull::dangling();
        index.slots[new.slot()] = Some(WeakNode {
            id: new,
            data: current,
        });
        index.forget(old, Some(current));
        assert_eq!(index.get(old), None);
        assert_eq!(index.get(new), Some(current));
        index.forget(new, Some(current));
        assert_eq!(index.get(new), None);
    }
}
