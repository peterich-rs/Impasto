//! Node identities are generational tree handles. QuickJS owns the JS edges.

use std::ptr;

use rquickjs::qjs;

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

struct NodeData {
    id: crate::NodeId,
    tag: Tag,
    state: qjs::JSValue,
}

#[derive(Default)]
pub(in crate::js::player::vm) struct Dom {
    class: Cell<qjs::JSClassID>,
    pub(super) subscribers: RefCell<HashMap<&'static str, Vec<(u64, Saved)>>>,
    pub(super) signals: RefCell<HashMap<String, Saved>>,
    pub(super) tokens: RefCell<style::Tokens>,
    pub(in crate::js::player::vm) dark: Cell<Option<bool>>,
    pub(in crate::js::player::vm) shaders: RefCell<HashMap<String, Saved>>,
    pub(super) lists: RefCell<HashMap<crate::tree::list::DriverId, Saved>>,
    pub(in crate::js::player::vm) scroll_controllers: RefCell<HashMap<crate::NodeId, Saved>>,
    weak_refs: RefCell<HashMap<crate::NodeId, Saved>>,
    weak_ref: RefCell<Option<Persistent<Function<'static>>>>,
    pub(super) split: RefCell<Option<Persistent<Function<'static>>>>,
    pub(super) vector_factory: RefCell<Option<Persistent<Function<'static>>>>,
    pub(super) path_constructor: RefCell<Option<Saved>>,
    pub(super) root: RefCell<Option<Saved>>,
    pub(super) overlay: RefCell<Option<Saved>>,
}

impl Dom {
    pub(in crate::js::player::vm) fn clear(&self) {
        self.root.take();
        self.overlay.take();
        self.lists.take();
        self.scroll_controllers.take();
        self.subscribers.take();
        self.signals.take();
        self.shaders.take();
        self.weak_refs.take();
        self.weak_ref.take();
        self.split.take();
        self.vector_factory.take();
        self.path_constructor.take();
    }

    pub(in crate::js::player::vm) fn forget(&self, node: crate::NodeId) {
        self.weak_refs.borrow_mut().remove(&node);
    }
}

fn pointer(value: qjs::JSValue) -> *mut NodeData {
    // SAFETY: any class opaque is inspected through a live borrowed JSValue.
    unsafe { qjs::JS_GetOpaque(value, qjs::JS_GetClassID(value)).cast() }
}

unsafe extern "C" fn finalize(rt: *mut qjs::JSRuntime, value: qjs::JSValue) {
    let data = pointer(value);
    if !data.is_null() {
        // SAFETY: only this finalizer takes ownership of the opaque returned by Box::into_raw.
        let NodeData { id, state, .. } = *unsafe { Box::from_raw(data) };
        // SAFETY: the value belongs to this runtime. Freeing it may invoke other finalizers,
        // so this runs after the NodeData is gone, with no host or tree borrows held.
        unsafe {
            qjs::JS_FreeValueRT(rt, state);
            reactive::push_node_release(rt, id.to_raw());
        }
    }
}

unsafe extern "C" fn mark(rt: *mut qjs::JSRuntime, value: qjs::JSValue, mark: qjs::JS_MarkFunc) {
    let data = pointer(value);
    if !data.is_null() {
        // SAFETY: QuickJS invokes mark for its live Node instance on the owning thread.
        unsafe { qjs::JS_MarkValue(rt, (*data).state, mark) };
    }
}

pub(super) fn install<'js>(host: &Host, ctx: &Ctx<'js>) -> rquickjs::Result<()> {
    *host.dom.tokens.borrow_mut() = style::theme_vars::tokens_of(None).unwrap_or_default();
    let prototype = Object::new(ctx.clone())?;
    for name in [
        "focus",
        "blur",
        "rect",
        "sceneRect",
        "toLocal",
        "scrollTo",
        "fling",
        "selectAll",
        "clearSelection",
        "copySelection",
        "getText",
        "setText",
        "setSelection",
        "textLength",
        "caretAt",
        "wordRange",
        "selectionRects",
        "copyTextRange",
    ] {
        let function = Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, This(node): This<Value<'js>>, args: Rest<Value<'js>>| {
                method(ctx, name, node, &args.0)
            },
        )?;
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
    *host.dom.weak_ref.borrow_mut() = Some(Persistent::save(
        ctx,
        ctx.eval::<Function, _>("node => new WeakRef(node)")?,
    ));
    Ok(())
}

fn data(host: &Host, value: &Value<'_>) -> Option<(*mut NodeData, crate::NodeId, Tag)> {
    // SAFETY: the class ID is registered in the same VM and value keeps the object alive.
    let pointer: *mut NodeData =
        unsafe { qjs::JS_GetOpaque(value.as_raw(), host.dom.class.get()).cast() };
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
    data(host, value)
        .map(|(_, id, _)| id)
        .ok_or_else(|| type_error(ctx, "expected a Node"))
}

pub(in crate::js::player::vm) fn tag(host: &Host, value: &Value<'_>) -> Option<Tag> {
    data(host, value).map(|(_, _, tag)| tag)
}

pub(in crate::js::player::vm) fn lookup<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    id: crate::NodeId,
) -> rquickjs::Result<Value<'js>> {
    let Some(weak) = host.dom.weak_refs.borrow().get(&id).cloned() else {
        return Ok(Value::new_null(ctx.clone()));
    };
    let weak = Object::from_js(ctx, weak.restore(ctx)?)?;
    let deref: Function = weak.get("deref")?;
    let node: Value = deref.call((This(weak),))?;
    Ok(if node.is_undefined() {
        Value::new_null(ctx.clone())
    } else {
        node
    })
}

pub(in crate::js::player::vm) fn weak<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    id: crate::NodeId,
) -> rquickjs::Result<Value<'js>> {
    host.dom
        .weak_refs
        .borrow()
        .get(&id)
        .cloned()
        .ok_or_else(|| type_error(ctx, "unknown node"))?
        .restore(ctx)
}

pub(in crate::js::player::vm) fn state<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    val: &Value<'js>,
) -> rquickjs::Result<Object<'js>> {
    let (data, _, _) = data(host, val).ok_or_else(|| type_error(ctx, "expected a Node"))?;
    // SAFETY: the live node owns the state on this context, and the wrapper gets its own reference.
    let value = unsafe {
        Value::from_raw(
            ctx.clone(),
            qjs::JS_DupValue(ctx.as_raw().as_ptr(), (*data).state),
        )
    };
    Object::from_js(ctx, value)
}

pub(super) fn create<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    tag: Tag,
    text: String,
) -> rquickjs::Result<Value<'js>> {
    let state = Object::new(ctx.clone())?;
    state.set("children", Object::new(ctx.clone())?)?;
    state.set("props", Object::new(ctx.clone())?)?;
    let creation = match tag {
        Tag::View | Tag::Canvas | Tag::ShaderEffect | Tag::PlatformView => Create::View,
        Tag::Stack | Tag::Overlay => Create::Stack,
        Tag::Scroll => Create::Scroll(crate::motion::ScrollAxis::Vertical),
        Tag::Text | Tag::Literal | Tag::Input => Create::Text { text },
        Tag::Image => Create::Image {
            source: String::new(),
            width: 0.0,
            height: 0.0,
            required: false,
        },
    };
    let id = crate::NodeId::from_raw(apply(host, ctx, Mutation::Create(creation))?);
    let raw = ctx.as_raw().as_ptr();
    // SAFETY: this thread owns the context. JS_SetOpaque transfers ownership to the finalizer
    // only after object creation succeeds.
    let value = unsafe {
        let data = Box::new(NodeData {
            id,
            tag,
            state: qjs::JS_DupValue(raw, state.as_raw()),
        });
        let value = qjs::JS_NewObjectClass(raw, host.dom.class.get());
        if qjs::JS_IsException(value) {
            qjs::JS_FreeValue(raw, data.state);
            drop(data);
            let _ = apply(host, ctx, Mutation::Discard(id));
            return Err(rquickjs::Error::Exception);
        }
        let data = Box::into_raw(data);
        if qjs::JS_SetOpaque(value, data.cast()) < 0 {
            let data = Box::from_raw(data);
            qjs::JS_FreeValue(raw, data.state);
            drop(data);
            qjs::JS_FreeValue(raw, value);
            let _ = apply(host, ctx, Mutation::Discard(id));
            return Err(rquickjs::Error::Allocation);
        }
        Value::from_raw(ctx.clone(), value)
    };
    let weak_ref = host
        .dom
        .weak_ref
        .borrow()
        .clone()
        .ok_or_else(|| type_error(ctx, "Node class is closed"))?;
    let weak = weak_ref.restore(ctx)?.call::<_, Value>((value.clone(),))?;
    host.dom
        .weak_refs
        .borrow_mut()
        .insert(id, Persistent::save(ctx, weak));
    if tag == Tag::Overlay && reactive::owner_handle(ctx)?.is_some() {
        let cleanup = Function::new(ctx.clone(), move |ctx: Ctx<'js>| {
            let host = host_from_ctx(&ctx)?;
            detach_overlay(&host, &ctx, id)
        })?;
        reactive::on_cleanup(ctx, &cleanup)?;
    }
    if tag == Tag::Input {
        {
            let mut tree = host.inner().tree.borrow_mut();
            tree.text_edit(id, crate::text::Edit::Load(String::new()))
                .map_err(|e| type_error(ctx, &e.to_string()))?;
            tree.set_focusable(id, true)
                .map_err(|e| type_error(ctx, &e.to_string()))?;
        }
        protocol::semantics(host, ctx, id, tag, &state.get("props")?)?;
    }
    Ok(value)
}

fn method<'js>(
    ctx: Ctx<'js>,
    name: &str,
    node: Value<'js>,
    args: &[Value<'js>],
) -> rquickjs::Result<Value<'js>> {
    let host = host_from_ctx(&ctx)?;
    host.with_current(&ctx, || {
        canvas::check_side_effect(&host, &ctx)?;
        let id = id(&host, &ctx, &node)?;
        let numeric_id = number(&ctx, id);
        let arg = |i| value(&ctx, args, i);
        use crate::text::Edit;
        match name {
            "blur" if host.inner().tree.borrow().focused() != Some(id) => ().into_js(&ctx),
            "focus" | "blur" | "rect" | "sceneRect" => dispatch(&host, &ctx, name, &[numeric_id]),
            "toLocal" => {
                let point = Object::from_js(&ctx, arg(0))?;
                let x: f32 = point.get("x")?;
                let y: f32 = point.get("y")?;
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
                let animate = Option::<bool>::from_js(&ctx, arg(2))?.unwrap_or(false);
                let stiffness = if animate { 250 } else { 0 };
                let damping = if animate { 30 } else { 0 };
                dispatch(
                    &host,
                    &ctx,
                    name,
                    &[
                        numeric_id,
                        arg(0),
                        arg(1),
                        stiffness.into_js(&ctx)?,
                        damping.into_js(&ctx)?,
                    ],
                )
            }
            "fling" => dispatch(&host, &ctx, name, &[numeric_id, arg(0), arg(1)]),
            "textLength" => host
                .inner()
                .tree
                .borrow()
                .text_len(id)
                .map_err(|error| type_error(&ctx, &error.to_string()))?
                .into_js(&ctx),
            "caretAt" => {
                let point = Object::from_js(&ctx, arg(0))?;
                let x: f32 = point.get("x")?;
                let y: f32 = point.get("y")?;
                let caret = host
                    .inner()
                    .tree
                    .borrow_mut()
                    .caret_at(id, x, y)
                    .map_err(|error| type_error(&ctx, &error.to_string()))?;
                caret.unit.into_js(&ctx)
            }
            "wordRange" => {
                let unit = u32::from_js(&ctx, arg(0))?;
                let (start, end) = host
                    .inner()
                    .tree
                    .borrow_mut()
                    .word_range(id, unit)
                    .map_err(|error| type_error(&ctx, &error.to_string()))?;
                let range = Object::new(ctx.clone())?;
                range.set("start", start)?;
                range.set("end", end)?;
                Ok(range.into_value())
            }
            "selectionRects" => dispatch(&host, &ctx, name, &[numeric_id, arg(0), arg(1)]),
            "copyTextRange" => host
                .inner()
                .tree
                .borrow()
                .text_plain_copy(id, u32::from_js(&ctx, arg(0))?, u32::from_js(&ctx, arg(1))?)
                .map_err(|error| type_error(&ctx, &error.to_string()))?
                .into_js(&ctx),
            "getText" => {
                let tree = host.inner().tree.borrow();
                tree.editor_text(id)
                    .or_else(|| paragraph_text(&tree, id))
                    .into_js(&ctx)
            }
            "selectAll" | "clearSelection" | "copySelection" => {
                selection(&host, &ctx, &node, id, name)
            }
            _ => {
                let edit = match name {
                    "setText" => {
                        let text = string(&ctx, args, 0)?;
                        if tag(&host, &node) != Some(Tag::Input) {
                            apply(&host, &ctx, Mutation::SetText { id, text })?;
                            let parent = host.inner().tree.borrow().parent(id).ok().flatten();
                            refresh_ancestor_paragraphs(&host, &ctx, parent)?;
                            return ().into_js(&ctx);
                        }
                        Edit::Replace {
                            text,
                            record_undo: false,
                        }
                    }
                    "setSelection" => Edit::SetSelection {
                        start: u32::from_js(&ctx, arg(0))?,
                        end: u32::from_js(&ctx, arg(1))?,
                    },
                    _ => return Err(type_error(&ctx, "unknown Node method")),
                };
                let edited = host
                    .inner()
                    .tree
                    .borrow_mut()
                    .text_edit(id, edit)
                    .map_err(|e| type_error(&ctx, &e.to_string()))?;
                if name == "setText" {
                    state(&host, &ctx, &node)?.set("inputLastText", edited.text)?;
                }
                ().into_js(&ctx)
            }
        }
    })
}

fn paragraph_text(tree: &crate::tree::Tree, id: crate::NodeId) -> Option<String> {
    tree.plain_text(id)
        .ok()
        .flatten()
        .map(str::to_owned)
        .or_else(|| {
            let end = tree.text_len(id).ok()?;
            tree.text_plain_copy(id, 0, end).ok()
        })
}

fn selection<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    node: &Value<'js>,
    id: crate::NodeId,
    command: &str,
) -> rquickjs::Result<Value<'js>> {
    let props: Object = state(host, ctx, node)?.get("props")?;
    let group = props
        .get::<_, Option<bool>>("selectionArea")?
        .unwrap_or(false);
    let mut visit = vec![id];
    let mut selected = Vec::new();
    let tree = &host.inner().tree;
    while let Some(id) = visit.pop() {
        let paragraph = {
            let tree = tree.borrow();
            if group && !tree.is_text(id).unwrap_or(false) {
                let mut children = Vec::new();
                let mut child = tree.first_child(id).ok().flatten();
                while let Some(id) = child {
                    children.push(id);
                    child = tree.next_sibling(id).ok().flatten();
                }
                visit.extend(children.into_iter().rev());
            }
            paragraph_text(&tree, id)
        };
        let Some(text) = paragraph else { continue };
        let mut tree = tree.borrow_mut();
        let state = tree.editor_snapshot(id);
        use crate::text::Edit;
        let result = match command {
            "selectAll" => {
                if state.is_none() {
                    tree.text_edit(id, Edit::Load(text))
                        .map_err(|e| type_error(ctx, &e.to_string()))?;
                }
                tree.text_edit(id, Edit::SelectAll)
            }
            "clearSelection" => {
                let Some((_, state)) = state else { continue };
                tree.text_edit(id, Edit::SetCaret(state.selection.extent))
            }
            _ => {
                let Some((_, state)) = state else { continue };
                let (start, end) = (
                    state.selection.base.min(state.selection.extent),
                    state.selection.base.max(state.selection.extent),
                );
                if start < end {
                    selected.push(
                        tree.text_plain_copy(id, start, end)
                            .map_err(|e| type_error(ctx, &e.to_string()))?,
                    );
                }
                continue;
            }
        };
        result.map_err(|e| type_error(ctx, &e.to_string()))?;
    }
    if command == "copySelection" {
        let text = (!selected.is_empty()).then(|| selected.join("\n"));
        host.inner().clipboard.replace(text.clone());
        text.into_js(ctx)
    } else {
        ().into_js(ctx)
    }
}

pub(super) fn strictly_equal<'js>(ctx: &Ctx<'js>, lhs: &Value<'js>, rhs: &Value<'js>) -> bool {
    // SAFETY: both values are live borrows from this context on its owning thread.
    unsafe { qjs::JS_IsStrictEqual(ctx.as_raw().as_ptr(), lhs.as_raw(), rhs.as_raw()) }
}

pub(in crate::js::player::vm) fn number<'js>(ctx: &Ctx<'js>, id: crate::NodeId) -> Value<'js> {
    Value::new_float(ctx.clone(), id.to_raw() as f64)
}

pub(in crate::js::player::vm) fn refresh_ancestor_paragraphs(
    host: &Host,
    ctx: &Ctx<'_>,
    mut node: Option<crate::NodeId>,
) -> rquickjs::Result<()> {
    while let Some(id) = node {
        let (is_text, parent) = {
            let tree = host.inner().tree.borrow();
            (
                tree.is_text(id).unwrap_or(false),
                tree.parent(id).ok().flatten(),
            )
        };
        if is_text && tag(host, &lookup(host, ctx, id)?) == Some(Tag::Text) {
            refresh_paragraph(host, ctx, id)?;
        }
        node = parent;
    }
    Ok(())
}

fn refresh_paragraph(host: &Host, ctx: &Ctx<'_>, paragraph: crate::NodeId) -> rquickjs::Result<()> {
    let mut spans = Vec::new();
    let mut boxes = Vec::new();
    let mut offset = 0u32;
    let children = {
        let tree = host.inner().tree.borrow();
        let mut children = Vec::new();
        let mut child = tree.first_child(paragraph).ok().flatten();
        while let Some(id) = child {
            children.push((id, paragraph_text(&tree, id)));
            child = tree.next_sibling(id).ok().flatten();
        }
        children
    };
    let base = paragraph_style(host, ctx, paragraph, style::TextStyle::default())?;
    let mut rich = false;
    for (id, text) in children {
        let native = lookup(host, ctx, id)?;
        let nested = tag(host, &native) == Some(Tag::Text);
        rich |= nested;
        let authored = if nested {
            paragraph_style(host, ctx, id, base)?
        } else {
            base
        };
        let decoration = authored.decoration.unwrap_or_default();
        let utf8 = if let Some(text) = text {
            text
        } else {
            use crate::text::InlineAlign;
            let props: Object = state(host, ctx, &native)?.get("props")?;
            let align = match props.get::<_, Option<String>>("inlineAlign")?.as_deref() {
                Some("middle") => InlineAlign::Middle,
                Some("top") => InlineAlign::Top,
                Some("bottom") => InlineAlign::Bottom,
                _ => InlineAlign::Baseline,
            };
            boxes.push(crate::tree::InlineAnchor {
                node: id,
                utf16_index: offset,
                align,
                alt_text: props
                    .get::<_, Option<String>>("inlineAlt")?
                    .unwrap_or_default(),
            });
            "\u{fffc}".to_owned()
        };
        offset =
            offset.saturating_add(u32::try_from(utf8.encode_utf16().count()).unwrap_or(u32::MAX));
        spans.push(crate::scene::TextSpan {
            utf8,
            color: authored
                .color
                .map_or([24, 24, 27, 255], |color| color.0.to_be_bytes()),
            gradient: None,
            weight: authored.font_weight.unwrap_or(400),
            underline: decoration.underline,
            line_through: decoration.line_through,
            family: authored.font_family.map(|family| family.name().to_string()),
        });
    }
    let mut tree = host.inner().tree.borrow_mut();
    let content = if rich {
        tree.set_text_spans(paragraph, spans)
    } else {
        let text: String = spans.iter().map(|span| span.utf8.as_str()).collect();
        tree.set_text(paragraph, text)
    };
    content
        .and_then(|()| tree.set_text_inline_boxes(paragraph, boxes))
        .map_err(|e| type_error(ctx, &e.to_string()))
}

fn paragraph_style(
    host: &Host,
    ctx: &Ctx<'_>,
    id: crate::NodeId,
    base: style::TextStyle,
) -> rquickjs::Result<style::TextStyle> {
    host.inner()
        .tree
        .borrow_mut()
        .resolve_text_style(id, base)
        .map_err(|e| type_error(ctx, &e.to_string()))
}

pub(super) fn copy_props<'js>(
    ctx: &Ctx<'js>,
    sources: &[Value<'js>],
) -> rquickjs::Result<Value<'js>> {
    let out = Object::new(ctx.clone())?;
    let raw = ctx.as_raw().as_ptr();
    for source in sources.iter().filter_map(Value::as_object) {
        let mut entries = ptr::null_mut();
        let mut length = 0;
        // SAFETY: QuickJS allocates and initializes the property table of this live object.
        let status = unsafe {
            qjs::JS_GetOwnPropertyNames(
                raw,
                &mut entries,
                &mut length,
                source.as_raw(),
                (qjs::JS_GPN_STRING_MASK | qjs::JS_GPN_SYMBOL_MASK | qjs::JS_GPN_ENUM_ONLY) as i32,
            )
        };
        if status < 0 {
            return Err(rquickjs::Error::Exception);
        }
        let status = (|| {
            for index in 0..length as usize {
                // SAFETY: the index is inside the property table allocated by QuickJS.
                let atom = unsafe { (*entries.add(index)).atom };
                let mut descriptor = std::mem::MaybeUninit::uninit();
                // SAFETY: QuickJS initializes the descriptor on success and transfers the three values.
                let result = unsafe {
                    qjs::JS_GetOwnProperty(raw, descriptor.as_mut_ptr(), source.as_raw(), atom)
                };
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
                    flags |=
                        qjs::JS_PROP_HAS_VALUE | qjs::JS_PROP_HAS_WRITABLE | qjs::JS_PROP_WRITABLE;
                }
                // SAFETY: define borrows the descriptor values. They are freed here on either result.
                let status = unsafe {
                    let status = qjs::JS_DefineProperty(
                        raw,
                        out.as_raw(),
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
            Ok(())
        })();
        // SAFETY: this frees the property table and its atoms on success or error.
        unsafe { qjs::JS_FreePropertyEnum(raw, entries, length) };
        status?;
    }
    Ok(out.into_value())
}
