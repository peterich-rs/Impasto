//! Image, semantics, and text-input / IME prop decoding.

use std::sync::Arc;

use impasto::ui::tree::NodeId;
use impasto::ui::tree::ops::{ImageUpdate, Op};

use super::super::dom::node::{self, NodeFlags, SemanticsProps, Tag};
use super::super::js::{self, FromJs};
use super::super::*;

pub(super) fn image<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    node: &Value<'js>,
    id: NodeId,
) -> js::Result<()> {
    let source = node::rare_prop(host, ctx, node, "source")?;
    let (source, intrinsic) = if let Some(obj) = source.as_object() {
        let size = obj
            .get::<_, Option<f32>>("width")?
            .zip(obj.get::<_, Option<f32>>("height")?);
        (obj.get::<_, String>("uri")?, size)
    } else {
        (
            Option::<String>::from_js(ctx, source)?.unwrap_or_default(),
            None,
        )
    };
    if intrinsic.is_some_and(|(width, height)| {
        !width.is_finite() || !height.is_finite() || width < 0.0 || height < 0.0
    }) {
        return Err(type_error(ctx, "numeric value is not usable"));
    }
    let source: Arc<str> = Arc::from(source);
    host.enqueue(Op::SetImage {
        id,
        image: Box::new(ImageUpdate {
            source: Arc::clone(&source),
            intrinsic,
            required: None,
        }),
    });
    let listen = !source.is_empty()
        && ["onLoad", "onError"]
            .into_iter()
            .any(|key| node::has_handler(host, ctx, node, key));
    if listen {
        let generation = host
            .runtime
            .allocate_timer_id()
            .ok_or_else(|| Exception::throw_range(ctx, "image observer IDs exhausted"))?;
        host.images.borrow_mut().observations.insert(
            id,
            impasto::session::ImageObservation {
                node: id,
                source,
                generation,
            },
        );
        host.wants_frame.set(true);
    } else {
        host.images.borrow_mut().observations.remove(&id);
    }
    Ok(())
}

pub(in crate::session::player::vm) fn semantics_from_node<'js>(
    host: &Host,
    ctx: &Ctx<'js>,
    node: &Value<'js>,
    id: NodeId,
    tag: Tag,
) -> js::Result<()> {
    use impasto::ui::semantics::{SemanticsHint, SemanticsRole};
    let hint = node::with_semantics(host, ctx, node, |flags: NodeFlags, s: &SemanticsProps| {
        let role = match s.role.as_deref() {
            Some("generic") => Some(SemanticsRole::Generic),
            Some("text") => Some(SemanticsRole::Text),
            Some("button") => Some(SemanticsRole::Button),
            Some("image") => Some(SemanticsRole::Image),
            Some("scroll") => Some(SemanticsRole::Scroll),
            Some("switch") => Some(SemanticsRole::Switch),
            Some("textbox") => Some(SemanticsRole::TextField),
            Some("searchbox") => Some(SemanticsRole::SearchField),
            Some("textarea") => Some(SemanticsRole::TextArea),
            Some("tablist") => Some(SemanticsRole::TabList),
            Some("tab") => Some(SemanticsRole::Tab),
            Some("tabpanel") => Some(SemanticsRole::TabPanel),
            Some("checkbox") => Some(SemanticsRole::CheckBox),
            Some("radio") => Some(SemanticsRole::Radio),
            Some("radiogroup") => Some(SemanticsRole::RadioGroup),
            Some("slider") => Some(SemanticsRole::Slider),
            Some("listbox") => Some(SemanticsRole::ListBox),
            Some("option") => Some(SemanticsRole::Option),
            Some("tree") => Some(SemanticsRole::Tree),
            Some("treeitem") => Some(SemanticsRole::TreeItem),
            Some("table") => Some(SemanticsRole::Table),
            Some("combobox") => Some(SemanticsRole::ComboBox),
            Some("menu") => Some(SemanticsRole::Menu),
            Some("menuitem") => Some(SemanticsRole::MenuItem),
            Some("separator") => Some(SemanticsRole::Separator),
            Some("dialog") => Some(SemanticsRole::Dialog),
            Some("alertdialog") => Some(SemanticsRole::AlertDialog),
            Some("alert") => Some(SemanticsRole::Alert),
            Some("status") => Some(SemanticsRole::Status),
            Some("progressbar") => Some(SemanticsRole::ProgressBar),
            Some("list") => Some(SemanticsRole::List),
            Some("listitem") => Some(SemanticsRole::ListItem),
            Some("group") => Some(SemanticsRole::Group),
            Some("spinbutton") => Some(SemanticsRole::SpinButton),
            Some("complementary") => Some(SemanticsRole::Complementary),
            Some("toolbar") => Some(SemanticsRole::Toolbar),
            Some("heading") => Some(SemanticsRole::Heading),
            Some("link") => Some(SemanticsRole::Link),
            _ if tag == Tag::Input => Some(if flags.contains(NodeFlags::MULTILINE) {
                SemanticsRole::TextArea
            } else if s.return_key_type.as_deref() == Some("search") {
                SemanticsRole::SearchField
            } else {
                SemanticsRole::TextField
            }),
            _ => None,
        };
        let read_only = s.read_only;
        let autofill = match s.autofill.as_deref() {
            Some("username") => Some("username"),
            Some("password") => Some("password"),
            Some("newUsername") => Some("newUsername"),
            Some("newPassword") => Some("newPassword"),
            Some("email" | "emailAddress") => Some("emailAddress"),
            _ => None,
        };
        let autofill = autofill.map(|hint| impasto::ui::semantics::AutofillField {
            hint,
            value: String::new(),
        });
        SemanticsHint {
            role,
            label: s.label.clone(),
            value: s.value.clone(),
            description: s.hint.clone(),
            read_only,
            editable: (tag == Tag::Input).then_some(!read_only.unwrap_or(false)),
            password: s.secure.unwrap_or(false),
            autofill,
            order: s.order,
            ..SemanticsHint::default()
        }
    })?
    .unwrap_or_default();
    node::set_flag(host, ctx, node, NodeFlags::SEMANTICS_INITIALIZED, true)?;
    host.enqueue(Op::SetSemantics {
        id,
        hint: Box::new(hint),
    });
    Ok(())
}

pub(in crate::session::player::vm) fn update_ime(host: &Host, ctx: &Ctx<'_>) -> js::Result<()> {
    use impasto::session::{ImeOptions, KeyboardType, TextInputAction};
    let focused = host.inner().tree.borrow().focused();
    let node = focused.map(|id| node::lookup(host, ctx, id)).transpose()?;
    let Some(node) = node.filter(|node| node::tag(host, ctx, node) == Some(Tag::Input)) else {
        if host.inner().ime.borrow().shown {
            crate::session::player::bridge::hide_ime(host.inner());
        }
        return Ok(());
    };
    let Some((keyboard, options, action, read_only)) =
        node::with_semantics(host, ctx, &node, |f, s| {
            let keyboard = match s.keyboard_type.as_deref() {
                Some("number" | "numeric") => KeyboardType::Number,
                Some("decimal") => KeyboardType::Decimal,
                Some("phone" | "phone-pad") => KeyboardType::Phone,
                Some("email" | "email-address") => KeyboardType::Email,
                Some("url") => KeyboardType::Url,
                Some("password") => KeyboardType::Password,
                _ => KeyboardType::Text,
            };
            let mut options = ImeOptions::for_keyboard(keyboard);
            options.multiline = f.contains(NodeFlags::MULTILINE);
            options.secure = s.secure.unwrap_or(options.secure);
            options.autocorrect &= !options.secure;
            options.spellcheck &= !options.secure;
            let action = match s.return_key_type.as_deref() {
                Some("go") => TextInputAction::Go,
                Some("next") => TextInputAction::Next,
                Some("previous") => TextInputAction::Previous,
                Some("search") => TextInputAction::Search,
                Some("send") => TextInputAction::Send,
                Some("newline") => TextInputAction::Newline,
                _ if options.multiline => TextInputAction::Newline,
                _ => TextInputAction::Done,
            };
            (keyboard, options, action, s.read_only.unwrap_or(false))
        })?
    else {
        return Ok(());
    };
    let mut ime = host.inner().ime.borrow_mut();
    ime.state.keyboard = keyboard;
    ime.state.options = options;
    ime.state.action = action;
    ime.shown = !read_only;
    ime.dirty = true;
    Ok(())
}

pub(in crate::session::player::vm) fn input_config(
    host: &Host,
    ctx: &Ctx<'_>,
    id: NodeId,
) -> js::Result<Option<(bool, bool)>> {
    let val = node::lookup(host, ctx, id)?;
    if node::tag(host, ctx, &val) != Some(Tag::Input) {
        return Ok(None);
    }
    node::with_semantics(host, ctx, &val, |f, s| {
        (
            s.read_only.unwrap_or(false),
            f.contains(NodeFlags::MULTILINE),
        )
    })
}
