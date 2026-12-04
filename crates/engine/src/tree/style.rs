//! Per-node style sources. One flush writes Taffy at most once per node.

use std::borrow::Cow;
use std::num::NonZeroUsize;
use std::rc::Rc;
use std::sync::Arc;

use crate::Error;
use crate::style::{
    Declaration, DepMask, Interaction, Key, LineHeightValue, ParsedClass, Patch, Property, Style,
    StyleError, StyleOrigin, StyleSourceId, StyleSurface, WinningDeclaration, author_key_allowed,
    flatten, merge_layers,
};

use super::NodeId;
use super::Tree;
use super::node::{Kind, LayoutFlags, PaintFlags, PaintProps, TransformGeom};

/// How a consumed window inset modifies a node's authored style.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum InsetMode {
    Padding,
    Margin,
    Translate,
}

#[derive(Clone)]
pub(super) struct NodeStyle {
    pub(super) generation: u32,
    pub(super) preset: Rc<taffy::Style>,
    component: Style,
    layout_inset: Option<([f32; 4], InsetMode)>,
    class_text: Arc<str>,
    compiled_class: Option<Arc<ParsedClass>>,
    class_list: String,
    compiled_class_list: Vec<Arc<ParsedClass>>,
    compiled_class_list_bytes: usize,
    inline: Style,
    imperative: Style,
    animation: Style,
    extra: Vec<ExtraSource>,
    /// Winning values after inheritance. Children read this, not the raw layers.
    computed: Rc<crate::style::Resolved>,
    computed_ready: bool,
    queued: bool,
    /// Text color before any style write. Reset restores it.
    initial: Presentation,
    initial_clip: bool,
    /// Layout longhands last submitted. Paint-only flushes leave Taffy alone.
    /// Class variants and tokens this node must see again when the environment changes.
    deps: DepMask,
    /// Explicit surface. Stack and scroll kinds still win unless this is list content.
    surface: StyleSurface,
    /// Last authored presentation committed to this node, used to diff declarative transitions.
    last_presentation: Option<Rc<Presentation>>,
}

#[derive(Clone)]
struct ExtraSource {
    source: StyleSourceId,
    class_text: String,
    origin: StyleOrigin,
    style: Style,
}

#[derive(Clone, PartialEq)]
struct TextPresentation {
    size: f32,
    color: [u8; 4],
    style: Arc<crate::scene::TextStyle>,
}

#[derive(Clone, PartialEq)]
struct Presentation {
    paint: PaintProps,
    transform: Option<TransformGeom>,
    text: Option<TextPresentation>,
    image: Option<crate::scene::ContentMode>,
}

#[derive(Clone)]
struct Prepared {
    resolved: Rc<crate::style::Resolved>,
    layout: Rc<taffy::Style>,
    presentation: Rc<Presentation>,
    deps: DepMask,
}

impl Prepared {
    fn with_inline_dimensions(
        mut self,
        inline: &Style,
        env: &crate::style::Environment,
    ) -> Result<Self, Error> {
        for declaration in inline.fragments().iter().flatten() {
            if let Declaration::Set(property) = declaration {
                crate::style::taffy::apply_layout(
                    Rc::make_mut(&mut self.layout),
                    property,
                    env,
                    false,
                )?;
                Rc::make_mut(&mut self.resolved)
                    .values
                    .insert(property.key(), WinningDeclaration::value(property.clone()));
                self.deps |= crate::style::dependencies(property);
            }
        }
        Ok(self)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct ClassVariant {
    class: usize,
    env_id: u64,
    states: DepMask,
    container: u8,
    group: super::NodeState,
    breakpoints: u8,
}

impl ClassVariant {
    fn new(
        class: &Arc<ParsedClass>,
        env_id: u64,
        env: &crate::style::Environment,
        state: Interaction,
    ) -> Self {
        let states = [
            (DepMask::HOVER, state.hover),
            (DepMask::FOCUS, state.focus),
            (DepMask::ACTIVE, state.active),
            (DepMask::DISABLED, state.disabled),
            (DepMask::DARK, env.dark),
            (
                DepMask::FOCUS_VISIBLE,
                state.extra.contains(super::NodeState::FOCUS_VISIBLE),
            ),
            (
                DepMask::FOCUS_WITHIN,
                state.extra.contains(super::NodeState::FOCUS_WITHIN),
            ),
            (
                DepMask::SELECTED,
                state.extra.contains(super::NodeState::SELECTED),
            ),
            (
                DepMask::CHECKED,
                state.extra.contains(super::NodeState::CHECKED),
            ),
        ]
        .into_iter()
        .fold(
            DepMask::empty(),
            |mask, (flag, enabled)| {
                if enabled { mask | flag } else { mask }
            },
        ) & class.deps;
        let mut breakpoints = 0;
        if class.deps.contains(DepMask::WINDOW) {
            for index in 0..env.breakpoints.len() {
                breakpoints |= u8::from(env.breakpoint_matches(index)) << index;
            }
        }
        Self {
            class: Arc::as_ptr(class) as usize,
            env_id,
            states,
            container: if class.deps.contains(DepMask::CONTAINER) {
                state.container_breakpoints
            } else {
                0
            },
            group: if class.deps.contains(DepMask::GROUP_STATE) {
                state.group
            } else {
                super::NodeState::empty()
            },
            breakpoints,
        }
    }
}

struct ResolvedClassStyle {
    // Keep the allocation alive while its address is used as a cache key.
    _class: Arc<ParsedClass>,
    selected: Style,
    prepared: Option<CachedClassStyle>,
}

struct SelectedSources<'a> {
    sources: Cow<'a, NodeStyle>,
    class: Style,
    deps: DepMask,
    variant: Option<ClassVariant>,
}

struct CachedClassStyle {
    preset: Rc<taffy::Style>,
    initial: Presentation,
    ancestor: Rc<crate::style::Resolved>,
    window: [u32; 4],
    prepared: Prepared,
}

pub(super) struct ResolvedClassCache(
    lru::LruCache<ClassVariant, ResolvedClassStyle, rustc_hash::FxBuildHasher>,
);

impl Default for ResolvedClassCache {
    fn default() -> Self {
        Self(lru::LruCache::with_hasher(
            NonZeroUsize::new(4096).unwrap_or(NonZeroUsize::MIN),
            rustc_hash::FxBuildHasher,
        ))
    }
}

fn style_window(env: &crate::style::Environment, deps: DepMask) -> [u32; 4] {
    if deps.contains(DepMask::WINDOW) {
        [
            env.window_width,
            env.window_height,
            env.root_rem,
            env.spacing,
        ]
        .map(f32::to_bits)
    } else {
        [0; 4]
    }
}

impl Presentation {
    fn capture(node: &super::node::Node) -> Self {
        Self {
            paint: node.paint.as_deref().cloned().unwrap_or_default(),
            transform: node.transform.as_deref().copied(),
            text: node.text().map(|text| TextPresentation {
                size: text.font_size,
                color: text.color,
                style: Arc::clone(&text.style),
            }),
            image: node.image().map(|image| image.mode),
        }
    }

    fn transform_mut(&mut self) -> &mut TransformGeom {
        self.transform.get_or_insert_with(TransformGeom::centered)
    }

    fn apply(
        &mut self,
        property: &Property,
        env: &crate::style::Environment,
        rtl: bool,
    ) -> Result<(), Error> {
        use Property as P;
        match property {
            P::BackgroundColor(color) => self.paint.fill = Some(env.resolve_color(color)?),
            P::BorderColor(color) => self.paint.borders.colors = [env.resolve_color(color)?; 4],
            P::BorderTopColor(color) => self.paint.borders.colors[0] = env.resolve_color(color)?,
            P::BorderRightColor(color) => {
                self.paint.borders.colors[1] = env.resolve_color(color)?
            }
            P::BorderBottomColor(color) => {
                self.paint.borders.colors[2] = env.resolve_color(color)?
            }
            P::BorderLeftColor(color) => self.paint.borders.colors[3] = env.resolve_color(color)?,
            P::BorderInlineStartColor(color) => {
                let side = if rtl { 1 } else { 3 };
                self.paint.borders.colors[side] = env.resolve_color(color)?;
            }
            P::BorderInlineEndColor(color) => {
                let side = if rtl { 3 } else { 1 };
                self.paint.borders.colors[side] = env.resolve_color(color)?;
            }
            P::TintColor(color) => self.paint.tint = Some(env.resolve_color(color)?),
            P::BorderWidth(length) => {
                self.paint.borders.widths = [env.resolve_points(length)?; 4];
            }
            P::BorderTopWidth(length) => {
                self.paint.borders.widths[0] = env.resolve_points(length)?;
            }
            P::BorderRightWidth(length) => {
                self.paint.borders.widths[1] = env.resolve_points(length)?;
            }
            P::BorderBottomWidth(length) => {
                self.paint.borders.widths[2] = env.resolve_points(length)?;
            }
            P::BorderLeftWidth(length) => {
                self.paint.borders.widths[3] = env.resolve_points(length)?;
            }
            P::BorderInlineStartWidth(length) => {
                let side = if rtl { 1 } else { 3 };
                self.paint.borders.widths[side] = env.resolve_points(length)?;
            }
            P::BorderInlineEndWidth(length) => {
                let side = if rtl { 3 } else { 1 };
                self.paint.borders.widths[side] = env.resolve_points(length)?;
            }
            P::OutlineColor(color) => self.paint.outline_color = env.resolve_color(color)?,
            P::OutlineWidth(length) => self.paint.outline_width = env.resolve_points(length)?,
            P::BorderRadius(length) => self.paint.corner_radius = env.resolve_points(length)?,
            P::BorderRadii(values) => self.paint.corner_radii = Some(*values),
            P::BorderCurve(value) => self.paint.corner_curve = *value,
            P::Opacity(value) => self.paint.alpha = (*value < 1.0).then(|| opacity_byte(*value)),
            P::Blur(value) => self.paint.blur = *value,
            P::Backdrop(value) => self.paint.backdrop = *value,
            P::Blend(value) => self.paint.blend = *value,
            P::Gradient(value) => self.paint.gradient = Some(value.clone()),
            P::Shadow(value) => self.paint.shadow = Some(*value),
            P::BoxShadow(value) => self.paint.box_shadows = Arc::from(value.clone()),
            P::TranslateX(length) => {
                self.transform_mut().translate_x = env.resolve_points(length)?
            }
            P::TranslateY(length) => {
                self.transform_mut().translate_y = env.resolve_points(length)?
            }
            P::Rotate(value) => self.transform_mut().rotate_rad = *value,
            P::ScaleX(value) => self.transform_mut().scale_x = *value,
            P::ScaleY(value) => self.transform_mut().scale_y = *value,
            P::TransformOriginX(length) | P::TransformOriginY(length) => {
                let (points, ratio) = origin_parts(length, env)?;
                let geom = self.transform_mut();
                let (ox, oy, rx, ry) = geom.pivot.unwrap_or((0.0, 0.0, 0.5, 0.5));
                geom.pivot = Some(if matches!(property, P::TransformOriginX(_)) {
                    (points, oy, ratio, ry)
                } else {
                    (ox, points, rx, ratio)
                });
            }
            // Resolve inherited values even on containers: invalid tokens must
            // fail before the source is accepted, not later on a text child.
            P::Color(color) => {
                let color = env.resolve_color(color)?;
                if let Some(text) = &mut self.text {
                    text.color = color;
                }
            }
            P::FontSize(length) => {
                let size = font_size(env, length)?;
                if let Some(text) = &mut self.text {
                    text.size = size;
                }
            }
            P::FontFamily(value) => {
                if let Some(text) = &mut self.text {
                    Arc::make_mut(&mut text.style).family = Some(value.clone());
                }
            }
            P::FontWeight(value) => {
                if let Some(text) = &mut self.text {
                    Arc::make_mut(&mut text.style).weight = *value;
                }
            }
            P::LineHeight(value) => {
                if let Some(text) = &mut self.text {
                    Arc::make_mut(&mut text.style).height = match value {
                        LineHeightValue::Normal => 0.0,
                        LineHeightValue::Factor(value) => *value,
                        LineHeightValue::Points(value) => {
                            if text.size > 0.0 {
                                value / text.size
                            } else {
                                0.0
                            }
                        }
                    };
                }
            }
            P::TextAlign(value) => {
                if let Some(text) = &mut self.text {
                    Arc::make_mut(&mut text.style).align = *value;
                }
            }
            P::WritingDirectionRtl(value) => {
                if let Some(text) = &mut self.text {
                    Arc::make_mut(&mut text.style).direction_rtl = *value;
                }
            }
            P::MaxLines(value) => {
                if let Some(text) = &mut self.text {
                    Arc::make_mut(&mut text.style).max_lines = Some(*value);
                }
            }
            P::Ellipsis(value) => {
                if let Some(text) = &mut self.text {
                    Arc::make_mut(&mut text.style).ellipsis =
                        (!value.is_empty()).then(|| value.clone());
                }
            }
            P::SoftWrap(value) => {
                if let Some(text) = &mut self.text {
                    Arc::make_mut(&mut text.style).soft_wrap = *value;
                }
            }
            P::TextOverflow(value) => {
                if let Some(text) = &mut self.text {
                    let style = Arc::make_mut(&mut text.style);
                    style.overflow = *value;
                    if *value == crate::scene::TextOverflow::Ellipsis && style.ellipsis.is_none() {
                        style.ellipsis = Some("…".to_owned());
                    }
                }
            }
            P::Underline(value) => {
                if let Some(text) = &mut self.text {
                    Arc::make_mut(&mut text.style).underline = *value;
                }
            }
            P::LineThrough(value) => {
                if let Some(text) = &mut self.text {
                    Arc::make_mut(&mut text.style).line_through = *value;
                }
            }
            P::ObjectFit(value) => {
                if let Some(mode) = &mut self.image {
                    *mode = *value;
                }
            }
            // Layout and box flags are committed by the other two projections.
            _ => {}
        }
        Ok(())
    }
}

fn origin_mut(sources: &mut NodeStyle, origin: StyleOrigin) -> Result<&mut Style, Error> {
    match origin {
        StyleOrigin::Component => Ok(&mut sources.component),
        StyleOrigin::Inline => Ok(&mut sources.inline),
        StyleOrigin::Imperative => Ok(&mut sources.imperative),
        StyleOrigin::Animation => Ok(&mut sources.animation),
        StyleOrigin::Classes => Err(Error::BadNumber),
    }
}

/// Declarations collected across mutations and committed as one source write.
impl Tree {
    /// Replace the imperative source. `style` is validated before the node changes.
    /// Adds physical window insets to the node's authored absolute box edges.
    pub fn set_layout_inset(
        &mut self,
        id: NodeId,
        edges: [f32; 4],
        mode: InsetMode,
    ) -> Result<(), Error> {
        if edges.iter().any(|edge| !edge.is_finite() || *edge < 0.0) {
            return Err(Error::BadNumber);
        }
        self.ensure_style(id)?;
        let slot = self.style_slot_mut(id)?;
        let inset = edges
            .iter()
            .any(|edge| *edge > 0.0)
            .then_some((edges, mode));
        if slot.layout_inset != inset {
            slot.layout_inset = inset;
            self.enqueue_style(id);
        }
        Ok(())
    }

    pub fn set_style(&mut self, id: NodeId, style: Style) -> Result<(), Error> {
        self.replace_origin(id, StyleOrigin::Imperative, style)
    }

    /// Replace the inline source. Component defaults and classes stay underneath.
    pub fn set_inline_style(&mut self, id: NodeId, style: Style) -> Result<(), Error> {
        self.replace_origin(id, StyleOrigin::Inline, style)
    }

    /// Replace the component-default source. Author class and inline win.
    pub fn set_component_style(&mut self, id: NodeId, style: Style) -> Result<(), Error> {
        self.replace_origin(id, StyleOrigin::Component, style)
    }

    /// Replace the animation source. Completion copies the end value elsewhere.
    pub fn set_animation_style(&mut self, id: NodeId, style: Style) -> Result<(), Error> {
        self.replace_origin(id, StyleOrigin::Animation, style)
    }

    /// An extra source at `origin`. Cleanup removes only this handle.
    pub fn create_style_source(
        &mut self,
        id: NodeId,
        origin: StyleOrigin,
    ) -> Result<StyleSourceId, Error> {
        self.ensure_style(id)?;
        let slot = self
            .next_style_source
            .checked_add(1)
            .ok_or(Error::BadNumber)?;
        self.next_style_source = slot;
        let source = StyleSourceId {
            slot,
            generation: id.generation,
        };
        self.style_slot_mut(id)?.extra.push(ExtraSource {
            source,
            class_text: String::new(),
            origin,
            style: Style::new(),
        });
        self.style_source_owners.insert(source, id);
        Ok(source)
    }

    /// Replace one owned source. Stale handles cannot address another node.
    pub fn replace_style_source(
        &mut self,
        source: StyleSourceId,
        style: Style,
    ) -> Result<(), Error> {
        let id = self.source_owner(source).ok_or(Error::UnknownNode)?;
        self.update_sources(id, |next| {
            let extra = next
                .extra
                .iter_mut()
                .find(|extra| extra.source == source)
                .ok_or(Error::UnknownNode)?;
            extra.style = style;
            extra.class_text.clear();
            Ok(())
        })
    }

    pub fn replace_style_source_class(
        &mut self,
        source: StyleSourceId,
        text: &str,
    ) -> Result<(), Error> {
        let id = self.source_owner(source).ok_or(Error::UnknownNode)?;
        self.update_sources(id, |next| {
            let extra = next
                .extra
                .iter_mut()
                .find(|extra| extra.source == source)
                .ok_or(Error::UnknownNode)?;
            if extra.origin != StyleOrigin::Classes {
                return Err(Error::BadNumber);
            }
            extra.class_text = text.to_owned();
            extra.style = Style::new();
            Ok(())
        })
    }

    /// Remove only the source named by this handle.
    pub fn remove_style_source(&mut self, source: StyleSourceId) -> Result<(), Error> {
        let Some(id) = self.source_owner(source) else {
            return Ok(());
        };
        let style = self.style_slot_mut(id)?;
        if let Some(index) = style.extra.iter().position(|extra| {
            extra.source == source && extra.style.is_empty() && extra.class_text.is_empty()
        }) {
            style.extra.remove(index);
            self.style_source_owners.remove(&source);
            return Ok(());
        }
        self.update_sources(id, |next| {
            next.extra.retain(|extra| extra.source != source);
            Ok(())
        })?;
        self.style_source_owners.remove(&source);
        Ok(())
    }

    fn replace_origin(
        &mut self,
        id: NodeId,
        origin: StyleOrigin,
        style: Style,
    ) -> Result<(), Error> {
        self.commit_style_snapshot(id, origin, style, true)
    }

    /// Validate one complete source write. A patch retains only current longhands.
    pub fn commit_style_snapshot(
        &mut self,
        id: NodeId,
        origin: StyleOrigin,
        style: Style,
        replace: bool,
    ) -> Result<(), Error> {
        self.update_sources(id, |next| {
            let source = origin_mut(next, origin)?;
            if replace {
                *source = style;
            } else {
                let values = flatten(&style);
                let keys = values.keys().copied().collect::<Vec<_>>();
                clear_keys(source, &keys);
                source.push_fragment(values.into_values().collect())?;
            }
            Ok(())
        })
    }

    #[cfg(feature = "js")]
    pub(crate) fn patch_inline_style(
        &mut self,
        id: NodeId,
        keys: &[Key],
        declarations: Vec<Declaration>,
    ) -> Result<(), Error> {
        if keys.contains(&Key::Display) {
            return self.update_sources(id, |next| {
                clear_keys(&mut next.inline, keys);
                next.inline.push_fragment(declarations)?;
                Ok(())
            });
        }
        self.ensure_style(id)?;
        let kind = self.node(id)?.kind;
        let sources = self.style_nodes.get(&id.index).ok_or(Error::UnknownNode)?;
        let surface = effective_surface(kind, sources.surface);
        let mut validation = sources.initial.clone();
        let mut layout = sources.preset.as_ref().clone();
        for declaration in &declarations {
            declaration.validate()?;
            if !author_key_allowed(surface, declaration) {
                return Err(StyleError::Forbidden {
                    node: Some(id.to_raw()),
                    origin: StyleOrigin::Inline.name(),
                    key: declaration.key().name(),
                }
                .into());
            }
            if let Declaration::Set(property) = declaration {
                let env = self.effective_style_env(id);
                if declaration
                    .key()
                    .impact()
                    .contains(crate::style::Impact::LAYOUT)
                {
                    crate::style::taffy::apply_layout(&mut layout, property, &env, false)?;
                }
                validation.apply(property, &env, false)?;
            }
        }
        let source = &mut self.style_slot_mut(id)?.inline;
        clear_keys(source, keys);
        source.push_fragment(declarations)?;
        self.enqueue_style(id);
        Ok(())
    }

    /// Resolve and validate the complete candidate before accepting its source.
    fn update_sources(
        &mut self,
        id: NodeId,
        write: impl FnOnce(&mut NodeStyle) -> Result<(), Error>,
    ) -> Result<(), Error> {
        self.ensure_style(id)?;
        let mut next = self.style_slot_mut(id)?.clone();
        write(&mut next)?;
        let env = self.effective_style_env(id);
        if self.defer_style_writes {
            let hidden = self.validate_deferred_sources(id, &next, &env)?;
            let changes_visibility =
                hidden != self.node(id)?.layout_flags.contains(LayoutFlags::HIDDEN);
            self.style_nodes.insert(id.index, next);
            self.enqueue_style(id);
            return if changes_visibility {
                self.flush_styles()
            } else {
                Ok(())
            };
        }
        let prepared = self.prepare_style(id, &next, &env)?;
        let can_apply = self.style_queue.is_empty() && !self.style_applying;
        let inherited = inherited_changed(&next.computed, &prepared.resolved);
        self.style_nodes.insert(id.index, next);
        if can_apply {
            self.style_applying = true;
            let result = self.apply_prepared(id, prepared, inherited);
            self.style_applying = false;
            result?;
        } else {
            self.enqueue_style(id);
        }
        self.flush_styles()
    }

    #[cfg(feature = "js")]
    pub(crate) fn has_pending_styles(&self) -> bool {
        !self.style_queue.is_empty()
    }

    #[cfg(feature = "js")]
    pub(crate) fn defer_style_writes(&mut self) {
        self.defer_style_writes = true;
    }

    /// Merge `patch` into the imperative source. A reset blocks lower sources.
    pub fn patch_style(&mut self, id: NodeId, patch: Patch) -> Result<(), Error> {
        self.commit_style_snapshot(
            id,
            StyleOrigin::Imperative,
            Style::fragment(patch.declarations().to_vec())?,
            false,
        )
    }

    /// Remove imperative keys; lower sources become visible again.
    pub fn clear_style(&mut self, id: NodeId, keys: Option<&[Key]>) -> Result<(), Error> {
        self.update_sources(id, |next| {
            match keys {
                None => next.imperative = Style::new(),
                Some(keys) => clear_keys(&mut next.imperative, keys),
            }
            Ok(())
        })
    }

    pub fn set_class(&mut self, id: NodeId, text: &str) -> Result<(), Error> {
        self.update_sources(id, |next| {
            next.class_text = Arc::from(text);
            next.compiled_class = None;
            Ok(())
        })
    }

    #[cfg(feature = "js")]
    pub(crate) fn set_compiled_class(
        &mut self,
        id: NodeId,
        class: crate::style::StaticClass,
    ) -> Result<(), Error> {
        let (text, parsed) = class.into_parts();
        self.update_sources(id, |next| {
            next.class_text = text;
            next.compiled_class = Some(parsed);
            Ok(())
        })
    }

    #[cfg(feature = "js")]
    pub(crate) fn set_compiled_class_list(
        &mut self,
        id: NodeId,
        classes: Vec<Arc<ParsedClass>>,
        bytes: usize,
    ) -> Result<(), Error> {
        self.update_sources(id, |next| {
            next.class_list.clear();
            next.compiled_class_list = classes;
            next.compiled_class_list_bytes = bytes;
            Ok(())
        })
    }

    #[cfg(feature = "js")]
    pub(crate) fn initialize_template_style(
        &mut self,
        id: NodeId,
        defaults: Option<&Style>,
        inline: Option<&Style>,
        class: Option<&crate::style::StaticClass>,
    ) -> Result<(), Error> {
        if defaults.is_none() && inline.is_none() && class.is_none() {
            return Ok(());
        }
        self.update_sources(id, |next| {
            if let Some(defaults) = defaults {
                next.component = defaults.clone();
            }
            if let Some(inline) = inline {
                next.inline = inline.clone();
            }
            if let Some(class) = class {
                let (text, parsed) = class.clone().into_parts();
                next.class_text = text;
                next.compiled_class = Some(parsed);
            }
            Ok(())
        })
    }

    /// Register a style surface. Existing author declarations are checked first.
    ///
    /// A rejected registration leaves the previous surface in place and does not
    /// write Taffy.
    pub fn set_style_surface(&mut self, id: NodeId, surface: StyleSurface) -> Result<(), Error> {
        self.ensure_style(id)?;
        let mut next = self
            .style_nodes
            .get(&id.index)
            .filter(|slot| slot.generation == id.generation)
            .cloned()
            .ok_or(Error::UnknownNode)?;
        next.surface = surface;
        let env = self.effective_style_env(id);
        let _ = self.prepare_style(id, &next, &env)?;
        if let Some(slot) = self.style_nodes.get_mut(&id.index) {
            slot.surface = surface;
        }
        Ok(())
    }

    pub fn set_class_list(&mut self, id: NodeId, text: &str) -> Result<(), Error> {
        self.update_sources(id, |next| {
            next.class_list = text.to_owned();
            next.compiled_class_list.clear();
            next.compiled_class_list_bytes = 0;
            Ok(())
        })
    }

    pub(super) fn invalidate_style_deps(&mut self, changed: DepMask) {
        if changed.is_empty() {
            return;
        }
        let pending: Vec<NodeId> = self
            .style_nodes
            .iter()
            .filter(|(_, slot)| slot.deps.intersects(changed))
            .map(|(index, slot)| NodeId {
                index: *index,
                generation: slot.generation,
            })
            .collect();
        for id in pending {
            self.enqueue_style(id);
        }
    }

    /// A finished opacity, translation, rotation, scale, radius, or color stays on the imperative source.
    pub(super) fn settle_style_motion(
        &mut self,
        id: NodeId,
        prop: crate::motion::AnimProp,
        value: f32,
        color_endpoints: Option<([f32; 4], [f32; 4])>,
    ) {
        let Some(properties) = motion_properties(prop, value, color_endpoints) else {
            return;
        };
        let mut patch = Patch::new();
        for property in properties {
            if patch.set(property).is_err() {
                return;
            }
        }
        let _ = self.patch_style(id, patch);
    }

    pub(super) fn restore_authored_motion_prop(
        &mut self,
        id: NodeId,
        prop: crate::motion::AnimProp,
    ) {
        let Some(authored) = self
            .style_nodes
            .get(&id.index)
            .filter(|slot| slot.generation == id.generation)
            .and_then(|slot| slot.last_presentation.clone())
        else {
            return;
        };
        match prop {
            crate::motion::AnimProp::Opacity => {
                let value = f32::from(authored.paint.alpha.unwrap_or(255));
                let _ = self.apply_motion(id, prop, value, None);
            }
            crate::motion::AnimProp::BorderRadius => {
                let _ = self.apply_motion(id, prop, authored.paint.corner_radius, None);
            }
            crate::motion::AnimProp::TranslateX
            | crate::motion::AnimProp::TranslateY
            | crate::motion::AnimProp::Rotate
            | crate::motion::AnimProp::Scale
            | crate::motion::AnimProp::ScaleX
            | crate::motion::AnimProp::ScaleY => {
                let geom = authored.transform.unwrap_or_else(TransformGeom::identity);
                let value = match prop {
                    crate::motion::AnimProp::TranslateX => geom.translate_x,
                    crate::motion::AnimProp::TranslateY => geom.translate_y,
                    crate::motion::AnimProp::Rotate => geom.rotate_rad,
                    crate::motion::AnimProp::Scale | crate::motion::AnimProp::ScaleX => {
                        geom.scale_x
                    }
                    crate::motion::AnimProp::ScaleY => geom.scale_y,
                    _ => return,
                };
                let _ = self.apply_motion(id, prop, value, None);
            }
            crate::motion::AnimProp::BackgroundColor => {
                if let Ok(node) = self.node_mut(id) {
                    node.write_paint(|paint| paint.fill = authored.paint.fill);
                    if !self.update_rect_slot(id) {
                        self.mark_repaint(id);
                    }
                }
            }
            crate::motion::AnimProp::BorderColor => {
                if let Ok(node) = self.node_mut(id) {
                    node.write_paint(|paint| paint.borders.colors = authored.paint.borders.colors);
                    if !self.update_rect_slot(id) {
                        self.mark_repaint(id);
                    }
                }
            }
            crate::motion::AnimProp::Color => {
                if let Some(text) = &authored.text {
                    let _ = self.set_color(id, text.color);
                }
            }
            _ => {}
        }
    }

    fn cancel_transition_motions(&mut self, id: NodeId) {
        self.motions.retain(|motion| {
            !(motion.node == id && motion.origin == super::MotionOrigin::Transition)
        });
    }

    fn has_transition_motion(&self, id: NodeId, prop: crate::motion::AnimProp) -> bool {
        self.motions.iter().any(|motion| {
            motion.node == id
                && motion.origin == super::MotionOrigin::Transition
                && motion.prop.conflicts(prop)
        })
    }

    fn cancel_transition_prop(&mut self, id: NodeId, prop: crate::motion::AnimProp) {
        self.motions.retain(|motion| {
            !(motion.node == id
                && motion.origin == super::MotionOrigin::Transition
                && motion.prop.conflicts(prop))
        });
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "drives a single transitioned scalar property with restore closure"
    )]
    fn drive_scalar_transition(
        &mut self,
        id: NodeId,
        spec: &crate::style::TransitionSpec,
        trans_prop: crate::style::TransitionProperty,
        anim_prop: crate::motion::AnimProp,
        old_v: f32,
        new_v: f32,
        live_v: f32,
        out: &mut Presentation,
        restore: fn(&mut Presentation, f32),
    ) {
        if (old_v - new_v).abs() > 1e-4 {
            if let Some(rule) = spec.rule_for(trans_prop)
                && rule.duration_ms > 0.0
                && (live_v - new_v).abs() > 1e-4
            {
                let tween = crate::motion::Tween {
                    from: live_v,
                    to: new_v,
                    duration_ms: f64::from(rule.duration_ms),
                    easing: rule.easing.into(),
                };
                self.start_motion_entry(
                    id,
                    anim_prop,
                    Box::new(tween),
                    f64::from(rule.delay_ms),
                    super::MotionOrigin::Transition,
                    None,
                );
                restore(out, live_v);
            } else {
                self.cancel_transition_prop(id, anim_prop);
            }
        } else if self.has_transition_motion(id, anim_prop) {
            restore(out, live_v);
        }
    }

    fn drive_transitions(
        &mut self,
        id: NodeId,
        prev: &Presentation,
        next: &Presentation,
        out: &mut Presentation,
        spec: &crate::style::TransitionSpec,
    ) {
        use crate::motion::AnimProp;
        use crate::style::TransitionProperty as TP;

        let Ok(live) = self.node(id).map(Presentation::capture) else {
            return;
        };

        fn restore_alpha(p: &mut Presentation, v: f32) {
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "clamped byte range 0..=255"
            )]
            let b = v.round().clamp(0.0, 255.0) as u8;
            p.paint.alpha = (b < 255).then_some(b);
        }
        fn restore_radius(p: &mut Presentation, v: f32) {
            p.paint.corner_radius = v.max(0.0);
        }
        fn restore_tx(p: &mut Presentation, v: f32) {
            p.transform_mut().translate_x = v;
        }
        fn restore_ty(p: &mut Presentation, v: f32) {
            p.transform_mut().translate_y = v;
        }
        fn restore_rotate(p: &mut Presentation, v: f32) {
            p.transform_mut().rotate_rad = v;
        }
        fn restore_sx(p: &mut Presentation, v: f32) {
            p.transform_mut().scale_x = v;
        }
        fn restore_sy(p: &mut Presentation, v: f32) {
            p.transform_mut().scale_y = v;
        }

        self.drive_scalar_transition(
            id,
            spec,
            TP::Opacity,
            AnimProp::Opacity,
            f32::from(prev.paint.alpha.unwrap_or(255)),
            f32::from(next.paint.alpha.unwrap_or(255)),
            f32::from(live.paint.alpha.unwrap_or(255)),
            out,
            restore_alpha,
        );
        self.drive_scalar_transition(
            id,
            spec,
            TP::BorderRadius,
            AnimProp::BorderRadius,
            prev.paint.corner_radius,
            next.paint.corner_radius,
            live.paint.corner_radius,
            out,
            restore_radius,
        );

        let pt = prev.transform.unwrap_or_else(TransformGeom::identity);
        let nt = next.transform.unwrap_or_else(TransformGeom::identity);
        let lt = live.transform.unwrap_or_else(TransformGeom::identity);
        self.drive_scalar_transition(
            id,
            spec,
            TP::TranslateX,
            AnimProp::TranslateX,
            pt.translate_x,
            nt.translate_x,
            lt.translate_x,
            out,
            restore_tx,
        );
        self.drive_scalar_transition(
            id,
            spec,
            TP::TranslateY,
            AnimProp::TranslateY,
            pt.translate_y,
            nt.translate_y,
            lt.translate_y,
            out,
            restore_ty,
        );
        self.drive_scalar_transition(
            id,
            spec,
            TP::Rotate,
            AnimProp::Rotate,
            pt.rotate_rad,
            nt.rotate_rad,
            lt.rotate_rad,
            out,
            restore_rotate,
        );
        self.drive_scalar_transition(
            id,
            spec,
            TP::ScaleX,
            AnimProp::ScaleX,
            pt.scale_x,
            nt.scale_x,
            lt.scale_x,
            out,
            restore_sx,
        );
        self.drive_scalar_transition(
            id,
            spec,
            TP::ScaleY,
            AnimProp::ScaleY,
            pt.scale_y,
            nt.scale_y,
            lt.scale_y,
            out,
            restore_sy,
        );

        // Color transitions
        if (prev.paint.fill != next.paint.fill)
            && (prev.paint.fill.is_some() || next.paint.fill.is_some())
        {
            let from = live.paint.fill.unwrap_or([0; 4]);
            let to = next.paint.fill.unwrap_or([0; 4]);
            if let Some(rule) = spec.rule_for(TP::BackgroundColor)
                && rule.duration_ms > 0.0
                && from != to
            {
                let _ = self.animate_color_with_origin(
                    id,
                    AnimProp::BackgroundColor,
                    from,
                    to,
                    f64::from(rule.duration_ms),
                    rule.easing.into(),
                    f64::from(rule.delay_ms),
                    super::MotionOrigin::Transition,
                );
                out.paint.fill = live.paint.fill;
            } else {
                self.cancel_transition_prop(id, AnimProp::BackgroundColor);
            }
        } else if self.has_transition_motion(id, AnimProp::BackgroundColor) {
            out.paint.fill = live.paint.fill;
        }

        if prev.paint.borders.colors != next.paint.borders.colors {
            let from = live.paint.borders.colors[0];
            let to = next.paint.borders.colors[0];
            if let Some(rule) = spec.rule_for(TP::BorderColor)
                && rule.duration_ms > 0.0
                && from != to
            {
                let _ = self.animate_color_with_origin(
                    id,
                    AnimProp::BorderColor,
                    from,
                    to,
                    f64::from(rule.duration_ms),
                    rule.easing.into(),
                    f64::from(rule.delay_ms),
                    super::MotionOrigin::Transition,
                );
                out.paint.borders.colors = live.paint.borders.colors;
            } else {
                self.cancel_transition_prop(id, AnimProp::BorderColor);
            }
        } else if self.has_transition_motion(id, AnimProp::BorderColor) {
            out.paint.borders.colors = live.paint.borders.colors;
        }

        if let (Some(pt), Some(nt), Some(lt)) = (&prev.text, &next.text, &live.text) {
            if pt.color != nt.color {
                if let Some(rule) = spec.rule_for(TP::Color)
                    && rule.duration_ms > 0.0
                    && lt.color != nt.color
                {
                    let _ = self.animate_color_with_origin(
                        id,
                        AnimProp::Color,
                        lt.color,
                        nt.color,
                        f64::from(rule.duration_ms),
                        rule.easing.into(),
                        f64::from(rule.delay_ms),
                        super::MotionOrigin::Transition,
                    );
                    if let Some(out_text) = out.text.as_mut() {
                        out_text.color = lt.color;
                    }
                } else {
                    self.cancel_transition_prop(id, AnimProp::Color);
                }
            } else if self.has_transition_motion(id, AnimProp::Color)
                && let Some(out_text) = out.text.as_mut()
            {
                out_text.color = lt.color;
            }
        }
    }

    /// Layout direction for canvas text. A flushed declaration wins. Otherwise
    /// an explicit `rtl` on this node or an ancestor wins, and the rest inherit
    /// the style environment. `None` means the node or an ancestor is gone.
    pub(super) fn layout_direction_rtl(&self, id: NodeId) -> Option<bool> {
        let mut cursor = Some(id);
        while let Some(current) = cursor {
            let node = self.get(current)?;
            if let Some(slot) = self.style_nodes.get(&current.index)
                && slot.generation == current.generation
                && slot.computed_ready
                && let Some(Property::LayoutDirection(mode)) =
                    slot.computed.property(Key::LayoutDirection)
            {
                return Some(*mode == crate::style::DirectionMode::Rtl);
            }
            if node.style.direction == taffy::style::Direction::Rtl {
                return Some(true);
            }
            if let Some((_, env)) = self.style_envs.get(&current.index) {
                return Some(env.direction == crate::style::DirectionMode::Rtl);
            }
            cursor = node.parent;
        }
        Some(self.style_env.direction == crate::style::DirectionMode::Rtl)
    }

    pub(super) fn effective_style_env_entry(
        &self,
        id: NodeId,
    ) -> (u64, Rc<crate::style::Environment>) {
        if self.style_envs.is_empty() {
            return (0, Rc::clone(&self.style_env));
        }
        let mut cursor = Some(id);
        while let Some(current) = cursor {
            if let Some((env_id, env)) = self.style_envs.get(&current.index) {
                return (*env_id, Rc::clone(env));
            }
            cursor = self.get(current).and_then(|node| node.parent);
        }
        (0, Rc::clone(&self.style_env))
    }

    pub(crate) fn effective_style_env(&self, id: NodeId) -> Rc<crate::style::Environment> {
        self.effective_style_env_entry(id).1
    }

    fn collect_env_subtree(&self, root: NodeId) -> Vec<NodeId> {
        let mut nodes = Vec::new();
        let mut stack = vec![root];
        while let Some(current) = stack.pop() {
            let Some(node) = self.get(current) else {
                continue;
            };
            if self
                .style_nodes
                .get(&current.index)
                .is_some_and(|slot| slot.generation == current.generation)
            {
                nodes.push(current);
            }
            let mut child = node.first_child;
            while let Some(next_child) = child {
                if !self.style_envs.contains_key(&next_child.index) {
                    stack.push(next_child);
                }
                child = self.get(next_child).and_then(|item| item.next);
            }
        }
        nodes
    }

    pub(super) fn enqueue_style_env_subtree(&mut self, root: NodeId) {
        let nodes = self.collect_env_subtree(root);
        for id in nodes {
            self.enqueue_style(id);
        }
    }

    /// The session environment, including current window dimensions.
    pub fn style_environment(&self) -> &crate::style::Environment {
        &self.style_env
    }

    /// Override or clear the native style environment scoped to `id`'s subtree.
    pub fn set_node_style_environment(
        &mut self,
        id: NodeId,
        env: Option<crate::style::Environment>,
    ) -> Result<(), Error> {
        self.node(id)?;
        let parent_env = self
            .node(id)?
            .parent
            .map(|parent| self.effective_style_env(parent))
            .unwrap_or_else(|| Rc::clone(&self.style_env));
        let old_env = self
            .style_envs
            .get(&id.index)
            .map(|(_, entry)| Rc::clone(entry))
            .unwrap_or_else(|| Rc::clone(&parent_env));
        let Some(mut next_env) = env else {
            if !self.style_envs.contains_key(&id.index) {
                return Ok(());
            }
            self.flush_styles()?;
            let changed = environment_delta(&old_env, &parent_env);
            let subtree = self.collect_env_subtree(id);
            let affected: Vec<NodeId> = subtree
                .into_iter()
                .filter(|node_id| {
                    self.style_nodes
                        .get(&node_id.index)
                        .is_some_and(|slot| slot.deps.intersects(changed))
                })
                .collect();
            for &node_id in &affected {
                let source = self
                    .style_nodes
                    .get(&node_id.index)
                    .ok_or(Error::UnknownNode)?
                    .clone();
                let _ = self.prepare_style(node_id, &source, &parent_env)?;
            }
            self.style_envs.remove(&id.index);
            if changed.contains(DepMask::THEME) {
                self.resolved_classes.0.clear();
            }
            for node_id in affected {
                self.enqueue_style(node_id);
            }
            return self.flush_styles();
        };
        next_env.validate()?;
        next_env.window_width = self.style_env.window_width;
        next_env.window_height = self.style_env.window_height;
        self.flush_styles()?;
        let changed = environment_delta(&old_env, &next_env);
        let subtree = self.collect_env_subtree(id);
        let affected: Vec<NodeId> = subtree
            .into_iter()
            .filter(|node_id| {
                self.style_nodes
                    .get(&node_id.index)
                    .is_some_and(|slot| slot.deps.intersects(changed))
            })
            .collect();
        for &node_id in &affected {
            let source = self
                .style_nodes
                .get(&node_id.index)
                .ok_or(Error::UnknownNode)?
                .clone();
            let _ = self.prepare_style(node_id, &source, &next_env)?;
        }
        let env_id = self.next_style_env_id;
        self.next_style_env_id = self.next_style_env_id.wrapping_add(1).max(1);
        self.style_envs
            .insert(id.index, (env_id, Rc::new(next_env)));
        if changed.contains(DepMask::THEME) {
            self.resolved_classes.0.clear();
        }
        for node_id in affected {
            self.enqueue_style(node_id);
        }
        self.flush_styles()
    }

    /// Validate every affected candidate before replacing the shared environment.
    pub fn set_style_environment(&mut self, env: crate::style::Environment) -> Result<(), Error> {
        env.validate()?;
        self.flush_styles()?;
        let changed = environment_delta(&self.style_env, &env);
        let nodes: Vec<NodeId> = self
            .style_nodes
            .iter()
            .filter(|(_, slot)| slot.deps.intersects(changed))
            .map(|(index, slot)| NodeId {
                index: *index,
                generation: slot.generation,
            })
            .filter(|id| self.style_envs.is_empty() || self.effective_style_env_entry(*id).0 == 0)
            .collect();
        for id in &nodes {
            let source = self
                .style_nodes
                .get(&id.index)
                .ok_or(Error::UnknownNode)?
                .clone();
            let _ = self.prepare_style(*id, &source, &env)?;
        }
        if changed.contains(DepMask::THEME) {
            self.resolved_classes.0.clear();
        }
        self.style_env = Rc::new(env);
        for id in nodes {
            self.enqueue_style(id);
        }
        self.flush_styles()
    }

    /// Returns the number of style resolutions since the last drain.
    #[cfg(any(test, feature = "js"))]
    pub(crate) fn take_style_resolves(&mut self) -> u32 {
        std::mem::take(&mut self.style_resolves)
    }

    /// Gestures produced while hiding a subtree. The session dispatches them
    /// after it releases the tree borrow.
    pub fn take_style_gestures(&mut self) -> Vec<super::Gesture> {
        std::mem::take(&mut self.style_gestures)
    }

    /// Resolve dirty nodes and submit Taffy when a layout value changed.
    pub fn flush_styles(&mut self) -> Result<(), Error> {
        if self.style_queue.is_empty() || self.style_applying {
            return Ok(());
        }
        self.style_applying = true;
        let result = (|| {
            let mut pending = Vec::new();
            while !self.style_queue.is_empty() {
                std::mem::swap(&mut pending, &mut self.style_queue);
                pending.sort_by_cached_key(|&id| self.depth_of(id));
                for (index, &id) in pending.iter().enumerate() {
                    if let Some(slot) = self
                        .style_nodes
                        .get_mut(&id.index)
                        .filter(|slot| slot.generation == id.generation)
                    {
                        slot.queued = false;
                    }
                    if let Err(error) = self.flush_one(id) {
                        self.style_queue.extend_from_slice(&pending[index + 1..]);
                        return Err(error);
                    }
                }
                pending.clear();
            }
            Ok(())
        })();
        self.style_applying = false;
        result
    }

    pub(super) fn drop_style(&mut self, index: u32) {
        if let Some(slot) = self.style_nodes.remove(&index) {
            for source in slot.extra {
                self.style_source_owners.remove(&source.source);
            }
            if slot.queued {
                self.style_queue.retain(|id| id.index != index);
            }
        }
        self.style_envs.remove(&index);
    }

    pub(super) fn inspect_style_origins(&self, id: NodeId, out: &mut String) {
        let Some(sources) = self
            .style_nodes
            .get(&id.index)
            .filter(|slot| slot.generation == id.generation && slot.computed_ready)
        else {
            return;
        };
        let env_rc = self.effective_style_env(id);
        let env = env_rc.as_ref();
        let interaction = self.interaction(id);
        let combined;
        let base = if let Some(parsed) = &sources.compiled_class
            && sources.class_list.is_empty()
        {
            Some(parsed.as_ref())
        } else if !sources.class_text.is_empty() || !sources.class_list.is_empty() {
            combined = crate::style::parse_class(&combined_class(
                &sources.class_text,
                &sources.class_list,
            ))
            .ok();
            combined.as_ref()
        } else {
            None
        };
        let class = ParsedClass::select_sources(
            base.into_iter()
                .chain(sources.compiled_class_list.iter().map(Arc::as_ref)),
            env,
            interaction,
            |name| self.ancestor_group(id, Some(name)),
        )
        .unwrap_or_default();
        let mut origins = std::collections::BTreeMap::new();
        for (origin, style) in [
            (StyleOrigin::Component, &sources.component),
            (StyleOrigin::Classes, &class),
            (StyleOrigin::Inline, &sources.inline),
            (StyleOrigin::Imperative, &sources.imperative),
            (StyleOrigin::Animation, &sources.animation),
        ] {
            origins.extend(flatten(style).into_keys().map(|key| (key, origin.name())));
            for extra in sources.extra.iter().filter(|extra| extra.origin == origin) {
                let selected = if extra.class_text.is_empty() {
                    Cow::Borrowed(&extra.style)
                } else {
                    Cow::Owned(
                        crate::style::parse_class(&extra.class_text)
                            .and_then(|class| class.select(env, interaction))
                            .unwrap_or_default(),
                    )
                };
                origins.extend(
                    flatten(&selected)
                        .into_keys()
                        .map(|key| (key, origin.name())),
                );
            }
        }
        super::debug::write_style_origins(out, &sources.computed, &origins);
    }

    fn select_sources<'a>(
        &mut self,
        id: NodeId,
        sources: &'a NodeStyle,
        env: &crate::style::Environment,
    ) -> Result<SelectedSources<'a>, Error> {
        let list_bytes = sources.compiled_class_list_bytes;
        if list_bytes != 0
            && !sources.class_text.is_empty()
            && sources
                .class_text
                .len()
                .saturating_add(list_bytes)
                .saturating_add(1)
                > crate::style::CLASS_BYTE_LIMIT
        {
            return Err(StyleError::ClassTooLong { node: None }.into());
        }
        let base_class = if let Some(parsed) = &sources.compiled_class
            && sources.class_list.is_empty()
        {
            Some(Arc::clone(parsed))
        } else if !sources.class_text.is_empty() || !sources.class_list.is_empty() {
            let class_text = combined_class(&sources.class_text, &sources.class_list);
            Some(self.class_cache.get(&class_text)?)
        } else {
            None
        };
        let classes = base_class.iter().chain(&sources.compiled_class_list);
        let mut deps = classes
            .clone()
            .fold(DepMask::empty(), |deps, class| deps | class.deps);
        let state = self.interaction(id);
        let (env_id, active_env) = self.effective_style_env_entry(id);
        let cacheable = std::ptr::eq(active_env.as_ref(), env)
            && base_class
                .as_ref()
                .is_none_or(|class| !class.named_groups());
        let variant = cacheable
            .then_some(())
            .and(
                base_class
                    .as_ref()
                    .filter(|_| sources.compiled_class_list.is_empty()),
            )
            .map(|class| ClassVariant::new(class, env_id, env, state));
        let class_style = if let Some(key) = variant
            && let Some(class) = base_class.as_ref()
        {
            if let Some(hit) = self.resolved_classes.0.get(&key) {
                hit.selected.clone()
            } else {
                let selected = class.select(env, state)?;
                self.resolved_classes.0.put(
                    key,
                    ResolvedClassStyle {
                        _class: Arc::clone(class),
                        selected: selected.clone(),
                        prepared: None,
                    },
                );
                selected
            }
        } else {
            ParsedClass::select_sources(classes.map(Arc::as_ref), env, state, |name| {
                self.ancestor_group(id, Some(name))
            })?
        };
        let conditional = [
            &sources.component,
            &sources.inline,
            &sources.imperative,
            &sources.animation,
        ]
        .iter()
        .any(|s| s.has_conditions())
            || sources.extra.iter().any(|s| s.style.has_conditions());
        let sources = if conditional
            || sources
                .extra
                .iter()
                .any(|extra| !extra.class_text.is_empty())
        {
            let mut owned = sources.clone();
            for style in [
                &mut owned.component,
                &mut owned.inline,
                &mut owned.imperative,
                &mut owned.animation,
            ] {
                deps |= style
                    .select_conditions(env, state, |name| self.ancestor_group(id, Some(name)))?;
            }
            for extra in &mut owned.extra {
                deps |= extra
                    .style
                    .select_conditions(env, state, |name| self.ancestor_group(id, Some(name)))?;
                if !extra.class_text.is_empty() {
                    let parsed = self.class_cache.get(&extra.class_text)?;
                    deps |= parsed.deps;
                    extra.style = ParsedClass::select_sources(
                        std::iter::once(parsed.as_ref()),
                        env,
                        state,
                        |name| self.ancestor_group(id, Some(name)),
                    )?;
                }
            }
            Cow::Owned(owned)
        } else {
            Cow::Borrowed(sources)
        };
        reject_surface(id, self.node(id)?.kind, &sources, &class_style)?;
        Ok(SelectedSources {
            sources,
            class: class_style,
            deps,
            variant: variant.filter(|_| !conditional),
        })
    }

    fn validate_deferred_sources(
        &mut self,
        id: NodeId,
        sources: &NodeStyle,
        env: &crate::style::Environment,
    ) -> Result<bool, Error> {
        let selected = self.select_sources(id, sources, env)?;
        let ancestor = self.ancestor_computed(id, env).0;
        let resolved = merge_owned(&selected.sources, &selected.class).inherit(Some(&ancestor));
        let rtl = matches!(
            resolved.property(Key::LayoutDirection),
            Some(Property::LayoutDirection(crate::style::DirectionMode::Rtl))
        );
        // Only fallible conversions need to run before the write is accepted.
        // Inherited values and layout are built with the current parent at flush.
        for (&key, winner) in &resolved.values {
            let Declaration::Set(property) = &winner.declaration else {
                continue;
            };
            property.validate()?;
            if key.impact().contains(crate::style::Impact::LAYOUT)
                && (!crate::style::dependencies(property).is_empty()
                    || matches!(
                        key,
                        Key::GridTemplateColumns
                            | Key::GridTemplateRows
                            | Key::GridAutoColumns
                            | Key::GridAutoRows
                    ))
                && authored_key_wins(key, rtl, &resolved)
            {
                crate::style::taffy::apply_layout(
                    &mut taffy::Style::default(),
                    property,
                    env,
                    rtl,
                )?;
            }
            validate_presentation(property, env)?;
        }
        Ok(matches!(
            resolved.property(Key::Display),
            Some(Property::Display(crate::style::DisplayMode::None))
        ))
    }

    fn prepare_style(
        &mut self,
        id: NodeId,
        sources: &NodeStyle,
        env: &crate::style::Environment,
    ) -> Result<Prepared, Error> {
        self.style_resolves = self.style_resolves.saturating_add(1);
        let SelectedSources {
            sources,
            class: class_style,
            mut deps,
            variant,
        } = self.select_sources(id, sources, env)?;
        let sources = sources.as_ref();
        let (ancestor, environment_root) = self.ancestor_computed(id, env);
        if environment_root {
            deps |= DepMask::THEME;
        }
        let inline_dimensions = sources
            .inline
            .fragments()
            .iter()
            .flatten()
            .all(|declaration| {
                matches!(
                    declaration,
                    Declaration::Set(Property::Width(_) | Property::Height(_))
                )
            });
        let prepared_key = variant.filter(|_| {
            sources.extra.is_empty()
                && sources.layout_inset.is_none()
                && sources.component.is_empty()
                && inline_dimensions
                && sources.imperative.is_empty()
                && sources.animation.is_empty()
        });
        if let Some(key) = prepared_key
            && let Some(hit) = self
                .resolved_classes
                .0
                .get(&key)
                .and_then(|hit| hit.prepared.as_ref())
            && hit.preset == sources.preset
            && hit.initial == sources.initial
            && hit.ancestor == ancestor
            && hit.window == style_window(env, hit.prepared.deps)
        {
            return hit
                .prepared
                .clone()
                .with_inline_dimensions(&sources.inline, env);
        }
        let resolved = if prepared_key.is_some() {
            merge_layers(&[&class_style])
        } else {
            merge_owned(sources, &class_style)
        }
        .inherit(Some(&ancestor));
        let mut layout = sources.preset.as_ref().clone();
        let rtl = matches!(
            resolved.property(Key::LayoutDirection),
            Some(Property::LayoutDirection(crate::style::DirectionMode::Rtl))
        );
        for (&key, winning) in &resolved.values {
            if key.impact().contains(crate::style::Impact::LAYOUT)
                && authored_key_wins(key, rtl, &resolved)
                && let Declaration::Set(property) = &winning.declaration
            {
                crate::style::taffy::apply_layout(&mut layout, property, env, rtl)?;
            }
        }
        if let Some(([top, right, bottom, left], mode)) = sources.layout_inset {
            if mode == InsetMode::Margin {
                for (edge, inset) in [
                    (&mut layout.margin.top, top),
                    (&mut layout.margin.right, right),
                    (&mut layout.margin.bottom, bottom),
                    (&mut layout.margin.left, left),
                ] {
                    use taffy::style::ExpandedLengthPercentageAuto as Edge;
                    if inset != 0.0 {
                        match edge.expand() {
                            Edge::Length(points) => {
                                *edge = taffy::LengthPercentageAuto::length(points + inset)
                            }
                            Edge::Auto => *edge = taffy::LengthPercentageAuto::length(inset),
                            Edge::Percent(_) => {}
                        }
                    }
                }
            } else if mode == InsetMode::Padding {
                for (edge, inset) in [
                    (&mut layout.padding.top, top),
                    (&mut layout.padding.right, right),
                    (&mut layout.padding.bottom, bottom),
                    (&mut layout.padding.left, left),
                ] {
                    if inset != 0.0
                        && let taffy::style::ExpandedLengthPercentage::Length(points) =
                            edge.expand()
                    {
                        *edge = taffy::LengthPercentage::length(points + inset);
                    }
                }
            }
        }
        let mut presentation = sources.initial.clone();
        for (&key, winning) in &resolved.values {
            if authored_key_wins(key, rtl, &resolved)
                && let Declaration::Set(property) = &winning.declaration
            {
                property.validate()?;
                deps |= crate::style::dependencies(property);
                presentation.apply(property, env, rtl)?;
            }
        }
        if let Some(([top, _, bottom, _], InsetMode::Translate)) = sources.layout_inset {
            presentation.transform_mut().translate_y += top - bottom;
        }
        let prepared = Prepared {
            resolved: Rc::new(resolved),
            layout: Rc::new(layout),
            presentation: Rc::new(presentation),
            deps,
        };
        if let Some(key) = prepared_key
            && let Some(entry) = self.resolved_classes.0.get_mut(&key)
        {
            entry.prepared = Some(CachedClassStyle {
                preset: Rc::clone(&sources.preset),
                initial: sources.initial.clone(),
                ancestor,
                window: style_window(env, deps),
                prepared: prepared.clone(),
            });
        }
        if prepared_key.is_some() {
            prepared.with_inline_dimensions(&sources.inline, env)
        } else {
            Ok(prepared)
        }
    }

    fn flush_one(&mut self, id: NodeId) -> Result<(), Error> {
        let Some(sources) = self
            .style_nodes
            .get(&id.index)
            .filter(|slot| slot.generation == id.generation)
            .cloned()
        else {
            return Ok(());
        };
        let env = self.effective_style_env(id);
        let prepared = self.prepare_style(id, &sources, &env)?;
        let inherited = inherited_changed(&sources.computed, &prepared.resolved);
        self.apply_prepared(id, prepared, inherited)
    }

    fn apply_prepared(
        &mut self,
        id: NodeId,
        prepared: Prepared,
        inherited: bool,
    ) -> Result<(), Error> {
        let current = &self.node(id)?.style;
        if !Rc::ptr_eq(&prepared.layout, current) {
            if prepared.layout != *current {
                self.write_shared_style(id, Rc::clone(&prepared.layout))?;
            } else {
                self.node_mut(id)?.style = Rc::clone(&prepared.layout);
                if let Some(taffy) = self.node(id)?.taffy {
                    self.taffy.set_style(taffy, Rc::clone(&prepared.layout))?;
                }
            }
        }
        let next_author = Rc::clone(&prepared.presentation);
        let mut presentation = prepared.presentation.as_ref().clone();
        let prev_author = self
            .style_nodes
            .get(&id.index)
            .filter(|slot| slot.generation == id.generation && slot.computed_ready)
            .and_then(|slot| slot.last_presentation.clone());
        if !self.applying_motion {
            if let (Some(prev), Some(Property::Transition(spec))) = (
                prev_author.as_deref(),
                prepared.resolved.property(Key::Transition),
            ) {
                self.drive_transitions(id, prev, &next_author, &mut presentation, spec);
            } else {
                self.cancel_transition_motions(id);
            }
        }
        self.apply_presentation(id, presentation)?;
        self.apply_box_flags(id, &prepared.resolved)?;
        let is_container = matches!(prepared.resolved.property(Key::ContainerType),Some(Property::ContainerType(kind)) if *kind != crate::style::ContainerType::Normal);
        if is_container != self.containers.contains_key(&id) {
            if is_container {
                self.containers.insert(id, None);
            } else {
                self.containers.remove(&id);
            }
            self.invalidate_container_children(id, None);
        }
        let policy = match prepared.resolved.property(Key::PointerEvents) {
            Some(Property::PointerEvents(policy)) => *policy,
            _ => super::PointerEvents::Auto,
        };
        if self.node(id)?.pointer_events != policy {
            self.node_mut(id)?.pointer_events = policy;
            self.arena.hit_dirty = true;
        }
        let previous_cursor = self.cursors.get(&id).copied();
        match prepared.resolved.property(Key::Cursor) {
            Some(Property::Cursor(cursor)) if *cursor != crate::style::CursorStyle::Auto => {
                self.cursors.insert(id, *cursor);
            }
            _ if !self.cursors.is_empty() => {
                self.cursors.remove(&id);
            }
            _ => {}
        }
        self.arena.hit_dirty |= previous_cursor != self.cursors.get(&id).copied();
        if let Some(slot) = self.style_nodes.get_mut(&id.index) {
            self.arena.hit_dirty |= (slot.deps ^ prepared.deps).contains(DepMask::HOVER);
            slot.computed = prepared.resolved;
            slot.computed_ready = true;
            slot.last_presentation = Some(next_author);
            slot.deps = prepared.deps;
        }
        if inherited {
            self.enqueue_children(id);
        }
        Ok(())
    }

    fn apply_presentation(&mut self, id: NodeId, next: Presentation) -> Result<(), Error> {
        let node = self.node(id)?;
        let old_paint = node.paint.as_deref().cloned().unwrap_or_default();
        let paint_changed = old_paint != next.paint;
        let mut picture_paint = old_paint.clone();
        picture_paint.alpha = next.paint.alpha;
        picture_paint.blur = next.paint.blur;
        picture_paint.backdrop = next.paint.backdrop;
        picture_paint.blend = next.paint.blend;
        let picture_changed = picture_paint != next.paint;
        let same_layer_effects = old_paint.blur == next.paint.blur
            && old_paint.backdrop == next.paint.backdrop
            && old_paint.blend == next.paint.blend;
        let alpha = next
            .paint
            .alpha
            .filter(|_| paint_changed && !picture_changed && same_layer_effects);
        picture_paint.fill = next.paint.fill;
        picture_paint.borders = next.paint.borders;
        picture_paint.corner_radius = next.paint.corner_radius;
        picture_paint.corner_radii = next.paint.corner_radii;
        picture_paint.corner_curve = next.paint.corner_curve;
        let uniform_borders = |b: &crate::scene::EdgeBorders| b.is_empty() || b.uniform().is_some();
        let rect_only = paint_changed
            && same_layer_effects
            && old_paint.alpha == next.paint.alpha
            && uniform_borders(&old_paint.borders)
            && uniform_borders(&next.paint.borders)
            && picture_paint == next.paint;
        let topology_changed = alpha_bucket(old_paint.alpha.unwrap_or(255))
            != alpha_bucket(next.paint.alpha.unwrap_or(255))
            || (old_paint.blur > 0.0) != (next.paint.blur > 0.0)
            || (old_paint.backdrop > 0.0) != (next.paint.backdrop > 0.0)
            || (old_paint.blend != crate::scene::BlendMode::SrcOver)
                != (next.paint.blend != crate::scene::BlendMode::SrcOver)
            || node.transform().is_identity()
                != next
                    .transform
                    .unwrap_or_else(TransformGeom::identity)
                    .is_identity();
        let clip_only = rect_only
            && old_paint.fill.is_none()
            && next.paint.fill.is_none()
            && old_paint.borders.is_empty()
            && next.paint.borders.is_empty();
        let transform_changed = node.transform.as_deref().copied() != next.transform;
        let mut measure_changed = false;
        let mut text_changed = false;
        if let (Some(text), Some(initial)) = (node.text(), next.text.as_ref()) {
            let mut metrics_style = (*text.style).clone();
            metrics_style.underline = initial.style.underline;
            metrics_style.line_through = initial.style.line_through;
            measure_changed = text.font_size != initial.size || metrics_style != *initial.style;
            text_changed =
                measure_changed || text.color != initial.color || text.style != initial.style;
        }
        let image_changed = node
            .image()
            .is_some_and(|image| Some(image.mode) != next.image);
        if !(paint_changed || transform_changed || text_changed || image_changed) {
            return Ok(());
        }
        if !same_layer_effects {
            self.stage_repaint(id, super::RepaintReason::EFFECT_LAYER);
        }
        let node = self.node_mut(id)?;
        let zero_alpha_image = node
            .image()
            .is_some()
            .then_some(next.paint.alpha == Some(0));
        if paint_changed {
            node.paint = Some(Box::new(next.paint));
        }
        if transform_changed {
            node.transform = next.transform.map(Box::new);
            node.paint_flags
                .set(PaintFlags::TRANSFORM, node.transform.is_some());
        }
        if let (Some(text), Some(initial)) = (node.text_mut(), next.text) {
            text.font_size = initial.size;
            text.color = initial.color;
            text.style = initial.style;
        }
        if let (Some(image), Some(mode)) = (node.image_mut(), next.image) {
            image.mode = mode;
        }
        if let Some(hidden) = zero_alpha_image {
            if hidden {
                self.zero_alpha_images.insert(id);
            } else {
                self.zero_alpha_images.remove(&id);
            }
        }
        if transform_changed {
            self.semantics_geometry_changed(Some(id));
        }
        if measure_changed {
            self.touch_measure(id)?;
        }
        if !topology_changed && !text_changed && !image_changed {
            let patched = if transform_changed {
                !paint_changed && self.update_transform_slot(id)
            } else {
                rect_only && self.update_rect_slot(id)
                    || clip_only && self.update_clip_radius(id)
                    || alpha.is_some_and(|alpha| self.update_opacity_slot(id, alpha))
            };
            if patched {
                return Ok(());
            }
        }
        if picture_changed || text_changed || image_changed {
            self.mark_repaint(id);
        }
        if topology_changed {
            self.repaint_ancestors(id);
        } else if transform_changed || paint_changed {
            self.paint_layer_value();
        }
        Ok(())
    }

    fn ancestor_computed(
        &self,
        id: NodeId,
        env: &crate::style::Environment,
    ) -> (Rc<crate::style::Resolved>, bool) {
        let mut current = self.node(id).ok().and_then(|node| node.parent);
        while let Some(parent) = current {
            if let Some(slot) = self.style_nodes.get(&parent.index)
                && slot.generation == parent.generation
                && slot.computed_ready
            {
                return (Rc::clone(&slot.computed), false);
            }
            current = self.node(parent).ok().and_then(|node| node.parent);
        }
        let mut resolved = crate::style::Resolved::default();
        for property in [
            Property::LayoutDirection(env.direction),
            Property::WritingDirectionRtl(env.direction == crate::style::DirectionMode::Rtl),
        ] {
            resolved
                .values
                .insert(property.key(), WinningDeclaration::value(property));
        }
        (Rc::new(resolved), true)
    }

    fn apply_box_flags(
        &mut self,
        id: NodeId,
        resolved: &crate::style::Resolved,
    ) -> Result<(), Error> {
        let hidden = resolved_hidden(resolved);
        let was_hidden = self.node(id)?.layout_flags.contains(LayoutFlags::HIDDEN);
        if hidden != was_hidden {
            self.node_mut(id)?
                .layout_flags
                .set(LayoutFlags::HIDDEN, hidden);
            self.mark_semantics_chain(id);
            self.repaint_ancestors(id);
            if hidden {
                let notices = self.conceal(id);
                self.style_gestures.extend(notices);
            }
        }
        let z = match resolved.property(Key::ZIndex) {
            Some(Property::ZIndex(z)) => *z,
            _ => 0,
        };
        if self.node(id)?.z_index != z {
            self.node_mut(id)?.z_index = z;
            self.repaint_ancestors(id);
        }
        let initial_clip = self
            .style_nodes
            .get(&id.index)
            .is_some_and(|slot| slot.initial_clip);
        let mut clip = initial_clip;
        for key in [Key::Overflow, Key::OverflowX, Key::OverflowY] {
            if let Some(property) = resolved.property(key) {
                let mode = match property {
                    Property::Overflow(mode)
                    | Property::OverflowX(mode)
                    | Property::OverflowY(mode) => mode,
                    _ => continue,
                };
                clip = *mode != crate::style::OverflowMode::Visible;
                if clip {
                    break;
                }
            }
        }
        if !self.node(id)?.is_scroll()
            && self.node(id)?.paint_flags.contains(PaintFlags::CLIP) != clip
        {
            self.node_mut(id)?.paint_flags.set(PaintFlags::CLIP, clip);
            self.repaint_ancestors(id);
        }
        Ok(())
    }

    fn source_owner(&self, source: StyleSourceId) -> Option<NodeId> {
        self.style_source_owners
            .get(&source)
            .copied()
            .filter(|id| self.node(*id).is_ok())
    }

    pub fn node_state(&self, id: NodeId) -> Result<super::NodeState, Error> {
        Ok(self.node(id)?.state)
    }

    pub(super) fn has_pointer_style(&self, id: NodeId, deps: DepMask) -> bool {
        self.style_nodes
            .get(&id.index)
            .is_some_and(|slot| slot.deps.intersects(deps))
            || self.groups.contains_key(&id)
    }

    pub(super) fn set_state_bit(
        &mut self,
        id: NodeId,
        bit: super::NodeState,
        value: bool,
        deps: DepMask,
    ) {
        if let Ok(node) = self.node_mut(id)
            && node.state.contains(bit) != value
        {
            node.state.set(bit, value);
            if self
                .style_nodes
                .get(&id.index)
                .is_some_and(|slot| slot.deps.intersects(deps))
            {
                self.enqueue_style(id);
            }
            if let Some(group) = self.groups.get(&id).cloned() {
                self.invalidate_group_children(id, Some(&group));
            }
        }
    }

    fn container_breakpoints(&self, id: NodeId) -> u8 {
        if self.containers.is_empty() {
            return 0;
        }
        let mut parent = self.get(id).and_then(|n| n.parent);
        while let Some(node) = parent {
            if let Some(width) = self.containers.get(&node) {
                return width.map_or(0, |width| {
                    breakpoint_mask(&self.effective_style_env(id).breakpoints, width)
                });
            }
            parent = self.get(node).and_then(|n| n.parent);
        }
        0
    }

    pub(super) fn commit_container_sizes(&mut self) -> bool {
        let changes: Vec<_> = self
            .containers
            .iter()
            .filter_map(|(&id, &old)| {
                let width = self.get(id)?.content_w;
                (Some(width) != old).then_some((id, old, width))
            })
            .collect();
        for (id, old, width) in changes {
            self.containers.insert(id, Some(width));
            if self.style_envs.is_empty()
                && let Some(old) = old
                && breakpoint_mask(&self.style_env.breakpoints, old)
                    == breakpoint_mask(&self.style_env.breakpoints, width)
            {
                continue;
            }
            self.invalidate_container_children(id, old.map(|old| (old, width)));
        }
        !self.style_queue.is_empty()
    }

    fn invalidate_container_children(&mut self, parent: NodeId, widths: Option<(f32, f32)>) {
        let mut child = self.get(parent).and_then(|n| n.first_child);
        while let Some(id) = child {
            child = self.get(id).and_then(|n| n.next);
            if self
                .style_nodes
                .get(&id.index)
                .is_some_and(|s| s.deps.contains(DepMask::CONTAINER))
                && widths.is_none_or(|(old, width)| {
                    let env = self.effective_style_env(id);
                    breakpoint_mask(&env.breakpoints, old)
                        != breakpoint_mask(&env.breakpoints, width)
                })
            {
                self.enqueue_style(id);
            }
            if !self.containers.contains_key(&id) {
                self.invalidate_container_children(id, widths);
            }
        }
    }

    fn ancestor_group(&self, id: NodeId, name: Option<&str>) -> super::NodeState {
        if !self.groups.is_empty() {
            let mut parent = self.get(id).and_then(|node| node.parent);
            while let Some(id) = parent {
                if self
                    .groups
                    .get(&id)
                    .is_some_and(|group| name.is_none_or(|name| name == group.as_ref()))
                {
                    return self.node_state(id).unwrap_or_default();
                }
                parent = self.get(id).and_then(|node| node.parent);
            }
        }
        super::NodeState::empty()
    }

    pub fn set_component_state(
        &mut self,
        id: NodeId,
        state: super::NodeState,
    ) -> Result<(), Error> {
        use super::NodeState as S;
        let node = self.node_mut(id)?;
        if !state.is_empty() || node.behavior.is_some() {
            node.behavior_mut().component_state = state;
        }
        let mut effective = state;
        if let Some(hint) = node.semantics() {
            if hint.disabled == Some(true) {
                effective.insert(S::DISABLED);
            }
            if hint.checked == Some(true) {
                effective.insert(S::CHECKED);
            }
        }
        for (bit, dep) in [
            (S::DISABLED, DepMask::DISABLED),
            (S::CHECKED, DepMask::CHECKED),
            (S::SELECTED, DepMask::SELECTED),
            (S::EXPANDED, DepMask::empty()),
            (S::INVALID, DepMask::empty()),
        ] {
            self.set_state_bit(id, bit, effective.contains(bit), dep);
        }
        self.mark_semantics_text(id);
        Ok(())
    }

    pub fn set_group(&mut self, id: NodeId, group: Option<Arc<str>>) -> Result<(), Error> {
        self.node(id)?;
        if self.groups.get(&id) != group.as_ref() {
            if let Some(name) = group {
                self.groups.insert(id, name);
            } else {
                self.groups.remove(&id);
            }
            self.invalidate_group_children(id, None);
        }
        Ok(())
    }

    pub(super) fn refresh_ancestor_style_deps(&mut self, id: NodeId) {
        if !self.containers.is_empty() {
            if self
                .style_nodes
                .get(&id.index)
                .is_some_and(|s| s.deps.contains(DepMask::CONTAINER))
            {
                self.enqueue_style(id);
            }
            if !self.containers.contains_key(&id) {
                self.invalidate_container_children(id, None);
            }
        }
        if self.groups.is_empty() {
            return;
        }
        if self
            .style_nodes
            .get(&id.index)
            .is_some_and(|slot| slot.deps.contains(DepMask::GROUP_STATE))
        {
            self.enqueue_style(id);
        }
        self.invalidate_group_children(id, None);
    }

    pub(super) fn invalidate_group_children(&mut self, parent: NodeId, group: Option<&str>) {
        let mut child = self.get(parent).and_then(|node| node.first_child);
        while let Some(id) = child {
            child = self.get(id).and_then(|node| node.next);
            if self
                .style_nodes
                .get(&id.index)
                .is_some_and(|slot| slot.deps.contains(DepMask::GROUP_STATE))
            {
                self.enqueue_style(id);
            }
            if group.is_none() || self.groups.get(&id).map(Arc::as_ref) != group {
                self.invalidate_group_children(id, group);
            }
        }
    }

    fn interaction(&self, id: NodeId) -> Interaction {
        let state = self.node_state(id).unwrap_or_default();
        Interaction {
            hover: state.contains(super::NodeState::HOVERED),
            active: state.contains(super::NodeState::ACTIVE),
            focus: state.contains(super::NodeState::FOCUSED),
            disabled: state.contains(super::NodeState::DISABLED),
            container_breakpoints: self.container_breakpoints(id),
            extra: state,
            group: self.ancestor_group(id, None),
        }
    }

    fn ensure_style(&mut self, id: NodeId) -> Result<(), Error> {
        let generation = id.generation;
        let _ = self.node(id)?;
        let known = self
            .style_nodes
            .get(&id.index)
            .is_some_and(|slot| slot.generation == generation);
        if known {
            return Ok(());
        }
        let preset = Rc::clone(&self.node(id)?.style);
        let initial = Presentation::capture(self.node(id)?);
        self.style_nodes.insert(
            id.index,
            NodeStyle {
                generation,
                preset,
                component: Style::new(),
                layout_inset: None,
                class_text: Arc::default(),
                compiled_class: None,
                class_list: String::new(),
                compiled_class_list: Vec::new(),
                compiled_class_list_bytes: 0,
                inline: Style::new(),
                imperative: Style::new(),
                animation: Style::new(),
                extra: Vec::new(),
                computed: Rc::default(),
                computed_ready: false,
                queued: false,
                initial,
                initial_clip: self.node(id)?.paint_flags.contains(PaintFlags::CLIP),
                deps: DepMask::empty(),
                surface: StyleSurface::General,
                last_presentation: None,
            },
        );
        Ok(())
    }

    fn style_slot_mut(&mut self, id: NodeId) -> Result<&mut NodeStyle, Error> {
        self.style_nodes
            .get_mut(&id.index)
            .filter(|slot| slot.generation == id.generation)
            .ok_or(Error::UnknownNode)
    }

    fn enqueue_style(&mut self, id: NodeId) {
        if let Some(slot) = self
            .style_nodes
            .get_mut(&id.index)
            .filter(|slot| slot.generation == id.generation)
            && !std::mem::replace(&mut slot.queued, true)
        {
            self.style_queue.push(id);
        }
    }

    fn enqueue_children(&mut self, id: NodeId) {
        let mut child = self.get(id).and_then(|node| node.first_child);
        while let Some(current) = child {
            let next = self.get(current).and_then(|node| node.next);
            if self.ensure_style(current).is_ok() {
                self.enqueue_style(current);
            }
            child = next;
        }
    }

    fn depth_of(&self, id: NodeId) -> u32 {
        let mut depth = 0u32;
        let mut current = Some(id);
        while let Some(node_id) = current {
            depth = depth.saturating_add(1);
            current = self.node(node_id).ok().and_then(|node| node.parent);
        }
        depth
    }
}

fn resolved_hidden(resolved: &crate::style::Resolved) -> bool {
    matches!(
        resolved.property(Key::Display),
        Some(Property::Display(crate::style::DisplayMode::None))
    )
}

fn source_layers<'a>(
    sources: &'a NodeStyle,
    class_style: &'a Style,
) -> [(StyleOrigin, &'a Style); 5] {
    [
        (StyleOrigin::Component, &sources.component),
        (StyleOrigin::Classes, class_style),
        (StyleOrigin::Inline, &sources.inline),
        (StyleOrigin::Imperative, &sources.imperative),
        (StyleOrigin::Animation, &sources.animation),
    ]
}

fn merge_owned(sources: &NodeStyle, class_style: &Style) -> crate::style::Resolved {
    let origins = source_layers(sources, class_style);
    if sources.extra.is_empty() {
        return merge_layers(&origins.map(|(_, layer)| layer));
    }
    let mut layers = Vec::with_capacity(origins.len() + sources.extra.len());
    for (origin, layer) in origins {
        layers.push(layer);
        // Extra sources are inserted in source order and never reordered.
        layers.extend(
            sources
                .extra
                .iter()
                .filter_map(|extra| (extra.origin == origin).then_some(&extra.style)),
        );
    }
    merge_layers(&layers)
}

fn motion_properties(
    prop: crate::motion::AnimProp,
    value: f32,
    color_endpoints: Option<([f32; 4], [f32; 4])>,
) -> Option<Vec<Property>> {
    if !value.is_finite() {
        return None;
    }
    let color_bytes = || {
        let (from, to) = color_endpoints?;
        let t = value.clamp(0.0, 1.0);
        Some(crate::scene::linear_color_bytes([
            from[0] + (to[0] - from[0]) * t,
            from[1] + (to[1] - from[1]) * t,
            from[2] + (to[2] - from[2]) * t,
            from[3] + (to[3] - from[3]) * t,
        ]))
    };
    match prop {
        crate::motion::AnimProp::Opacity => {
            Some(vec![Property::Opacity((value / 255.0).clamp(0.0, 1.0))])
        }
        crate::motion::AnimProp::TranslateX => Some(vec![Property::TranslateX(
            crate::style::Length::points(value),
        )]),
        crate::motion::AnimProp::TranslateY => Some(vec![Property::TranslateY(
            crate::style::Length::points(value),
        )]),
        crate::motion::AnimProp::Rotate => Some(vec![Property::Rotate(value)]),
        crate::motion::AnimProp::Scale => {
            Some(vec![Property::ScaleX(value), Property::ScaleY(value)])
        }
        crate::motion::AnimProp::ScaleX => Some(vec![Property::ScaleX(value)]),
        crate::motion::AnimProp::ScaleY => Some(vec![Property::ScaleY(value)]),
        crate::motion::AnimProp::BorderRadius => Some(vec![Property::BorderRadius(
            crate::style::Length::points(value.max(0.0)),
        )]),
        crate::motion::AnimProp::BackgroundColor => Some(vec![Property::BackgroundColor(
            crate::style::PaintColor::rgba(color_bytes()?),
        )]),
        crate::motion::AnimProp::BorderColor => {
            let rgba = crate::style::PaintColor::rgba(color_bytes()?);
            Some(vec![
                Property::BorderTopColor(rgba.clone()),
                Property::BorderRightColor(rgba.clone()),
                Property::BorderBottomColor(rgba.clone()),
                Property::BorderLeftColor(rgba),
            ])
        }
        crate::motion::AnimProp::Color => Some(vec![Property::Color(
            crate::style::PaintColor::rgba(color_bytes()?),
        )]),
        _ => None,
    }
}

fn breakpoint_mask(breakpoints: &[f32; 5], width: f32) -> u8 {
    breakpoints[..3]
        .iter()
        .enumerate()
        .fold(0, |bits, (index, threshold)| {
            bits | (u8::from(width >= *threshold) << index)
        })
}

fn environment_delta(
    previous: &crate::style::Environment,
    next: &crate::style::Environment,
) -> DepMask {
    let mut changed = DepMask::empty();
    if previous.window_width != next.window_width
        || previous.window_height != next.window_height
        || previous.breakpoints != next.breakpoints
        || previous.spacing != next.spacing
        || previous.root_rem != next.root_rem
    {
        changed |= DepMask::WINDOW;
    }
    if previous.breakpoints != next.breakpoints {
        changed |= DepMask::CONTAINER;
    }
    if previous.dark != next.dark {
        changed |= DepMask::DARK;
    }
    if !previous.same_theme(next) {
        changed |= DepMask::THEME;
    }
    changed
}

fn inherited_changed(before: &crate::style::Resolved, after: &crate::style::Resolved) -> bool {
    const KEYS: [Key; 8] = [
        Key::Color,
        Key::FontFamily,
        Key::FontSize,
        Key::FontWeight,
        Key::LineHeight,
        Key::TextAlign,
        Key::WritingDirection,
        Key::LayoutDirection,
    ];
    KEYS.iter()
        .any(|key| before.property(*key) != after.property(*key))
}

fn effective_surface(kind: Kind, stored: StyleSurface) -> StyleSurface {
    if stored == StyleSurface::ListContent {
        return StyleSurface::ListContent;
    }
    match kind {
        Kind::Stack => StyleSurface::Stack,
        Kind::Scroll => StyleSurface::ScrollViewport,
        Kind::View | Kind::Text | Kind::Image => StyleSurface::General,
    }
}

fn reject_style(
    style: &Style,
    origin: StyleOrigin,
    surface: StyleSurface,
    raw: u64,
) -> Result<(), Error> {
    if surface == StyleSurface::General || origin == StyleOrigin::Component {
        return Ok(());
    }
    for declaration in flatten(style).into_values() {
        if author_key_allowed(surface, &declaration) {
            continue;
        }
        return Err(StyleError::Forbidden {
            node: Some(raw),
            origin: origin.name(),
            key: declaration.key().name(),
        }
        .into());
    }
    Ok(())
}

fn reject_surface(
    id: NodeId,
    kind: Kind,
    sources: &NodeStyle,
    class_style: &Style,
) -> Result<(), Error> {
    let surface = effective_surface(kind, sources.surface);
    let raw = id.to_raw();
    reject_style(class_style, StyleOrigin::Classes, surface, raw)?;
    reject_style(&sources.inline, StyleOrigin::Inline, surface, raw)?;
    reject_style(&sources.imperative, StyleOrigin::Imperative, surface, raw)?;
    reject_style(&sources.animation, StyleOrigin::Animation, surface, raw)?;
    for extra in &sources.extra {
        reject_style(&extra.style, extra.origin, surface, raw)?;
    }
    Ok(())
}

fn combined_class<'a>(class_text: &'a str, class_list: &'a str) -> Cow<'a, str> {
    if class_list.is_empty() {
        return Cow::Borrowed(class_text);
    }
    if class_text.is_empty() {
        return Cow::Borrowed(class_list);
    }
    let mut combined = String::with_capacity(class_text.len() + class_list.len() + 1);
    combined.push_str(class_text);
    combined.push(' ');
    combined.push_str(class_list);
    Cow::Owned(combined)
}

fn validate_presentation(
    property: &Property,
    env: &crate::style::Environment,
) -> Result<(), Error> {
    use Property as P;
    match property {
        P::BackgroundColor(color)
        | P::BorderColor(color)
        | P::BorderTopColor(color)
        | P::BorderRightColor(color)
        | P::BorderBottomColor(color)
        | P::BorderLeftColor(color)
        | P::BorderInlineStartColor(color)
        | P::BorderInlineEndColor(color)
        | P::TintColor(color)
        | P::OutlineColor(color)
        | P::Color(color) => {
            env.resolve_color(color)?;
        }
        P::BorderWidth(length)
        | P::BorderTopWidth(length)
        | P::BorderRightWidth(length)
        | P::BorderBottomWidth(length)
        | P::BorderLeftWidth(length)
        | P::BorderInlineStartWidth(length)
        | P::BorderInlineEndWidth(length)
        | P::OutlineWidth(length)
        | P::BorderRadius(length)
        | P::TranslateX(length)
        | P::TranslateY(length) => {
            env.resolve_points(length)?;
        }
        P::TransformOriginX(length) | P::TransformOriginY(length) => {
            origin_parts(length, env)?;
        }
        P::FontSize(length) => {
            font_size(env, length)?;
        }
        _ => {}
    }
    Ok(())
}

fn font_size(
    env: &crate::style::Environment,
    length: &crate::style::AbsoluteLength,
) -> Result<f32, Error> {
    let size = env.resolve_font_size(length)?;
    if !size.is_finite() || size < 0.0 {
        return Err(Error::BadNumber);
    }
    Ok(size)
}

fn origin_parts(
    length: &crate::style::Length,
    env: &crate::style::Environment,
) -> Result<(f32, f32), Error> {
    if let crate::style::Length::Fraction(value) = length {
        return Ok((0.0, *value));
    }
    Ok((env.resolve_points(length)?, 0.0))
}

fn clear_keys(style: &mut Style, keys: &[Key]) {
    let kept = style
        .fragments()
        .iter()
        .map(|fragment| {
            fragment
                .iter()
                .filter(|declaration| !keys.contains(&declaration.key()))
                .cloned()
                .collect::<Vec<_>>()
        })
        .filter(|fragment| !fragment.is_empty())
        .collect::<Vec<_>>();
    style.clear_base();
    for fragment in kept {
        let _ = style.push_fragment(fragment);
    }
}

fn authored_key_wins(key: Key, rtl: bool, resolved: &crate::style::Resolved) -> bool {
    let set = |key| resolved.property(key).is_some();
    !match key {
        Key::PaddingInlineStart | Key::PaddingInlineEnd => {
            set(Key::PaddingLeft) || set(Key::PaddingRight)
        }
        Key::MarginInlineStart | Key::MarginInlineEnd => {
            set(Key::MarginLeft) || set(Key::MarginRight)
        }
        Key::InsetInlineStart | Key::InsetInlineEnd => set(Key::Left) || set(Key::Right),
        Key::BorderInlineStartWidth
        | Key::BorderInlineEndWidth
        | Key::BorderInlineStartColor
        | Key::BorderInlineEndColor => {
            let physical = match (key, rtl) {
                (Key::BorderInlineStartWidth, false) | (Key::BorderInlineEndWidth, true) => {
                    Key::BorderLeftWidth
                }
                (Key::BorderInlineEndWidth, false) | (Key::BorderInlineStartWidth, true) => {
                    Key::BorderRightWidth
                }
                (Key::BorderInlineStartColor, false) | (Key::BorderInlineEndColor, true) => {
                    Key::BorderLeftColor
                }
                _ => Key::BorderRightColor,
            };
            resolved
                .values
                .get(&physical)
                .zip(resolved.values.get(&key))
                .is_some_and(|(physical, logical)| physical.priority() > logical.priority())
        }
        _ => false,
    }
}

fn opacity_byte(value: f32) -> u8 {
    let scaled = (value.clamp(0.0, 1.0) * 255.0).round();
    if scaled <= 0.0 {
        0
    } else if scaled >= 255.0 {
        255
    } else {
        #[allow(
            clippy::cast_possible_truncation,
            reason = "scaled is inside 1..=254 after the range checks"
        )]
        {
            scaled as u8
        }
    }
}

fn alpha_bucket(alpha: u8) -> u8 {
    if alpha == 0 {
        0
    } else if alpha == 255 {
        2
    } else {
        1
    }
}

#[cfg(test)]
mod tests {
    use super::super::Tree;
    use crate::style::{Declaration, DisplayMode, Key, PaintColor, Property, Style};
    use crate::{Error, text::MonoShaper};

    fn color_style(color: [u8; 4]) -> Style {
        Style::fragment(vec![Declaration::set(Property::Color(PaintColor::rgba(
            color,
        )))])
        .expect("color")
    }

    #[test]
    fn repeated_patches_do_not_retain_obsolete_declarations() -> Result<(), Error> {
        let mut tree = Tree::new(MonoShaper::default());
        let view = tree.view()?;
        for width in 0_u16..1000 {
            let mut patch = crate::style::Patch::new();
            patch.set(Property::Width(crate::style::SizeValue::Length(
                crate::style::Length::points(f32::from(width)),
            )))?;
            tree.patch_style(view, patch)?;
        }
        let source = &tree.style_nodes[&view.index].imperative;
        assert_eq!(source.fragments().iter().map(Vec::len).sum::<usize>(), 1);
        tree.layout()?;
        assert_eq!(tree.rect(view)?.w, 999.0);
        Ok(())
    }

    #[test]
    fn a_new_view_shrinks_nothing_and_has_no_parent_max() -> Result<(), Error> {
        let mut tree = Tree::new(MonoShaper::default());
        let view = tree.view()?;
        let style = &tree.node(view)?.style;
        assert_eq!(style.flex_shrink, 0.0);
        assert_eq!(style.flex_grow, 0.0);
        assert_eq!(style.min_size.width, taffy::prelude::length(0.0));
        assert_ne!(style.max_size.width, taffy::prelude::percent(1.0));
        Ok(())
    }

    #[test]
    fn background_color_does_not_ask_for_layout() -> Result<(), Error> {
        let mut tree = Tree::new(MonoShaper::default());
        let view = tree.view()?;
        tree.layout()?;
        tree.set_style(
            view,
            Style::fragment(vec![Declaration::set(Property::BackgroundColor(
                PaintColor::rgba([1, 2, 3, 255]),
            ))])?,
        )?;
        assert!(!tree.needs_layout());
        assert_eq!(tree.node(view)?.fill(), Some([1, 2, 3, 255]));
        Ok(())
    }

    #[test]
    fn text_inherits_through_a_parent_that_only_forwards_color() -> Result<(), Error> {
        let mut tree = Tree::new(MonoShaper::default());
        let root = tree.view()?;
        let middle = tree.view()?;
        let text = tree.text("Hi", 16.0, [0, 0, 0, 255])?;
        tree.add_child(root, middle)?;
        tree.add_child(middle, text)?;
        tree.set_style(root, color_style([9, 8, 7, 255]))?;
        tree.layout()?;
        let painted = tree.record()?;
        let found = painted.commands.iter().find_map(|command| match command {
            crate::scene::Command::Text { color, .. } => Some(*color),
            _ => None,
        });
        assert_eq!(found, Some([9, 8, 7, 255]));
        Ok(())
    }

    #[test]
    fn reset_blocks_inherited_color() -> Result<(), Error> {
        let mut tree = Tree::new(MonoShaper::default());
        let root = tree.view()?;
        let text = tree.text("Hi", 16.0, [4, 5, 6, 255])?;
        tree.add_child(root, text)?;
        tree.set_style(root, color_style([9, 8, 7, 255]))?;
        tree.set_inline_style(text, Style::fragment(vec![Declaration::reset(Key::Color)])?)?;
        tree.layout()?;
        let painted = tree.record()?;
        let found = painted.commands.iter().find_map(|command| match command {
            crate::scene::Command::Text { color, .. } => Some(*color),
            _ => None,
        });
        assert_eq!(found, Some([4, 5, 6, 255]));
        Ok(())
    }

    #[test]
    fn dark_variant_restyles_only_after_the_environment_changes() -> Result<(), Error> {
        let mut tree = Tree::new(MonoShaper::default());
        let view = tree.view()?;
        tree.set_class(view, "dark:hidden")?;
        tree.layout()?;
        assert!(
            !tree
                .node(view)?
                .layout_flags
                .contains(super::super::node::LayoutFlags::HIDDEN)
        );
        tree.set_style_environment(crate::style::Environment::dark())?;
        tree.flush_styles()?;
        tree.layout()?;
        assert!(
            tree.node(view)?
                .layout_flags
                .contains(super::super::node::LayoutFlags::HIDDEN)
        );
        Ok(())
    }

    #[test]
    fn deferred_sources_validate_synchronously_and_resolve_once() -> Result<(), Error> {
        use super::super::node::LayoutFlags;
        use crate::style::{Length, SizeValue};

        let mut tree = Tree::new(MonoShaper::default());
        let view = tree.view()?;
        let before = tree.style_resolves;
        tree.defer_style_writes = true;
        let width = |points| {
            Style::fragment(vec![Declaration::set(Property::Width(SizeValue::Length(
                Length::points(points),
            )))])
        };
        tree.set_style(view, width(20.0)?)?;
        tree.set_style(view, width(30.0)?)?;
        let invalid = Style::fragment(vec![Declaration::set(Property::Width(SizeValue::Length(
            Length::token("test-missing-token"),
        )))])?;
        assert!(tree.set_style(view, invalid).is_err());
        assert_eq!(tree.style_resolves, before);
        tree.flush_styles()?;
        assert_eq!(tree.style_resolves, before + 1);
        tree.layout()?;
        assert_eq!(tree.rect(view)?.w, 30.0);

        tree.set_style(
            view,
            Style::fragment(vec![Declaration::set(Property::Display(DisplayMode::None))])?,
        )?;
        assert!(tree.node(view)?.layout_flags.contains(LayoutFlags::HIDDEN));
        tree.set_style(view, Style::new())?;
        assert!(!tree.node(view)?.layout_flags.contains(LayoutFlags::HIDDEN));
        Ok(())
    }

    #[test]
    fn display_none_is_not_hit_and_not_recorded() -> Result<(), Error> {
        let mut tree = Tree::new(MonoShaper::default());
        let view = tree.view()?;
        tree.layout()?;
        tree.set_size(view, 40.0, 40.0)?;
        tree.layout()?;
        tree.set_style(
            view,
            Style::fragment(vec![Declaration::set(Property::Display(DisplayMode::None))])?,
        )?;
        tree.layout()?;
        assert!(tree.hit_root(10.0, 10.0).is_none());
        let painted = tree.record()?;
        assert!(painted.commands.is_empty());
        Ok(())
    }

    #[test]
    fn rtl_logical_borders_resolve_to_physical_right_and_uniform_stays_rect() -> Result<(), Error> {
        use crate::scene::{Command, EdgeBorders};
        use crate::style::{DirectionMode, Length, PaintColor};

        let mut tree = Tree::new(MonoShaper::default());
        let rtl_view = tree.view()?;
        tree.set_size(rtl_view, 80.0, 40.0)?;
        tree.set_style(
            rtl_view,
            Style::fragment(vec![
                Declaration::set(Property::LayoutDirection(DirectionMode::Rtl)),
                Declaration::set(Property::BorderInlineStartWidth(Length::points(5.0))),
                Declaration::set(Property::BorderInlineStartColor(PaintColor::Rgba([
                    10, 20, 30, 255,
                ]))),
            ])?,
        )?;
        let uniform_view = tree.view()?;
        tree.set_size(uniform_view, 80.0, 40.0)?;
        tree.set_style(
            uniform_view,
            Style::fragment(vec![
                Declaration::set(Property::BorderTopWidth(Length::points(2.0))),
                Declaration::set(Property::BorderRightWidth(Length::points(2.0))),
                Declaration::set(Property::BorderBottomWidth(Length::points(2.0))),
                Declaration::set(Property::BorderLeftWidth(Length::points(2.0))),
                Declaration::set(Property::BorderTopColor(PaintColor::Rgba([
                    40, 50, 60, 255,
                ]))),
                Declaration::set(Property::BorderRightColor(PaintColor::Rgba([
                    40, 50, 60, 255,
                ]))),
                Declaration::set(Property::BorderBottomColor(PaintColor::Rgba([
                    40, 50, 60, 255,
                ]))),
                Declaration::set(Property::BorderLeftColor(PaintColor::Rgba([
                    40, 50, 60, 255,
                ]))),
            ])?,
        )?;
        let root = tree.column(0.0)?;
        tree.add_child(root, rtl_view)?;
        tree.add_child(root, uniform_view)?;
        tree.layout()?;
        let list = tree.record()?;
        assert!(list.commands.iter().any(|command| matches!(
            command,
            Command::BorderRect {
                borders: EdgeBorders {
                    widths: [0.0, 5.0, 0.0, 0.0],
                    colors: [_, [10, 20, 30, 255], _, _],
                },
                ..
            }
        )));
        assert!(list.commands.iter().any(|command| matches!(
            command,
            Command::Rect {
                stroke_width: 2.0,
                stroke_color: [40, 50, 60, 255],
                ..
            }
        )));
        Ok(())
    }

    #[test]
    fn subtree_style_environment_scopes_dark_tokens_viewport_reparenting_and_rollback()
    -> Result<(), Error> {
        use crate::style::{Environment, PaintColor};

        let mut tree = Tree::new(MonoShaper::default());
        let root = tree.column(0.0)?;
        let outer = tree.view()?;
        let inner = tree.view()?;
        let nested = tree.view()?;
        tree.add_child(root, outer)?;
        tree.add_child(outer, inner)?;
        tree.add_child(outer, nested)?;
        tree.set_size(outer, 100.0, 100.0)?;
        tree.set_size(inner, 40.0, 40.0)?;
        tree.set_size(nested, 40.0, 40.0)?;

        tree.set_class(outer, "bg-surface sm:w-20")?;
        tree.set_class(inner, "bg-surface dark:rounded-lg")?;
        tree.set_class(nested, "bg-surface")?;
        tree.flush_styles()?;

        let mut dark = Environment::dark();
        dark.install_palette(&[("surface", [12, 34, 56, 255])]);
        tree.set_node_style_environment(inner, Some(dark.clone()))?;
        assert_eq!(tree.node(outer)?.fill(), Some([255, 255, 255, 255]));
        assert_eq!(tree.node(inner)?.fill(), Some([12, 34, 56, 255]));
        assert!(tree.node(inner)?.corner_radius() > 0.0);

        let mut custom = Environment::light();
        custom.install_palette(&[("surface", [99, 88, 77, 255])]);
        tree.set_node_style_environment(nested, Some(custom))?;
        assert_eq!(tree.node(nested)?.fill(), Some([99, 88, 77, 255]));

        // Root environment updates do not overwrite subtree-scoped nodes.
        tree.set_style_environment(Environment::dark())?;
        assert_eq!(tree.node(outer)?.fill(), Some([0x1C, 0x24, 0x20, 255]));
        assert_eq!(tree.node(nested)?.fill(), Some([99, 88, 77, 255]));

        // Viewport updates propagate to subtree environments too.
        tree.set_viewport(0.0, 0.0, 800.0, 600.0)?;
        assert_eq!(tree.effective_style_env(nested).window_width, 800.0);

        // Reparenting a plain node into a subtree override picks up that override on flush.
        let orphan = tree.view()?;
        tree.set_class(orphan, "bg-surface")?;
        tree.flush_styles()?;
        assert_eq!(tree.node(orphan)?.fill(), Some([0x1C, 0x24, 0x20, 255]));
        tree.add_child(nested, orphan)?;
        tree.flush_styles()?;
        assert_eq!(tree.node(orphan)?.fill(), Some([99, 88, 77, 255]));

        // Transactional rollback when a child references a missing token in a replacement env.
        tree.set_style(
            orphan,
            Style::fragment(vec![Declaration::set(Property::BackgroundColor(
                PaintColor::token("surface"),
            ))])?,
        )?;
        let mut missing_surface = Environment::light();
        missing_surface.install_palette(&[]);
        assert!(
            tree.set_node_style_environment(nested, Some(missing_surface))
                .is_err()
        );
        assert_eq!(tree.node(orphan)?.fill(), Some([99, 88, 77, 255]));

        // Clearing subtree env reverts back to the inherited root env.
        tree.set_node_style_environment(nested, None)?;
        assert_eq!(tree.node(nested)?.fill(), Some([0x1C, 0x24, 0x20, 255]));
        assert_eq!(tree.node(orphan)?.fill(), Some([0x1C, 0x24, 0x20, 255]));
        Ok(())
    }

    #[test]
    fn declarative_transition_animates_retargets_and_restores_without_writing_imperative()
    -> Result<(), Error> {
        use crate::style::{
            PaintColor, TransitionEasing, TransitionProperty, TransitionRule, TransitionSpec,
        };

        let mut tree = Tree::new(MonoShaper::default());
        let root = tree.column(0.0)?;
        let box_node = tree.view()?;
        tree.set_size(box_node, 100.0, 40.0)?;
        tree.add_child(root, box_node)?;

        let rule = TransitionRule {
            properties: vec![
                TransitionProperty::Opacity,
                TransitionProperty::BackgroundColor,
                TransitionProperty::TranslateX,
            ],
            duration_ms: 100.0,
            easing: TransitionEasing::Linear,
            delay_ms: 0.0,
        };
        let initial_style = Style::fragment(vec![
            Declaration::set(Property::Opacity(1.0)),
            Declaration::set(Property::TranslateX(crate::style::Length::points(0.0))),
            Declaration::set(Property::BackgroundColor(PaintColor::Rgba([
                255, 0, 0, 255,
            ]))),
            Declaration::set(Property::Transition(TransitionSpec {
                rules: vec![rule.clone()],
            })),
        ])?;
        tree.set_inline_style(box_node, initial_style)?;
        tree.layout()?;
        assert!(!tree.motion_active());
        assert_eq!(tree.node(box_node)?.fill(), Some([255, 0, 0, 255]));

        // Updating author style triggers declarative transitions without touching Imperative origin.
        let next_style = Style::fragment(vec![
            Declaration::set(Property::Opacity(0.0)),
            Declaration::set(Property::TranslateX(crate::style::Length::points(100.0))),
            Declaration::set(Property::BackgroundColor(PaintColor::Rgba([0, 0, 255, 0]))),
            Declaration::set(Property::Transition(TransitionSpec { rules: vec![rule] })),
        ])?;
        tree.set_inline_style(box_node, next_style)?;
        tree.flush_styles()?;
        assert!(tree.motion_active());

        // Advance halfway: live values move, while Imperative layer stays empty.
        tree.tick_motions(50.0);
        let alpha = tree.node(box_node)?.alpha().unwrap_or(255);
        assert!(alpha > 90 && alpha < 165, "mid alpha {alpha}");
        let mid_fill = tree.node(box_node)?.fill().unwrap_or([0; 4]);
        assert!(
            mid_fill[3] > 90 && mid_fill[3] < 165,
            "mid fill {mid_fill:?}"
        );
        assert!((tree.node(box_node)?.transform().translate_x - 50.0).abs() < 1.0);
        assert!(tree.style_nodes[&box_node.index].imperative.is_empty());

        // Cancel mid-flight transition: node immediately exposes the latest authored values!
        let track_ids: Vec<_> = tree.motions.iter().map(|m| m.id).collect();
        for id in track_ids {
            tree.cancel_motion(id);
        }
        assert!(!tree.motion_active());
        assert_eq!(tree.node(box_node)?.alpha(), Some(0));
        assert_eq!(tree.node(box_node)?.fill(), Some([0, 0, 255, 0]));
        assert_eq!(tree.node(box_node)?.transform().translate_x, 100.0);
        assert!(tree.style_nodes[&box_node.index].imperative.is_empty());
        Ok(())
    }
}
