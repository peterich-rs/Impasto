//! Per-node declarations and their projection into layout and scene state.

mod projection;

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use rustc_hash::FxHashMap;
use style::{
    ResolveContext, ResolveInput, ResolvedClassStyle, StyleKey, StylePatch, Tokens,
    effects::{TimingFunction, Transition, TransitionProps},
    geometry::{px, size},
    tailwind::{self, ClassList, Context, Theme, deps, position, state},
};
use taffy::Display;

use crate::{Error, motion::AnimProp};

pub use projection::StyleDebug;
use projection::{InheritedText, InitialStyle, Presentation, is_transform, live_paint, project};

use super::{
    Gesture, NodeId, NodeState, Tree,
    node::{Kind, LayoutFlags, PaintFlags, TransformGeom},
};

/// How a consumed window inset modifies a node's authored style.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InsetMode {
    Padding,
    Margin,
    Translate,
}

/// An inline patch active in one interaction state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StateStyle {
    Hover,
    Active,
    Focus,
    FocusVisible,
    Disabled,
    Selected,
    Checked,
}

impl StateStyle {
    fn requires_enabled(self) -> bool {
        matches!(
            self,
            Self::Hover | Self::Active | Self::Focus | Self::FocusVisible
        )
    }

    fn state(self) -> NodeState {
        match self {
            Self::Hover => NodeState::HOVERED,
            Self::Active => NodeState::ACTIVE,
            Self::Focus => NodeState::FOCUSED,
            Self::FocusVisible => NodeState::FOCUS_VISIBLE,
            Self::Disabled => NodeState::DISABLED,
            Self::Selected => NodeState::SELECTED,
            Self::Checked => NodeState::CHECKED,
        }
    }
}

#[derive(Default)]
struct NodeStyleCold {
    inline: Option<StylePatch>,
    state_styles: Vec<(StateStyle, StylePatch)>,
    data: HashSet<Box<str>>,
    layout_inset: Option<([f32; 4], InsetMode)>,
    motion: Vec<AnimProp>,
    authored: Option<Presentation>,
    last_projected_size: Option<(f32, f32)>,
}

impl NodeStyleCold {
    fn is_empty(&self) -> bool {
        self.inline.is_none()
            && self.state_styles.is_empty()
            && self.data.is_empty()
            && self.layout_inset.is_none()
            && self.motion.is_empty()
            && self.authored.is_none()
            && self.last_projected_size.is_none()
    }
}

pub(super) struct NodeStyle {
    pub(super) generation: u32,
    pub(super) preset: Rc<taffy::Style>,
    pub(super) preset_tag: u8,
    class_list: Option<Rc<ClassList>>,
    class_text: Option<Arc<str>>,
    initial: InitialStyle,
    initial_clip: bool,
    resolved: Option<Rc<ResolvedClassStyle>>,
    inherited: InheritedText,
    known_position: Option<u8>,
    queued: bool,
    cold: Option<Box<NodeStyleCold>>,
}

#[derive(Default)]
pub(super) struct StyleNodes {
    slots: Vec<Option<Box<NodeStyle>>>,
    recent_presets: Vec<Rc<taffy::Style>>,
}

/// Owned style storage, class caches, container/group registries, and flush queues.
pub(super) struct StyleEngine {
    pub(super) nodes: StyleNodes,
    queue: Vec<NodeId>,
    positional_parents: Vec<NodeId>,
    pub(super) applying: bool,
    class_env: tailwind::ClassEnvironment,
    theme_rev: u64,
    keyboard_height: f32,
    resolved: style::ResolvedStyleCache,
    tailwind: tailwind::Tailwind,
    size_dependent: HashSet<NodeId>,
    gestures: Vec<Gesture>,
    resolves: u32,
    pub(super) containers: HashMap<NodeId, Option<f32>>,
    groups: HashMap<NodeId, Arc<str>>,
}

impl StyleEngine {
    pub(super) fn new(tailwind: tailwind::Tailwind, class_env: tailwind::ClassEnvironment) -> Self {
        Self {
            nodes: StyleNodes::default(),
            queue: Vec::new(),
            positional_parents: Vec::new(),
            applying: false,
            class_env,
            theme_rev: 0,
            keyboard_height: 0.0,
            resolved: style::ResolvedStyleCache::default(),
            tailwind,
            size_dependent: HashSet::new(),
            gestures: Vec::new(),
            resolves: 0,
            containers: HashMap::new(),
            groups: HashMap::new(),
        }
    }

    pub(super) fn has_pending_work(&self) -> bool {
        !self.queue.is_empty() || !self.positional_parents.is_empty()
    }

    pub(super) fn has_containers(&self) -> bool {
        !self.containers.is_empty()
    }

    pub(super) fn push_gestures(&mut self, gestures: impl IntoIterator<Item = Gesture>) {
        self.gestures.extend(gestures);
    }

    pub(super) fn take_gestures(&mut self) -> Vec<Gesture> {
        std::mem::take(&mut self.gestures)
    }

    pub(super) fn remove_container(&mut self, id: &NodeId) {
        self.containers.remove(id);
    }

    pub(super) fn remove_group(&mut self, id: &NodeId) {
        self.groups.remove(id);
    }

    pub(super) fn take_resolves(&mut self) -> u32 {
        std::mem::take(&mut self.resolves)
    }
}

impl StyleNodes {
    #[cfg(test)]
    pub(super) fn memory_stats(&self) -> (usize, usize, usize) {
        let vec_cap = self.slots.capacity() * size_of::<Option<Box<NodeStyle>>>();
        let mut occupied = 0usize;
        let mut heap_extra = 0usize;
        for slot in self.slots.iter().flatten() {
            occupied += 1;
            heap_extra += slot.initial.heap_bytes();
            if let Some(cold) = slot.cold.as_deref() {
                heap_extra += size_of::<NodeStyleCold>()
                    + cold.state_styles.capacity() * size_of::<(StateStyle, StylePatch)>()
                    + cold.data.capacity() * (size_of::<Box<str>>() + 1)
                    + cold.motion.capacity() * size_of::<AnimProp>();
            }
        }
        (
            occupied,
            size_of::<NodeStyle>(),
            vec_cap + occupied * size_of::<NodeStyle>() + heap_extra,
        )
    }

    fn get(&self, index: u32) -> Option<&NodeStyle> {
        self.slots.get(index as usize)?.as_deref()
    }

    pub(super) fn get_mut(&mut self, index: u32) -> Option<&mut NodeStyle> {
        self.slots.get_mut(index as usize)?.as_deref_mut()
    }

    fn occupied_mut(&mut self) -> impl Iterator<Item = (u32, &mut NodeStyle)> {
        self.slots
            .iter_mut()
            .enumerate()
            .filter_map(|(index, slot)| {
                Some((crate::cast::u32_from_usize(index), slot.as_deref_mut()?))
            })
    }

    fn intern_preset(&mut self, style: &Rc<taffy::Style>) -> Rc<taffy::Style> {
        const RECENT_PRESETS: usize = 8;
        if let Some(index) = self
            .recent_presets
            .iter()
            .rposition(|preset| Rc::ptr_eq(preset, style) || **preset == **style)
        {
            let preset = self.recent_presets.remove(index);
            self.recent_presets.push(Rc::clone(&preset));
            return preset;
        }
        if self.recent_presets.len() == RECENT_PRESETS {
            self.recent_presets.remove(0);
        }
        self.recent_presets.push(Rc::clone(style));
        Rc::clone(style)
    }
}

impl NodeStyle {
    fn cold_ref(&self) -> Option<&NodeStyleCold> {
        self.cold.as_deref()
    }

    fn cold_mut(&mut self) -> &mut NodeStyleCold {
        self.cold.get_or_insert_with(Box::default)
    }

    fn prune_cold(&mut self) {
        if self.cold.as_deref().is_some_and(NodeStyleCold::is_empty) {
            self.cold = None;
        }
    }

    fn inline(&self) -> Option<&StylePatch> {
        self.cold_ref()?.inline.as_ref()
    }

    fn state_styles(&self) -> &[(StateStyle, StylePatch)] {
        self.cold_ref().map_or(&[], |c| c.state_styles.as_slice())
    }

    fn data_contains(&self, key: &str) -> bool {
        self.cold_ref().is_some_and(|c| c.data.contains(key))
    }

    pub(super) fn layout_inset(&self) -> Option<([f32; 4], InsetMode)> {
        self.cold_ref()?.layout_inset
    }

    fn motion(&self) -> &[AnimProp] {
        self.cold_ref().map_or(&[], |c| c.motion.as_slice())
    }

    fn authored(&self) -> Option<&Presentation> {
        self.cold_ref()?.authored.as_ref()
    }

    fn last_projected_size(&self) -> Option<(f32, f32)> {
        self.cold_ref()?.last_projected_size
    }

    fn deps(&self) -> u16 {
        self.class_list.as_ref().map_or(0, |classes| classes.deps())
    }

    fn tracked_states(&self) -> u16 {
        self.state_styles().iter().fold(
            self.class_list
                .as_ref()
                .map_or(0, |classes| classes.state_mask()),
            |bits, (state, _)| {
                let enabled = if state.requires_enabled() {
                    NodeState::DISABLED
                } else {
                    NodeState::empty()
                };
                bits | (state.state() | enabled).bits()
            },
        )
    }
}

fn class_groups(classes: &Option<Rc<ClassList>>) -> &[Box<str>] {
    classes.as_deref().map_or(&[], ClassList::groups)
}

impl Tree {
    /// Sets a parsed class list in the current theme.
    pub fn set_class_list(
        &mut self,
        id: NodeId,
        classes: Option<Rc<ClassList>>,
    ) -> Result<(), Error> {
        let slot = self.style_slot(id)?;
        let groups_changed = class_groups(&slot.class_list) != class_groups(&classes);
        slot.class_text = None;
        slot.class_list = classes;
        self.class_changed(id, groups_changed);
        Ok(())
    }

    /// Parses a Tailwind class string and tracks it across theme changes.
    pub fn set_class_str(&mut self, id: NodeId, text: &str) -> Result<(), Error> {
        self.node(id)?;
        let text = text.trim();
        if self
            .style
            .nodes
            .get(id.index)
            .and_then(|slot| slot.class_text.as_deref())
            == Some(text)
        {
            return Ok(());
        }
        let parsed = (!text.is_empty()).then(|| self.style.tailwind.shared_classes(text));
        let slot = self.style_slot(id)?;
        let (text, classes) = match parsed {
            Some((text, list)) => (Some(text), Some(list)),
            None => (None, None),
        };
        let groups_changed = class_groups(&slot.class_list) != class_groups(&classes);
        slot.class_text = text;
        slot.class_list = classes;
        self.class_changed(id, groups_changed);
        Ok(())
    }

    fn class_changed(&mut self, id: NodeId, groups_changed: bool) {
        self.interaction.mark_hit_dirty();
        self.enqueue_style(id);
        if groups_changed {
            self.invalidate_group_children(id);
        }
    }

    /// Replaces the node's inline declarations.
    pub fn set_inline_style(&mut self, id: NodeId, patch: Option<StylePatch>) -> Result<(), Error> {
        let slot = self.style_slot(id)?;
        let patch = patch.filter(|patch| !patch.is_empty());
        if slot.inline() != patch.as_ref() {
            if let Some(patch) = patch {
                slot.cold_mut().inline = Some(patch);
            } else if let Some(cold) = slot.cold.as_deref_mut() {
                cold.inline = None;
                slot.prune_cold();
            }
            self.enqueue_style(id);
        }
        Ok(())
    }

    /// Replaces the patch for one interaction state.
    pub fn set_state_style(
        &mut self,
        id: NodeId,
        state: StateStyle,
        patch: Option<StylePatch>,
    ) -> Result<(), Error> {
        let slot = self.style_slot(id)?;
        let patch = patch.filter(|p| !p.is_empty());
        if let Some(patch) = patch {
            let states = &mut slot.cold_mut().state_styles;
            states.retain(|(key, _)| *key != state);
            states.push((state, patch));
            states.sort_by_key(|(state, _)| *state as u8);
        } else if let Some(cold) = slot.cold.as_deref_mut() {
            cold.state_styles.retain(|(key, _)| *key != state);
            slot.prune_cold();
        }
        self.interaction.mark_hit_dirty();
        self.enqueue_style(id);
        Ok(())
    }

    /// Adds physical window insets to the node's box or transform.
    pub fn set_layout_inset(
        &mut self,
        id: NodeId,
        edges: [f32; 4],
        mode: InsetMode,
    ) -> Result<(), Error> {
        if edges.iter().any(|edge| !edge.is_finite() || *edge < 0.0) {
            return Err(Error::BadNumber);
        }
        let slot = self.style_slot(id)?;
        let inset = edges
            .iter()
            .any(|edge| *edge > 0.0)
            .then_some((edges, mode));
        if slot.layout_inset() != inset {
            if let Some(inset) = inset {
                slot.cold_mut().layout_inset = Some(inset);
            } else if let Some(cold) = slot.cold.as_deref_mut() {
                cold.layout_inset = None;
                slot.prune_cold();
            }
            self.enqueue_style(id);
        }
        Ok(())
    }

    /// Changes the tokens referenced by Tailwind classes.
    pub fn set_theme_tokens(&mut self, tokens: &Tokens) {
        if let Some(changed) = self.style.tailwind.set_tokens(tokens) {
            self.reparse_theme_classes(changed);
        }
    }

    /// Changes Tailwind's scales, breakpoints, and palette.
    pub fn set_tailwind_theme(&mut self, theme: Theme) {
        self.style.tailwind.set_theme(theme);
        self.reparse_theme_classes(u16::MAX);
    }

    fn reparse_theme_classes(&mut self, changed: u16) {
        self.style.theme_rev = self.style.theme_rev.wrapping_add(1);
        let all = changed == u16::MAX;
        if all {
            // Token names can become valid classes even in lists with no dependency bits.
            self.style.resolved.clear();
        }
        for (index, slot) in self.style.nodes.occupied_mut() {
            let reparse = slot.deps() & changed != 0 || (all && slot.class_list.is_some());
            if reparse && let Some(text) = slot.class_text.as_ref() {
                slot.class_list = Some(self.style.tailwind.classes(text));
            }
            // Inline patches have no dependency mask. Their values may come from the host.
            if reparse || slot.inline().is_some() || !slot.state_styles().is_empty() {
                self.interaction.mark_hit_dirty();
                if !std::mem::replace(&mut slot.queued, true) {
                    self.style.queue.push(NodeId {
                        index,
                        generation: slot.generation,
                    });
                }
            }
        }
    }

    /// Changes dark appearance and invalidates affected variants.
    pub fn set_dark(&mut self, dark: bool) {
        self.set_class_environment(tailwind::ClassEnvironment {
            dark,
            ..self.style.class_env
        });
    }

    /// Updates the appearance, platform, pointer and motion preferences.
    pub fn set_class_environment(&mut self, env: tailwind::ClassEnvironment) {
        let old = std::mem::replace(&mut self.style.class_env, env);
        let changed = (u16::from(old.dark != env.dark) * deps::DARK)
            | (u16::from(old.reduce_motion != env.reduce_motion) * deps::MOTION)
            | (u16::from(old.platform != env.platform) * deps::PLATFORM)
            | (u16::from(old.pointer != env.pointer || old.terminal != env.terminal)
                * deps::DEVICE);
        self.invalidate_style_deps(changed);
    }

    /// Updates the software keyboard height used by `env()` padding and margin.
    pub fn set_style_keyboard_height(&mut self, height: f32) -> Result<(), Error> {
        if !height.is_finite() || height < 0.0 {
            return Err(Error::BadNumber);
        }
        if height != self.style.keyboard_height {
            self.style.keyboard_height = height;
            self.invalidate_style_insets();
        }
        Ok(())
    }

    pub(super) fn invalidate_style_insets(&mut self) {
        self.invalidate_styles_where(|slot| {
            slot.resolved
                .as_ref()
                .is_some_and(|style| style.uses_environment)
        });
    }

    pub(super) fn invalidate_style_deps(&mut self, changed: u16) {
        if changed != 0 {
            self.invalidate_styles_where(|slot| slot.deps() & changed != 0);
        }
    }

    fn invalidate_styles_where(&mut self, changed: impl Fn(&NodeStyle) -> bool) {
        for (index, slot) in self.style.nodes.occupied_mut() {
            if !slot.queued && changed(slot) {
                slot.queued = true;
                self.style.queue.push(NodeId {
                    index,
                    generation: slot.generation,
                });
            }
        }
    }

    pub fn take_style_resolves(&mut self) -> u32 {
        self.style.take_resolves()
    }

    /// Resolves inherited and authored text declarations on one node before layout flush.
    pub fn resolve_text_style(
        &mut self,
        id: NodeId,
        base: style::TextStyle,
    ) -> Result<style::TextStyle, Error> {
        if !self.style.positional_parents.is_empty() {
            self.flush_positions();
        }
        let parent = self.node(id)?.parent();
        let parent_inherited = self.inherited_text_from_ancestors(id);
        if self.style.nodes.get(id.index).is_none() {
            return Ok(style::TextStyle {
                color: base.color.or(parent_inherited.color),
                ..base
            });
        }
        let mut inherited = parent_inherited;
        if base.color.is_some() {
            inherited.color = base.color;
        }
        let rtl = parent
            .and_then(|parent| self.layout_direction_rtl(parent))
            .unwrap_or(false);
        let position = self.style_position(id, None)?;
        let mut cache = std::mem::take(&mut self.style.resolved);
        let resolved = self.resolve_with_ch(
            id,
            inherited,
            rtl,
            position,
            tailwind::DEFAULT_CH,
            &mut cache,
        );
        self.style.resolved = cache;
        let resolved = resolved?;
        let mut out = base;
        out.color = out.color.or(inherited.color);
        if let Some(text) = resolved.text.as_deref() {
            out.color = text.color.or(out.color);
            out.font_size = text.font_size.or(out.font_size);
            out.font_weight = text.font_weight.or(out.font_weight);
            out.line_height = text.line_height.or(out.line_height);
            out.text_align = text.text_align.or(out.text_align);
            out.text_align_physical |= text.text_align_physical;
            out.text_indent = text.text_indent.or(out.text_indent);
            out.text_indent_em = text.text_indent_em.or(out.text_indent_em);
            out.font_family = text.font_family.or(out.font_family);
            out.italic = text.italic.or(out.italic);
            out.letter_spacing = text.letter_spacing.or(out.letter_spacing);
            out.letter_spacing_em = text.letter_spacing_em.or(out.letter_spacing_em);
            out.line_height_em = text.line_height_em.or(out.line_height_em);
            out.font_size_em = text.font_size_em.or(out.font_size_em);
            out.line_height_multiple = text.line_height_multiple.or(out.line_height_multiple);
            out.decoration = text.decoration.or(out.decoration);
            out.decoration_style = text.decoration_style.or(out.decoration_style);
            out.decoration_thickness = text.decoration_thickness.or(out.decoration_thickness);
            out.underline_offset = text.underline_offset.or(out.underline_offset);
            out.decoration_color = text.decoration_color.or(out.decoration_color);
            out.transform = text.transform.or(out.transform);
            out.shadow_color = text.shadow_color.or(out.shadow_color);
            out.shadow_offset = text.shadow_offset.or(out.shadow_offset);
            out.shadow_radius = text.shadow_radius.or(out.shadow_radius);
            out.font_variant = text.font_variant.or(out.font_variant);
            out.writing_direction = text.writing_direction.or(out.writing_direction);
            out.align_vertical = text.align_vertical.or(out.align_vertical);
        }
        Ok(out)
    }

    /// Gestures produced while concealing styled nodes.
    pub fn take_style_gestures(&mut self) -> Vec<Gesture> {
        self.style.take_gestures()
    }

    /// Resolves dirty nodes in ancestor order.
    pub fn flush_styles(&mut self) -> Result<(), Error> {
        if !self.style.has_pending_work() || self.style.applying {
            return Ok(());
        }
        self.style.applying = true;
        let result = self.flush_style_queue();
        self.style.applying = false;
        result
    }

    fn flush_style_queue(&mut self) -> Result<(), Error> {
        let mut pending = Vec::new();
        // Resolving styles can queue descendants, but sibling links stay fixed during the flush.
        let mut sibling_indices = FxHashMap::default();
        while self.style.has_pending_work() {
            if !self.style.positional_parents.is_empty() {
                self.flush_positions();
            }
            if self.style.queue.is_empty() {
                continue;
            }
            std::mem::swap(&mut pending, &mut self.style.queue);
            if pending.len() > 1 {
                let parent = self.get(pending[0]).and_then(|node| node.parent());
                if pending[1..]
                    .iter()
                    .any(|&id| self.get(id).and_then(|node| node.parent()) != parent)
                {
                    pending.sort_by_cached_key(|&id| self.depth_of(id));
                }
            }
            for (index, &id) in pending.iter().enumerate() {
                let Some(slot) = self
                    .style
                    .nodes
                    .get_mut(id.index)
                    .filter(|slot| slot.generation == id.generation && slot.queued)
                else {
                    continue;
                };
                slot.queued = false;
                if let Err(error) = self.resolve_style(id, &mut sibling_indices) {
                    self.enqueue_style(id);
                    self.style.queue.extend_from_slice(&pending[index + 1..]);
                    return Err(error);
                }
            }
            pending.clear();
        }
        Ok(())
    }

    fn resolve_style(
        &mut self,
        id: NodeId,
        sibling_indices: &mut FxHashMap<NodeId, usize>,
    ) -> Result<(), Error> {
        self.style.resolves = self.style.resolves.saturating_add(1);
        let parent = self.node(id)?.parent();
        let inherited = self.inherited_text_from_ancestors(id);
        let rtl = parent
            .and_then(|parent| self.layout_direction_rtl(parent))
            .unwrap_or(false);
        let position = self.style_position(id, Some(sibling_indices))?;
        let mut cache = std::mem::take(&mut self.style.resolved);
        let result = self.compute_style(id, inherited, rtl, position, &mut cache);
        self.style.resolved = cache;
        self.apply_resolved_style(id, result?, inherited)?;
        if let Some(slot) = self.style.nodes.get_mut(id.index) {
            slot.known_position = (slot.deps() & deps::POSITION != 0).then_some(position);
        }
        Ok(())
    }

    fn compute_style(
        &mut self,
        id: NodeId,
        inherited: InheritedText,
        rtl: bool,
        position: u8,
        cache: &mut style::ResolvedStyleCache,
    ) -> Result<Rc<ResolvedClassStyle>, Error> {
        let resolved =
            self.resolve_with_ch(id, inherited, rtl, position, tailwind::DEFAULT_CH, cache)?;
        let slot = self.style.nodes.get(id.index).ok_or(Error::UnknownNode)?;
        if slot.deps() & deps::CH == 0 {
            return Ok(resolved);
        }
        let (font_size, paragraph) = projection::measurement_font(slot, &resolved, inherited);
        let width = self
            .measure_text("0", font_size, f32::INFINITY, [0; 4], &paragraph)
            .width;
        if width.is_finite() && width > 0.0 && width != tailwind::DEFAULT_CH {
            return self.resolve_with_ch(id, inherited, rtl, position, width, cache);
        }
        Ok(resolved)
    }

    fn resolve_with_ch(
        &self,
        id: NodeId,
        inherited: InheritedText,
        rtl: bool,
        position: u8,
        ch: f32,
        cache: &mut style::ResolvedStyleCache,
    ) -> Result<Rc<ResolvedClassStyle>, Error> {
        let slot = self.style.nodes.get(id.index).ok_or(Error::UnknownNode)?;
        let node = self.node(id)?;
        let mut active = slot
            .inline()
            .into_iter()
            .chain(slot.state_styles().iter().filter_map(|(state, patch)| {
                (node.state().contains(state.state())
                    && (!state.requires_enabled() || !node.state().contains(NodeState::DISABLED)))
                .then_some(patch)
            }));
        let mut patch_buffer;
        let patches = if let Some(first) = active.next() {
            patch_buffer = [first; StateStyle::Checked as usize + 2];
            let mut count = 1;
            for (out, patch) in patch_buffer[1..].iter_mut().zip(active) {
                *out = patch;
                count += 1;
            }
            &patch_buffer[..count]
        } else {
            &[]
        };
        let group = |name: &str| {
            self.ancestor_group(id, name)
                .map_or(0, |node| node.state().bits())
        };
        let data = |name: Option<&str>, key: &str| match name {
            None => slot.data_contains(key),
            Some(name) => self
                .ancestor_group_id(id, name)
                .and_then(|ancestor| self.style.nodes.get(ancestor.index))
                .is_some_and(|slot| slot.data_contains(key)),
        };
        let safe = self.viewport.safe_area();
        let (width, height) = self.viewport_size();
        Ok(cache.resolve(
            ResolveInput {
                preset: &slot.preset,
                preset_tag: slot.preset_tag,
                classes: slot.class_list.as_ref(),
                theme: self.style.tailwind.theme(),
                // A token value update only expires entries that depend on tokens.
                theme_rev: if slot.deps() & deps::THEME != 0 {
                    self.style.theme_rev
                } else {
                    0
                },
                patches,
                spacing: self.sibling_spacing(id),
                bypass_cache: slot.preset_tag == 0
                    || self.store.root == Some(id)
                    || slot.layout_inset().is_some()
                    || !slot.state_styles().is_empty()
                    || node.text().is_some_and(|text| text.editor.is_some())
                    || (node.state().bits() & state::INTERACTION != 0
                        && slot.deps() & deps::STATE != 0
                        && self.node_has_grid_ancestor(node.parent())),
            },
            &ResolveContext {
                classes: Context {
                    env: self.style.class_env,
                    window: size(px(width), px(height)),
                    rtl,
                    states: node.state().bits(),
                    position,
                    group: &group,
                    container_width: (slot.deps() & deps::CONTAINER != 0)
                        .then(|| self.container_width(id))
                        .flatten(),
                },
                data: &data,
                inherited_color: inherited.color,
                ch,
                safe_area: [safe.top, safe.right, safe.bottom, safe.left],
                keyboard_height: self.style.keyboard_height,
            },
        ))
    }

    fn node_has_grid_ancestor(&self, mut parent: Option<NodeId>) -> bool {
        while let Some(node) = parent.and_then(|id| self.get(id)) {
            if node.kind() == Kind::View && node.style().display == Display::Grid {
                return true;
            }
            parent = node.parent();
        }
        false
    }

    fn apply_resolved_style(
        &mut self,
        id: NodeId,
        resolved: Rc<ResolvedClassStyle>,
        inherited: InheritedText,
    ) -> Result<(), Error> {
        let mut layout = Rc::clone(&resolved.layout);
        let slot = self.style.nodes.get(id.index).ok_or(Error::UnknownNode)?;
        if let Some((edges, mode)) = slot.layout_inset()
            && mode != InsetMode::Translate
        {
            projection::apply_layout_insets(Rc::make_mut(&mut layout), edges, mode);
        }
        let node = self.node(id)?;
        let direction_changed = node.style().direction != layout.direction;
        if !Rc::ptr_eq(node.style(), &layout) {
            self.write_shared_style(id, layout)?;
        }
        let node = self.node(id)?;
        let slot = self.style.nodes.get(id.index).ok_or(Error::UnknownNode)?;
        let (authored, inherited) = project(node, slot, &resolved, inherited);
        let projected_size = (node.w(), node.h());
        let prev_inherited = slot.inherited;
        let next_space = resolved.props.as_ref().and_then(|p| p.space.as_ref());
        let space_changed = slot
            .resolved
            .as_ref()
            .and_then(|r| r.props.as_ref())
            .and_then(|p| p.space.as_ref())
            != next_space;
        let view = resolved.view.as_deref();
        let transition = view.and_then(|v| v.transition.as_ref());
        let depends_on_size = view.is_some_and(projection::depends_on_size);
        let has_motion = self.motion.motions.iter().any(|motion| motion.node == id);
        if !slot.motion().is_empty() || has_motion || transition.is_some() {
            let live = Presentation::capture(node);
            let mut next = authored.clone();
            let motion = slot.motion().to_vec();
            if slot.resolved.is_some()
                && let Some(spec) = transition
            {
                let prev = slot.authored().cloned().unwrap_or_else(|| live.clone());
                self.drive_transitions(id, &prev, &authored, &mut next, spec, &live);
            } else {
                self.cancel_transition_motions(id);
            }
            for prop in motion
                .into_iter()
                .chain(self.motion.motions.iter().filter_map(|motion| {
                    (motion.node == id && motion.origin == super::MotionOrigin::Imperative)
                        .then_some(motion.prop)
                }))
            {
                next.preserve_channel(&live, prop);
            }
            self.apply_presentation(id, &next)?;
        } else {
            self.apply_presentation(id, &authored)?;
        }
        self.apply_box_flags(id, &resolved)?;
        let slot = self.style_slot(id)?;
        slot.inherited = inherited;
        if transition.is_some() || depends_on_size {
            let cold = slot.cold_mut();
            cold.authored = Some(authored);
            cold.last_projected_size = depends_on_size.then_some(projected_size);
        } else if let Some(cold) = slot.cold.as_deref_mut() {
            cold.authored = None;
            cold.last_projected_size = None;
            slot.prune_cold();
        }
        slot.resolved = Some(Rc::clone(&resolved));

        if inherited != prev_inherited || direction_changed || space_changed {
            self.enqueue_inheriting_children(id, direction_changed, space_changed);
        }
        if depends_on_size {
            self.style.size_dependent.insert(id);
        } else {
            self.style.size_dependent.remove(&id);
        }
        Ok(())
    }

    pub(super) fn refresh_size_dependent_styles(&mut self) -> Result<(), Error> {
        let resized: Vec<_> = self
            .style
            .size_dependent
            .iter()
            .filter_map(|&id| {
                let slot = self.style.nodes.get(id.index)?;
                let node = self.get(id)?;
                let size = (node.w(), node.h());
                (slot.last_projected_size() != Some(size)).then_some((id, size))
            })
            .collect();
        for (id, size) in resized {
            let Some(slot) = self.style.nodes.get(id.index) else {
                continue;
            };
            let Some(resolved) = slot.resolved.as_ref() else {
                continue;
            };
            let authored = slot.authored().cloned().unwrap_or_else(Presentation::plain);
            let node = self.node(id)?;
            let mut next = Presentation::capture(node);
            let mut updated = authored.clone();
            projection::project_geometry(&mut updated, resolved, node, slot);
            if authored.transform != updated.transform
                && !slot.motion().iter().copied().any(is_transform)
                && !self
                    .motion
                    .motions
                    .iter()
                    .any(|m| m.node == id && is_transform(m.prop))
            {
                next.transform = updated.transform;
            }
            if authored.paint.gradient != updated.paint.gradient {
                next.paint.gradient.clone_from(&updated.paint.gradient);
            }
            self.apply_presentation(id, &next)?;
            let slot = self.style_slot(id)?;
            let cold = slot.cold_mut();
            cold.authored = Some(updated);
            cold.last_projected_size = Some(size);
        }
        Ok(())
    }

    fn apply_box_flags(&mut self, id: NodeId, style: &ResolvedClassStyle) -> Result<(), Error> {
        let view = style.view.as_deref();
        let hidden = style.layout.display == Display::None || view.is_some_and(|view| view.hidden);
        let node = self.node(id)?;
        let was_hidden = node.layout_flags().contains(LayoutFlags::HIDDEN);
        if hidden != was_hidden {
            self.node_mut(id)?
                .layout_flags_mut()
                .set(LayoutFlags::HIDDEN, hidden);
            self.mark_semantics_chain(id);
            self.repaint_ancestors(id);
            if hidden {
                let notices = self.conceal(id);
                self.style.push_gestures(notices);
            }
        }
        if self.node(id)?.z_index() != style.z_index {
            self.node_mut(id)?.set_z_index(style.z_index);
            self.repaint_ancestors(id);
        }
        let clip = view.is_some_and(|view| view.overflow_hidden)
            || (!style.was_set(StyleKey::Overflow)
                && self
                    .style
                    .nodes
                    .get(id.index)
                    .is_some_and(|slot| slot.initial_clip));
        if !self.node(id)?.is_scroll()
            && self.node(id)?.paint_flags().contains(PaintFlags::CLIP) != clip
        {
            self.node_mut(id)?
                .paint_flags_mut()
                .set(PaintFlags::CLIP, clip);
            self.repaint_ancestors(id);
        }
        let policy = style
            .props
            .as_ref()
            .and_then(|props| props.pointer_events)
            .unwrap_or_default();
        if self.node(id)?.pointer_events() != policy {
            self.node_mut(id)?.set_pointer_events(policy);
            self.interaction.mark_hit_dirty();
        }
        let cursor = view
            .map(|view| view.cursor)
            .filter(|&cursor| cursor != style::Cursor::Auto);
        self.interaction.set_cursor(id, cursor);
        let is_container = view.is_some_and(|view| view.inline_size_container);
        if is_container != self.style.containers.contains_key(&id) {
            if is_container {
                self.style.containers.insert(id, None);
            } else {
                self.style.remove_container(&id);
            }
            self.invalidate_container_children(id, None);
        }
        Ok(())
    }

    pub(super) fn layout_direction_rtl(&self, id: NodeId) -> Option<bool> {
        let mut current = Some(id);
        while let Some(id) = current {
            let node = self.get(id)?;
            if self
                .style
                .nodes
                .get(id.index)
                .is_some_and(|slot| slot.resolved.is_some())
                || node.style().direction == taffy::Direction::Rtl
            {
                return Some(node.style().direction == taffy::Direction::Rtl);
            }
            current = node.parent();
        }
        Some(false)
    }

    pub fn node_state(&self, id: NodeId) -> Result<NodeState, Error> {
        Ok(self.node(id)?.state())
    }

    pub(super) fn has_pointer_style(&self, id: NodeId, states: NodeState) -> bool {
        self.style.nodes.get(id.index).is_some_and(|slot| {
            slot.tracked_states() & states.bits() != 0
                || slot
                    .class_list
                    .as_ref()
                    .is_some_and(|list| !list.groups().is_empty())
        }) || self.style.groups.contains_key(&id)
    }

    pub(super) fn set_state_bit(&mut self, id: NodeId, bit: NodeState, value: bool) {
        if let Ok(mut node) = self.node_mut(id)
            && node.as_ref().state().contains(bit) != value
        {
            node.state_mut().set(bit, value);
            if self
                .style
                .nodes
                .get(id.index)
                .is_some_and(|slot| slot.tracked_states() & bit.bits() != 0)
            {
                self.enqueue_style(id);
            }
            if self.style.groups.contains_key(&id)
                || self
                    .style
                    .nodes
                    .get(id.index)
                    .and_then(|slot| slot.class_list.as_ref())
                    .is_some_and(|list| !list.groups().is_empty())
            {
                self.invalidate_group_children(id);
            }
        }
    }

    /// Updates component-owned states, leaving pointer and focus state to the input system.
    pub fn set_node_state(&mut self, id: NodeId, states: NodeState) -> Result<(), Error> {
        let mut node = self.node_mut(id)?;
        if !states.is_empty() || node.as_ref().behavior().is_some() {
            node.behavior_mut().component_state = states;
        }
        let mut effective = states;
        if let Some(hint) = node.as_ref().semantics() {
            effective.set(
                NodeState::DISABLED,
                hint.disabled == Some(true) || states.contains(NodeState::DISABLED),
            );
            effective.set(
                NodeState::CHECKED,
                hint.checked == Some(true) || states.contains(NodeState::CHECKED),
            );
        }
        for bit in NodeState::from_bits_retain(state::ACCESSIBILITY | state::DISABLED).iter() {
            self.set_state_bit(id, bit, effective.contains(bit));
        }
        self.mark_semantics_text(id);
        Ok(())
    }

    /// Assigns an explicit group name (an empty name is the unnamed group).
    pub fn set_group(&mut self, id: NodeId, group: Option<Arc<str>>) -> Result<(), Error> {
        self.node(id)?;
        if self.style.groups.get(&id) != group.as_ref() {
            match group {
                Some(name) => {
                    self.style.groups.insert(id, name);
                }
                None => {
                    self.style.remove_group(&id);
                }
            }
            self.interaction.mark_hit_dirty();
            self.invalidate_group_children(id);
        }
        Ok(())
    }

    /// Updates a boolean CSS `data-*` attribute.
    pub fn set_style_data(&mut self, id: NodeId, name: &str, value: bool) -> Result<(), Error> {
        let slot = self.style_slot(id)?;
        let changed = if value {
            slot.cold_mut().data.insert(name.into())
        } else if let Some(cold) = slot.cold.as_deref_mut() {
            let removed = cold.data.remove(name);
            slot.prune_cold();
            removed
        } else {
            false
        };
        if changed {
            self.enqueue_style(id);
            self.invalidate_group_children(id);
        }
        Ok(())
    }

    fn ancestor_group_id(&self, id: NodeId, name: &str) -> Option<NodeId> {
        let mut parent = self.get(id).and_then(|node| node.parent());
        while let Some(id) = parent {
            if self
                .style
                .groups
                .get(&id)
                .is_some_and(|group| group.as_ref() == name)
                || self
                    .style
                    .nodes
                    .get(id.index)
                    .and_then(|slot| slot.class_list.as_ref())
                    .is_some_and(|list| list.groups().iter().any(|group| group.as_ref() == name))
            {
                return Some(id);
            }
            parent = self.get(id).and_then(|node| node.parent());
        }
        None
    }

    fn ancestor_group(&self, id: NodeId, name: &str) -> Option<super::node::NodeRef<'_>> {
        self.get(self.ancestor_group_id(id, name)?)
    }

    fn invalidate_group_children(&mut self, parent: NodeId) {
        let mut child = self.get(parent).and_then(|node| node.first_child());
        while let Some(id) = child {
            child = self.get(id).and_then(|node| node.next());
            if self
                .style
                .nodes
                .get(id.index)
                .is_some_and(|slot| slot.deps() & deps::GROUP != 0)
            {
                self.enqueue_style(id);
            }
            self.invalidate_group_children(id);
        }
    }

    fn container_width(&self, id: NodeId) -> Option<f32> {
        if self.style.containers.is_empty() {
            return None;
        }
        let mut parent = self.get(id).and_then(|n| n.parent());
        while let Some(node) = parent {
            if let Some(width) = self.style.containers.get(&node) {
                return *width;
            }
            parent = self.get(node).and_then(|n| n.parent());
        }
        None
    }

    pub(super) fn commit_container_sizes(&mut self) -> bool {
        let changes: Vec<_> = self
            .style
            .containers
            .iter()
            .filter_map(|(&id, &old)| {
                let width = self.get(id)?.content_w();
                (Some(width) != old).then_some((id, old, width))
            })
            .collect();
        for (id, old, width) in changes {
            self.style.containers.insert(id, Some(width));
            self.invalidate_container_children(id, Some((old, Some(width))));
        }
        !self.style.queue.is_empty()
    }

    fn invalidate_container_children(
        &mut self,
        parent: NodeId,
        widths: Option<(Option<f32>, Option<f32>)>,
    ) {
        if self.style.containers.is_empty() && widths.is_none() {
            return;
        }
        let mut child = self.get(parent).and_then(|n| n.first_child());
        while let Some(id) = child {
            child = self.get(id).and_then(|n| n.next());
            if self
                .style
                .nodes
                .get(id.index)
                .and_then(|slot| slot.class_list.as_ref())
                .is_some_and(|list| {
                    list.deps() & deps::CONTAINER != 0
                        && widths.is_none_or(|(old, new)| list.container_changed(old, new))
                })
            {
                self.enqueue_style(id);
            }
            if !self.style.containers.contains_key(&id) {
                self.invalidate_container_children(id, widths);
            }
        }
    }

    fn style_position(
        &self,
        id: NodeId,
        sibling_indices: Option<&mut FxHashMap<NodeId, usize>>,
    ) -> Result<u8, Error> {
        if self.style.nodes.get(id.index).map_or(0, NodeStyle::deps) & deps::POSITION == 0 {
            return Ok(0);
        }
        let node = self.node(id)?;
        let Some(parent) = node.parent() else {
            return Ok(0);
        };
        let index = if let Some(indices) = sibling_indices {
            if !indices.contains_key(&id) {
                let mut child = self.node(parent)?.first_child();
                let mut index = 0;
                while let Some(sibling) = child {
                    indices.insert(sibling, index);
                    child = self.node(sibling)?.next();
                    index += 1;
                }
            }
            indices.get(&id).copied().ok_or(Error::NotAChild)?
        } else {
            self.child_index(parent, id)?
        };
        Ok(position_bits(
            index,
            node.prev().is_none(),
            node.next().is_none(),
        ))
    }

    fn sibling_spacing(&self, id: NodeId) -> Option<&tailwind::Space> {
        let node = self.get(id)?;
        node.next()?;
        let parent = node.parent()?;
        self.style
            .nodes
            .get(parent.index)?
            .resolved
            .as_ref()?
            .props
            .as_ref()?
            .space
            .as_ref()
    }

    pub(super) fn queue_positional_parent(&mut self, parent: NodeId) {
        let Ok(mut node) = self.node_mut(parent) else {
            return;
        };
        if !node
            .as_ref()
            .layout_flags()
            .contains(LayoutFlags::POSITIONAL_DIRTY)
        {
            node.layout_flags_mut()
                .insert(LayoutFlags::POSITIONAL_DIRTY);
            self.style.positional_parents.push(parent);
        }
    }

    fn flush_positions(&mut self) {
        let parents = std::mem::take(&mut self.style.positional_parents);
        for parent in parents {
            let mut child = {
                let Ok(mut node) = self.node_mut(parent) else {
                    continue;
                };
                node.layout_flags_mut()
                    .remove(LayoutFlags::POSITIONAL_DIRTY);
                node.as_ref().first_child()
            };
            let spacing = self
                .style
                .nodes
                .get(parent.index)
                .and_then(|slot| slot.resolved.as_ref())
                .and_then(|resolved| resolved.props.as_ref())
                .is_some_and(|props| props.space.is_some());
            let mut index = 0usize;
            while let Some(id) = child {
                let Some(child_node) = self.get(id) else {
                    break;
                };
                let prev_none = child_node.prev().is_none();
                let next = child_node.next();
                let bits = position_bits(index, prev_none, next.is_none());
                child = next;
                index += 1;
                if spacing {
                    let _ = self.style_slot(id);
                    self.enqueue_style(id);
                } else if let Some(slot) = self.style.nodes.get(id.index)
                    && slot.deps() & deps::POSITION != 0
                    && slot.known_position != Some(bits)
                {
                    self.enqueue_style(id);
                }
            }
        }
    }

    fn inherited_text_from_ancestors(&self, id: NodeId) -> InheritedText {
        let mut current = self.get(id).and_then(|node| node.parent());
        while let Some(ancestor) = current {
            if let Some(slot) = self.style.nodes.get(ancestor.index)
                && (slot.resolved.is_some() || slot.inherited != InheritedText::default())
            {
                return slot.inherited;
            }
            current = self.get(ancestor).and_then(|node| node.parent());
        }
        InheritedText::default()
    }

    fn sync_unstyled_direction(&mut self, id: NodeId, target_dir: taffy::Direction) {
        let Ok(node) = self.node(id) else {
            return;
        };
        if node.style().direction == target_dir {
            return;
        }
        let mut style = Rc::clone(node.style());
        Rc::make_mut(&mut style).direction = target_dir;
        let interned = self.style.nodes.intern_preset(&style);
        let _ = self.write_shared_style(id, interned);
    }

    fn propagate_unstyled_subtree(
        &mut self,
        roots: Vec<(NodeId, bool)>,
        sync_direction: bool,
        target_dir: taffy::Direction,
        space_direct_children: bool,
        enqueue_unstyled_texts: bool,
    ) {
        let mut stack = roots;
        while let Some((node_id, is_direct)) = stack.pop() {
            let has_slot = self.style.nodes.get(node_id.index).is_some();
            let Some(node) = self.get(node_id) else {
                continue;
            };
            let is_text = node.is_text();
            if has_slot
                || (space_direct_children && is_direct)
                || (enqueue_unstyled_texts && is_text)
            {
                let _ = self.style_slot(node_id);
                self.enqueue_style(node_id);
                continue;
            }
            if sync_direction && !is_text {
                self.sync_unstyled_direction(node_id, target_dir);
            }
            let Some(node) = self.get(node_id) else {
                continue;
            };
            let mut child = node.last_child();
            while let Some(current) = child {
                let prev = self.get(current).and_then(|n| n.prev());
                stack.push((current, false));
                child = prev;
            }
        }
    }

    fn has_styled_ancestor(&self, id: NodeId) -> bool {
        let mut current = self.get(id).and_then(|node| node.parent());
        while let Some(ancestor) = current {
            if self.style.nodes.get(ancestor.index).is_some() {
                return true;
            }
            current = self.get(ancestor).and_then(|node| node.parent());
        }
        false
    }

    pub(super) fn refresh_ancestor_style_deps(&mut self, id: NodeId) {
        let parent = self.get(id).and_then(|node| node.parent());
        let has_styled_anc = self.has_styled_ancestor(id);
        let ancestor_rtl = parent
            .and_then(|parent| self.layout_direction_rtl(parent))
            .unwrap_or(false);
        let sync_direction = has_styled_anc || !ancestor_rtl;
        let target_dir = if ancestor_rtl && has_styled_anc {
            taffy::Direction::Rtl
        } else {
            taffy::Direction::Ltr
        };
        let parent_has_space = parent.is_some_and(|parent| {
            self.style
                .nodes
                .get(parent.index)
                .and_then(|slot| slot.resolved.as_ref())
                .and_then(|resolved| resolved.props.as_ref())
                .is_some_and(|props| props.space.is_some())
        });
        let enqueue_unstyled_texts = (ancestor_rtl && has_styled_anc)
            || self.inherited_text_from_ancestors(id) != InheritedText::default();
        self.propagate_unstyled_subtree(
            vec![(id, true)],
            sync_direction,
            target_dir,
            parent_has_space,
            enqueue_unstyled_texts,
        );
        self.invalidate_group_children(id);
        self.invalidate_container_children(id, None);
    }

    fn enqueue_inheriting_children(
        &mut self,
        id: NodeId,
        direction_changed: bool,
        space_changed: bool,
    ) {
        let target_dir = if self.layout_direction_rtl(id).unwrap_or(false) {
            taffy::Direction::Rtl
        } else {
            taffy::Direction::Ltr
        };
        let mut roots = Vec::new();
        let mut child = self.get(id).and_then(|node| node.last_child());
        while let Some(current) = child {
            let prev = self.get(current).and_then(|node| node.prev());
            roots.push((current, true));
            child = prev;
        }
        self.propagate_unstyled_subtree(roots, direction_changed, target_dir, space_changed, true);
    }

    pub(super) fn drop_style(&mut self, index: u32) {
        if let Some(slot) = self
            .style
            .nodes
            .slots
            .get_mut(index as usize)
            .and_then(Option::take)
        {
            if slot.queued {
                self.style.queue.retain(|id| id.index != index);
            }
            self.style.size_dependent.remove(&NodeId {
                index,
                generation: slot.generation,
            });
        }
    }

    fn style_slot(&mut self, id: NodeId) -> Result<&mut NodeStyle, Error> {
        let node = self.store.nodes.node(id)?;
        let styles = &mut self.style.nodes;
        let index = id.slot();
        if index >= styles.slots.len() {
            styles.slots.resize_with(index + 1, || None);
        }
        if styles.slots[index].is_none() {
            styles.slots[index] = Some(Box::new(NodeStyle {
                generation: id.generation,
                preset: styles.intern_preset(node.style()),
                preset_tag: 1,
                class_list: None,
                class_text: None,
                initial: InitialStyle::capture(node),
                initial_clip: node.paint_flags().contains(PaintFlags::CLIP),
                resolved: None,
                inherited: InheritedText::default(),
                known_position: None,
                queued: false,
                cold: None,
            }));
        }
        styles.get_mut(id.index).ok_or(Error::UnknownNode)
    }

    pub fn has_pending_styles(&self) -> bool {
        self.style.has_pending_work()
    }

    fn enqueue_style(&mut self, id: NodeId) {
        if let Some(slot) = self.style.nodes.get_mut(id.index)
            && slot.generation == id.generation
            && !std::mem::replace(&mut slot.queued, true)
        {
            self.style.queue.push(id);
        }
    }

    fn depth_of(&self, id: NodeId) -> u32 {
        let mut depth = 0u32;
        let mut current = self.get(id);
        while let Some(node) = current {
            depth = depth.saturating_add(1);
            current = node.parent().and_then(|id| self.get(id));
        }
        depth
    }

    /// Inspects the class dependencies and resolved style of a live node.
    pub fn inspect_style_debug(&self, id: NodeId) -> Result<Option<StyleDebug<'_>>, Error> {
        self.node(id)?;
        Ok(self.style.nodes.get(id.index).map(|slot| StyleDebug {
            class: slot.class_text.as_deref(),
            dependencies: slot.deps(),
            unknown_classes: slot.class_list.as_ref().map_or(&[], |list| list.unknown()),
            inline: slot.inline(),
            resolved: slot.resolved.as_deref(),
        }))
    }
}

impl Tree {
    fn apply_presentation(&mut self, id: NodeId, next: &Presentation) -> Result<(), Error> {
        let node = self.node(id)?;
        let old_paint = live_paint(node);
        let old_alpha = old_paint.alpha;
        let paint_changed = *old_paint != next.paint;
        let shape_changed = old_paint.fill != next.paint.fill
            || old_paint.borders != next.paint.borders
            || old_paint.corner_radius != next.paint.corner_radius
            || old_paint.corner_radii != next.paint.corner_radii
            || old_paint.corner_curve != next.paint.corner_curve;
        let other_picture_changed = old_paint.tint != next.paint.tint
            || old_paint.outline_width != next.paint.outline_width
            || old_paint.outline_color != next.paint.outline_color
            || old_paint.outline_style != next.paint.outline_style
            || old_paint.outline_offset != next.paint.outline_offset
            || old_paint.gradient != next.paint.gradient
            || old_paint.shadow != next.paint.shadow
            || old_paint.box_shadows != next.paint.box_shadows;
        let picture_changed = shape_changed || other_picture_changed;
        let clip_path_changed = old_paint.clip_shape != next.paint.clip_shape;
        let clip_path_inset_only = clip_path_changed
            && matches!(
                (&old_paint.clip_shape, &next.paint.clip_shape),
                (
                    Some(style::effects::ClipShape::Inset(_)),
                    Some(style::effects::ClipShape::Inset(_))
                )
            );
        let non_clip_layer_effects_same = old_paint.blur == next.paint.blur
            && old_paint.backdrop == next.paint.backdrop
            && old_paint.blend == next.paint.blend
            && old_paint.color_filter == next.paint.color_filter
            && old_paint.drop_shadows == next.paint.drop_shadows
            && old_paint.backdrop_material == next.paint.backdrop_material
            && old_paint.mask_images == next.paint.mask_images;
        let same_layer_effects = non_clip_layer_effects_same && !clip_path_changed;
        let alpha = next
            .paint
            .alpha
            .filter(|_| paint_changed && !picture_changed && same_layer_effects);
        let uniform_borders = |b: &crate::scene::EdgeBorders| b.is_empty() || b.uniform().is_some();
        let rect_only = paint_changed
            && same_layer_effects
            && old_paint.alpha == next.paint.alpha
            && uniform_borders(&old_paint.borders)
            && uniform_borders(&next.paint.borders)
            && !other_picture_changed;
        let old_t = node
            .transform_geom()
            .copied()
            .unwrap_or_else(TransformGeom::identity);
        let new_t = next.transform.unwrap_or_else(TransformGeom::identity);
        let topology_changed = alpha_bucket(old_paint.alpha.unwrap_or(255))
            != alpha_bucket(next.paint.alpha.unwrap_or(255))
            || (old_paint.blur > 0.0) != (next.paint.blur > 0.0)
            || (old_paint.backdrop > 0.0) != (next.paint.backdrop > 0.0)
            || (old_paint.blend != crate::scene::BlendMode::SrcOver)
                != (next.paint.blend != crate::scene::BlendMode::SrcOver)
            || old_paint.color_filter.is_some() != next.paint.color_filter.is_some()
            || old_paint.drop_shadows.is_empty() != next.paint.drop_shadows.is_empty()
            || old_paint.backdrop_material.is_some() != next.paint.backdrop_material.is_some()
            || (clip_path_changed && !clip_path_inset_only)
            || old_paint.mask_images != next.paint.mask_images
            || old_t.is_identity() != new_t.is_identity()
            || (old_t.matrix4.is_some() || old_t.backface_hidden)
                != (new_t.matrix4.is_some() || new_t.backface_hidden)
            || old_t.child_perspective != new_t.child_perspective;
        let clip_only = rect_only
            && old_paint.fill.is_none()
            && next.paint.fill.is_none()
            && old_paint.borders.is_empty()
            && next.paint.borders.is_empty();
        let transform_changed = node.transform_geom().copied() != next.transform;
        let paints_inside_owner = !topology_changed
            && !transform_changed
            && same_layer_effects
            && old_paint.alpha == next.paint.alpha;
        let mut measure_changed = false;
        let mut text_changed = false;
        if let (Some(text), Some(initial)) = (node.text(), next.text.as_ref()) {
            let style_changed = text.style != initial.style;
            measure_changed = text.font_size != initial.size
                || (style_changed && {
                    let mut metrics_style = (*text.style).clone();
                    metrics_style.underline = initial.style.underline;
                    metrics_style.line_through = initial.style.line_through;
                    metrics_style.decoration_style = initial.style.decoration_style;
                    metrics_style.decoration_color = initial.style.decoration_color;
                    metrics_style.decoration_thickness = initial.style.decoration_thickness;
                    metrics_style.underline_offset = initial.style.underline_offset;
                    metrics_style != *initial.style
                });
            text_changed = measure_changed
                || text.color != initial.color
                || text.shadow != initial.shadow
                || style_changed;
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
        let mut node = self.node_mut(id)?;
        let zero_alpha_image = node
            .as_ref()
            .image()
            .is_some()
            .then_some(next.paint.alpha == Some(0));
        if paint_changed {
            node.write_paint(|paint| paint.clone_from(&next.paint));
        }
        if transform_changed {
            node.set_transform(next.transform);
            let has_transform = node.as_ref().transform_geom().is_some();
            node.paint_flags_mut()
                .set(PaintFlags::TRANSFORM, has_transform);
        }
        if text_changed && let (Some(text), Some(initial)) = (node.text_mut(), &next.text) {
            text.font_size = initial.size;
            text.color = initial.color;
            text.shadow = initial.shadow;
            Arc::clone_from(&mut text.style, &initial.style);
        }
        if let (Some(image), Some(mode)) = (node.image_mut(), next.image) {
            image.mode = mode;
        }
        if let Some(hidden) = zero_alpha_image {
            if hidden {
                self.scene.zero_alpha_images.insert(id);
            } else {
                self.scene.zero_alpha_images.remove(&id);
            }
        }
        if transform_changed {
            self.semantics_geometry_changed(Some(id));
        }
        if measure_changed {
            self.touch_measure(id)?;
        }
        if paints_inside_owner
            && let Some(cell) = self.list_cell_ancestor(id)
            && self.queue_list_cell_picture_patch(cell)
        {
            self.stage_repaint(id, super::RepaintReason::STYLE_PAINT);
            self.dirty_picture(cell);
            return Ok(());
        }
        if !topology_changed && !text_changed && !image_changed {
            let patched = if transform_changed {
                !paint_changed && self.update_transform_slot(id)
            } else if clip_path_inset_only {
                !picture_changed
                    && non_clip_layer_effects_same
                    && old_alpha == next.paint.alpha
                    && self.update_clip_path_slot(id)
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

    fn cancel_transition_motions(&mut self, id: NodeId) {
        self.motion
            .remove_motions_where(crate::motion::MotionEndReason::Cancelled, |motion| {
                motion.node == id && motion.origin == super::MotionOrigin::Transition
            });
    }

    fn has_transition_motion(&self, id: NodeId, prop: AnimProp) -> bool {
        self.motion.motions.iter().any(|motion| {
            motion.node == id
                && motion.origin == super::MotionOrigin::Transition
                && motion.prop.conflicts(prop)
        })
    }

    fn cancel_transition_prop(&mut self, id: NodeId, prop: AnimProp) {
        self.motion
            .remove_motions_where(crate::motion::MotionEndReason::Cancelled, |motion| {
                motion.node == id
                    && motion.origin == super::MotionOrigin::Transition
                    && motion.prop.conflicts(prop)
            });
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "drives a single transitioned scalar property with restore closure"
    )]
    fn drive_scalar_transition(
        &mut self,
        id: NodeId,
        spec: &Transition,
        group: u8,
        anim_prop: AnimProp,
        old_v: f32,
        new_v: f32,
        live_v: f32,
        out: &mut Presentation,
        restore: fn(&mut Presentation, f32),
    ) {
        if (old_v - new_v).abs() > 1e-4 {
            if spec.properties.has(group) && spec.run_ms() > 0.0 && (live_v - new_v).abs() > 1e-4 {
                self.start_motion_entry(
                    id,
                    anim_prop,
                    transition_curve(spec, anim_prop, live_v, new_v),
                    f64::from(spec.delay),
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
        spec: &Transition,
        live: &Presentation,
    ) {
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
            TransitionProps::OPACITY,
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
            TransitionProps::SHAPE,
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
            TransitionProps::TRANSFORM,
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
            TransitionProps::TRANSFORM,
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
            TransitionProps::TRANSFORM,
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
            TransitionProps::TRANSFORM,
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
            TransitionProps::TRANSFORM,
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
            if spec.properties.has(TransitionProps::COLORS) && spec.run_ms() > 0.0 && from != to {
                self.start_color_transition(id, AnimProp::BackgroundColor, from, to, spec);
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
            if spec.properties.has(TransitionProps::COLORS) && spec.run_ms() > 0.0 && from != to {
                self.start_color_transition(id, AnimProp::BorderColor, from, to, spec);
                out.paint.borders.colors = live.paint.borders.colors;
            } else {
                self.cancel_transition_prop(id, AnimProp::BorderColor);
            }
        } else if self.has_transition_motion(id, AnimProp::BorderColor) {
            out.paint.borders.colors = live.paint.borders.colors;
        }

        if let (Some(pt), Some(nt), Some(lt)) = (&prev.text, &next.text, &live.text) {
            if pt.color != nt.color {
                if spec.properties.has(TransitionProps::COLORS)
                    && spec.run_ms() > 0.0
                    && lt.color != nt.color
                {
                    self.start_color_transition(id, AnimProp::Color, lt.color, nt.color, spec);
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

    fn start_color_transition(
        &mut self,
        id: NodeId,
        prop: AnimProp,
        from: [u8; 4],
        to: [u8; 4],
        spec: &Transition,
    ) {
        let endpoints = (
            crate::scene::srgb_bytes_to_linear(from),
            crate::scene::srgb_bytes_to_linear(to),
        );
        self.start_motion_entry(
            id,
            prop,
            transition_curve(spec, prop, 0.0, 1.0),
            f64::from(spec.delay),
            super::MotionOrigin::Transition,
            Some(endpoints),
        );
    }

    pub(super) fn settle_style_motion(&mut self, id: NodeId, prop: AnimProp) {
        if (is_transform(prop)
            || matches!(
                prop,
                AnimProp::Opacity
                    | AnimProp::BorderRadius
                    | AnimProp::BackgroundColor
                    | AnimProp::BorderColor
                    | AnimProp::Color
            ))
            && let Ok(slot) = self.style_slot(id)
        {
            let motion = &mut slot.cold_mut().motion;
            motion.retain(|old| !old.conflicts(prop));
            motion.push(prop);
        }
    }

    pub(super) fn restore_authored_motion_prop(&mut self, id: NodeId, prop: AnimProp) {
        let Ok(node) = self.node(id) else { return };
        let Some(authored) = self
            .style
            .nodes
            .get(id.index)
            .and_then(|slot| slot.authored())
        else {
            return;
        };
        let mut restored = Presentation::capture(node);
        restored.preserve_channel(authored, prop);
        let _ = self.apply_presentation(id, &restored);
    }
}

fn transition_curve(
    spec: &Transition,
    prop: AnimProp,
    from: f32,
    to: f32,
) -> Box<dyn crate::motion::Simulation> {
    use crate::motion::{Easing, RestThreshold, Spring, Tween};
    match spec.timing_function() {
        TimingFunction::Spring(spring) => Box::new(Spring::from_params(
            from,
            spring.velocity.unwrap_or_default(),
            to,
            spring.stiffness,
            spring.damping,
            spring.mass,
            RestThreshold::for_prop(prop),
        )),
        TimingFunction::CubicBezier(points) => Box::new(Tween {
            from,
            to,
            duration_ms: f64::from(spec.duration),
            easing: Easing::CubicBezier(points),
        }),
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

fn position_bits(index: usize, prev_none: bool, next_none: bool) -> u8 {
    let mut bits = if index.is_multiple_of(2) {
        position::ODD
    } else {
        position::EVEN
    };
    if prev_none {
        bits |= position::FIRST;
    }
    if next_none {
        bits |= position::LAST;
    }
    if prev_none && next_none {
        bits |= position::ONLY;
    }
    bits
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{scene, text::MonoShaper};
    use style::{
        StyleValue::{Bool, Number, Str},
        theme_vars,
    };

    #[test]
    fn cached_classes_preserve_view_scroll_and_stack_layout() -> Result<(), Error> {
        let mut tree = Tree::new(MonoShaper::default());
        let root = tree.view()?;
        let view = tree.view()?;
        let another = tree.view()?;
        let flex = tree.view()?;
        let stack = tree.stack()?;
        let scroll = tree.scroll()?;
        for node in [view, another, stack, scroll] {
            tree.add_child(root, node)?;
            tree.set_class_str(node, "w-10 bg-red-500")?;
        }
        tree.add_child(root, flex)?;
        tree.set_class_str(flex, "flex")?;
        tree.flush_styles()?;
        assert!(Rc::ptr_eq(
            tree.node(view)?.style(),
            tree.node(another)?.style()
        ));
        assert_eq!(
            tree.node(view)?.style().flex_direction,
            taffy::FlexDirection::Column
        );
        assert_eq!(
            tree.node(flex)?.style().flex_direction,
            taffy::FlexDirection::Row
        );
        assert_eq!(tree.node(stack)?.style().display, Display::Grid);
        assert_eq!(tree.node(scroll)?.style().display, Display::Grid);
        assert!(!Rc::ptr_eq(
            tree.node(stack)?.style(),
            tree.node(scroll)?.style()
        ));
        Ok(())
    }

    #[test]
    fn paint_only_projection_preserves_layout_and_updates_retained_paint() -> Result<(), Error> {
        let mut tree = Tree::new(MonoShaper::default());
        let root = tree.view()?;
        let card = tree.sized(60.0, 30.0)?;
        tree.add_child(root, card)?;
        tree.set_class_str(card, "bg-red-500")?;
        tree.layout()?;
        tree.record_layers()?;
        let before = tree.rect(card)?;
        let initial_color = tree.color(card)?;
        let passes = tree.layout_passes();

        tree.set_class_str(card, "bg-blue-500")?;
        tree.layout()?;
        assert_eq!(tree.layout_passes(), passes);
        assert_eq!(tree.rect(card)?, before);
        assert_ne!(tree.color(card)?, initial_color);
        tree.record_layers()?;
        tree.assert_full_scene_matches()?;

        tree.set_class_str(card, "w-24 bg-blue-500")?;
        tree.layout()?;
        assert!(tree.layout_passes() > passes);
        assert_eq!(tree.rect(card)?.w, 96.0);
        Ok(())
    }

    #[test]
    fn projection_keeps_scene_effects_and_inherited_italic() -> Result<(), Error> {
        let mut tree = Tree::new(MonoShaper::default());
        let root = tree.view()?;
        let card = tree.sized(120.0, 50.0)?;
        let label = tree.text("sample", 16.0, [0, 0, 0, 255])?;
        tree.add_child(root, card)?;
        tree.add_child(card, label)?;
        tree.set_inline_style(
            card,
            Some(StylePatch::parse([
                ("borderRadius", Number(10.0)),
                ("cornerSmoothing", Bool(true)),
                ("boxShadow", Str("1px 2px 8px #123, inset 0 0 5px #fff")),
                ("filter", Str("contrast(120%) invert(0.2) blur(4px)")),
                ("backdropFilter", Str("blur(6px)")),
                (
                    "backgroundImage",
                    Str("linear-gradient(45deg in oklab, red, blue)"),
                ),
                ("mixBlendMode", Str("multiply")),
                ("translate", Str("50% 0")),
                ("fontStyle", Str("italic")),
                ("color", Str("color-mix(in srgb, red, blue)")),
            ])?),
        )?;
        tree.layout()?;
        let card = tree.node(card)?;
        let paint = card.paint_props().unwrap();
        assert_eq!(paint.corner_curve, 5.0);
        assert_eq!(paint.box_shadows.len(), 2);
        assert!(!paint.box_shadows[0].inset);
        assert_eq!(paint.box_shadows[0].blur_sigma, 4.0);
        assert!(paint.box_shadows[1].inset);
        assert_eq!(paint.box_shadows[1].blur_sigma, 2.5);
        assert_eq!(paint.blur, 4.0);
        assert_eq!(paint.backdrop, 6.0);
        assert!(paint.color_filter.is_some());
        assert_eq!(paint.blend, scene::BlendMode::Multiply);
        assert!(
            matches!(&paint.gradient, Some(scene::Gradient::Linear { stops, .. }) if stops.len() > 2)
        );
        assert_eq!(card.transform().translate_x, 60.0);
        let label = tree.node(label)?.text().unwrap();
        assert_eq!(label.style.slant, scene::FontSlant::Italic);
        assert_eq!(label.color, [128, 0, 128, 255]);
        Ok(())
    }

    #[test]
    fn spring_timing_drives_the_scene_transform() -> Result<(), Error> {
        let mut tree = Tree::new(MonoShaper::default());
        let root = tree.view()?;
        let child = tree.sized(20.0, 20.0)?;
        tree.add_child(root, child)?;
        let patch = |offset| {
            StylePatch::parse([
                ("translate", Number(offset)),
                ("transitionProperty", Str("transform")),
                ("transitionTimingFunction", Str("spring(170, 26, 1)")),
            ])
        };
        tree.set_inline_style(child, Some(patch(0.0)?))?;
        tree.layout()?;
        tree.set_inline_style(child, Some(patch(100.0)?))?;
        tree.flush_styles()?;
        assert!(tree.motion_active());
        tree.tick_motions(100.0);
        assert!((0.0..100.0).contains(&tree.node(child)?.transform().translate_x));
        tree.finish_motions();
        assert_eq!(tree.node(child)?.transform().translate_x, 100.0);
        assert!(!tree.needs_layout());
        Ok(())
    }

    #[test]
    fn removing_transition_projects_the_new_value_and_stops_the_clock() -> Result<(), Error> {
        let mut tree = Tree::new(MonoShaper::default());
        let root = tree.view()?;
        let child = tree.sized(20.0, 20.0)?;
        tree.add_child(root, child)?;
        tree.set_class_str(child, "translate-x-0 transition-transform duration-500")?;
        tree.flush_styles()?;
        tree.set_class_str(child, "translate-x-10 transition-transform duration-500")?;
        tree.flush_styles()?;
        assert!(tree.motion_active());

        tree.set_class_str(child, "translate-x-4")?;
        tree.flush_styles()?;
        assert!(!tree.motion_active());
        tree.tick_motions(100.0);
        assert_eq!(tree.node(child)?.transform().translate_x, 16.0);
        Ok(())
    }

    #[test]
    fn theme_and_state_patches_restyle_without_layout() -> Result<(), Error> {
        let mut tree = Tree::new(MonoShaper::default());
        let root = tree.view()?;
        let child = tree.sized(40.0, 40.0)?;
        tree.add_child(root, child)?;
        tree.set_class_str(child, "bg-primary")?;
        tree.set_state_style(
            child,
            StateStyle::Checked,
            Some(StylePatch::parse([("backgroundColor", Str("#f00"))])?),
        )?;
        tree.layout()?;

        let tokens = theme_vars::tokens_of(Some(
            r##"{"cssVars":{
            "light":{"primary":"#abc"},"dark":{"primary":"#def"}
        }}"##,
        ))
        .unwrap();
        tree.set_theme_tokens(&tokens);
        tree.set_dark(true);
        tree.flush_styles()?;
        assert_eq!(tree.color(child)?, Some([221, 238, 255, 255]));
        tree.set_node_state(child, NodeState::CHECKED)?;
        tree.flush_styles()?;
        assert_eq!(tree.color(child)?, Some([255, 0, 0, 255]));
        tree.set_node_state(child, NodeState::empty())?;
        tree.set_state_style(
            child,
            StateStyle::Hover,
            Some(StylePatch::parse([("backgroundColor", Str("#00f"))])?),
        )?;
        tree.set_state_bit(child, NodeState::HOVERED, true);
        tree.flush_styles()?;
        assert_eq!(tree.color(child)?, Some([0, 0, 255, 255]));
        tree.set_node_state(child, NodeState::DISABLED)?;
        tree.flush_styles()?;
        assert_eq!(tree.color(child)?, Some([221, 238, 255, 255]));
        assert!(!tree.needs_layout());
        Ok(())
    }

    #[test]
    fn clear_classes_override_initial_border_outline_and_clip() -> Result<(), Error> {
        let mut tree = Tree::new(MonoShaper::default());
        let node = tree.clip(4.0)?;
        tree.set_stroke(node, 2.0, [0, 0, 0, 255])?;
        tree.node_mut(node)?.write_paint(|paint| {
            paint.outline_width = 3.0;
            paint.outline_color = [0, 0, 0, 255];
        });
        tree.set_class_str(node, "bg-white")?;
        tree.flush_styles()?;

        let initial = tree.node(node)?;
        assert_eq!(initial.borders().widths, [2.0; 4]);
        assert_eq!(initial.paint_props().unwrap().outline_width, 3.0);
        assert!(initial.paint_flags().contains(PaintFlags::CLIP));

        tree.set_class_str(node, "bg-white border-0 outline-none overflow-visible")?;
        tree.flush_styles()?;
        let cleared = tree.node(node)?;
        assert!(cleared.borders().is_empty());
        assert_eq!(cleared.paint_props().unwrap().outline_width, 0.0);
        assert!(!cleared.paint_flags().contains(PaintFlags::CLIP));
        Ok(())
    }

    #[test]
    fn mixed_3d_transform_preserves_2d_translation() -> Result<(), Error> {
        let mut tree = Tree::new(MonoShaper::default());
        let node = tree.sized(80.0, 40.0)?;
        tree.set_tailwind_theme(Theme::from_json(r#"{"spacing": 1}"#).expect("one-point spacing"));
        tree.set_class_str(node, "rotate-x-45 translate-x-4")?;
        tree.layout()?;
        assert_eq!(tree.node(node)?.transform().translate_x, 4.0);
        Ok(())
    }

    #[test]
    fn bulk_attach_resolves_positional_styles_for_every_child() -> Result<(), Error> {
        let mut tree = Tree::new(MonoShaper::default());
        let root = tree.view()?;
        let children = (0..200)
            .map(|_| {
                let child = tree.view()?;
                tree.set_class_str(child, "odd:bg-[#111111] even:bg-[#222222]")?;
                Ok(child)
            })
            .collect::<Result<Vec<_>, Error>>()?;
        tree.reconcile_range(root, &[], &children, None)?;
        tree.flush_styles()?;
        for (index, child) in children.into_iter().enumerate() {
            let shade = if index.is_multiple_of(2) { 0x11 } else { 0x22 };
            assert_eq!(
                tree.color(child)?,
                Some([shade, shade, shade, 255]),
                "child {index}"
            );
        }
        Ok(())
    }

    #[test]
    fn hovered_styles_share_cache_entries_inside_scroll_and_stack() -> Result<(), Error> {
        let mut tree = Tree::new(MonoShaper::default());
        let root = tree.view()?;
        let scroll = tree.scroll()?;
        let stack = tree.stack()?;
        for parent in [scroll, stack] {
            tree.add_child(root, parent)?;
            // A direct grid item has an adjusted layout preset of its own.
            let content = tree.view()?;
            tree.add_child(parent, content)?;
            let first = tree.view()?;
            let second = tree.view()?;
            for child in [first, second] {
                tree.add_child(content, child)?;
                tree.set_class_str(child, "bg-black hover:bg-white")?;
            }
            tree.flush_styles()?;

            tree.set_state_bit(first, NodeState::HOVERED, true);
            tree.flush_styles()?;
            let cached = Rc::clone(
                tree.style
                    .nodes
                    .get(first.index)
                    .and_then(|slot| slot.resolved.as_ref())
                    .ok_or(Error::UnknownNode)?,
            );
            tree.set_state_bit(first, NodeState::HOVERED, false);
            tree.set_state_bit(second, NodeState::HOVERED, true);
            tree.flush_styles()?;

            let resolved = tree
                .style
                .nodes
                .get(second.index)
                .and_then(|slot| slot.resolved.as_ref())
                .ok_or(Error::UnknownNode)?;
            assert!(
                Rc::ptr_eq(&cached, resolved),
                "cache miss in {:?}",
                tree.node(parent)?.kind()
            );
            assert_eq!(tree.color(first)?, Some([0, 0, 0, 255]));
            assert_eq!(tree.color(second)?, Some([255, 255, 255, 255]));
        }
        Ok(())
    }

    #[test]
    fn positional_single_inserts_scale_linearly() -> Result<(), Error> {
        let mut tree = Tree::new(MonoShaper::default());
        let root = tree.view()?;
        let list = tree.view()?;
        tree.add_child(root, list)?;
        let count = 1000usize;
        let mut children = Vec::with_capacity(count);
        let classes = "odd:bg-black even:bg-white first:border-t-2 last:border-b-4";
        for _ in 0..count {
            let child = tree.sized(20.0, 20.0)?;
            tree.add_child(list, child)?;
            tree.set_class_str(child, classes)?;
            children.push(child);
        }
        tree.flush_styles()?;
        let initial_resolves = tree.take_style_resolves();
        assert_eq!(
            initial_resolves, 1000,
            "expected one linear style resolve per mounted child, got {initial_resolves}"
        );

        let extra = tree.sized(20.0, 20.0)?;
        tree.add_child(list, extra)?;
        tree.set_class_str(extra, classes)?;
        tree.flush_styles()?;
        let resolves = tree.take_style_resolves();
        assert_eq!(
            resolves, 2,
            "expected only previous-last and new-last resolves, got {resolves}"
        );
        assert_eq!(tree.color(children[0])?, Some([0, 0, 0, 255]));
        assert_eq!(
            tree.node(children[0])?.borders().widths,
            [2.0, 0.0, 0.0, 0.0]
        );
        assert_eq!(tree.color(children[1])?, Some([255, 255, 255, 255]));
        assert_eq!(tree.node(children[1])?.borders().widths, [0.0; 4]);
        assert_eq!(
            tree.color(*children.last().unwrap())?,
            Some([255, 255, 255, 255])
        );
        assert_eq!(
            tree.node(*children.last().unwrap())?.borders().widths,
            [0.0; 4]
        );
        assert_eq!(tree.color(extra)?, Some([0, 0, 0, 255]));
        assert_eq!(tree.node(extra)?.borders().widths, [0.0, 0.0, 4.0, 0.0]);

        // Verify space-* parents still apply spacing to inserted children.
        let spaced = tree.column(0.0)?;
        tree.add_child(root, spaced)?;
        tree.set_class_str(spaced, "space-y-4")?;
        let first = tree.sized(20.0, 20.0)?;
        let second = tree.sized(20.0, 20.0)?;
        tree.add_child(spaced, first)?;
        tree.add_child(spaced, second)?;
        tree.layout()?;
        assert_eq!(tree.node(second)?.y(), 36.0);
        Ok(())
    }

    #[test]
    fn outline_overflow_and_non_finite_width_emit_no_command() -> Result<(), Error> {
        let count_outlines = |list: &scene::DrawList| {
            list.commands
                .iter()
                .filter(|cmd| match cmd {
                    scene::Command::Rect {
                        stroke_width,
                        color,
                        ..
                    } => *stroke_width > 0.0 && *color == [0; 4],
                    scene::Command::ShapedRect { paint, .. } => {
                        paint.stroke_width > 0.0 && paint.color == [0; 4]
                    }
                    _ => false,
                })
                .count()
        };

        for bad_width in [f32::MAX, f32::INFINITY, f32::NAN] {
            let mut tree = Tree::new(MonoShaper::default());
            let node = tree.sized(40.0, 20.0)?;
            tree.layout()?;
            tree.node_mut(node)?.write_paint(|paint| {
                paint.outline_width = bad_width;
                paint.outline_color = [255, 0, 0, 255];
            });
            assert_eq!(
                count_outlines(&tree.record()?),
                0,
                "width {bad_width:?} should emit no outline command"
            );
        }
        Ok(())
    }

    #[test]
    fn outset_outline_is_not_culled_by_ancestor_clip() -> Result<(), Error> {
        let mut tree = Tree::new(MonoShaper::default());
        let root = tree.view()?;
        let owner = tree.view()?;
        tree.set_picture_owner(owner, true)?;
        let viewport = tree.row(0.0)?;
        tree.set_size(viewport, 100.0, 100.0)?;
        tree.set_class_str(viewport, "overflow-hidden")?;
        let spacer = tree.sized(102.0, 20.0)?;
        let child = tree.sized(20.0, 20.0)?;
        tree.add_child(root, owner)?;
        tree.add_child(owner, viewport)?;
        tree.add_child(viewport, spacer)?;
        tree.add_child(viewport, child)?;
        tree.layout()?;
        tree.node_mut(child)?.write_paint(|paint| {
            paint.outline_width = 4.0;
            paint.outline_color = [255, 0, 0, 255];
        });
        tree.record_layers()?;
        let has_outline = tree.layer_tree().pictures.iter().any(|picture| {
            picture.commands().iter().any(|cmd| {
                matches!(
                    cmd,
                    scene::Command::Rect {
                        x,
                        stroke_width,
                        color,
                        ..
                    } if *stroke_width == 4.0 && *color == [0; 4] && (*x - 98.0).abs() < 1e-4
                )
            })
        });
        assert!(
            has_outline,
            "outset outline intersecting clip should not be culled: {:?}",
            tree.layer_tree().pictures
        );
        Ok(())
    }

    #[test]
    fn retained_paint_slot_radius_change_refreshes_outline_corners() -> Result<(), Error> {
        let mut tree = Tree::new(MonoShaper::default());
        let root = tree.view()?;
        let card = tree.sized(60.0, 30.0)?;
        tree.add_child(root, card)?;
        tree.set_class_str(card, "bg-red-500 outline-2 rounded-[4px]")?;
        tree.layout()?;
        tree.record_layers()?;

        // Arm the node's PaintSlot on a color mutation, then mutate corner radius.
        tree.set_class_str(card, "bg-blue-500 outline-2 rounded-[4px]")?;
        tree.record_layers()?;
        tree.set_class_str(card, "bg-blue-500 outline-2 rounded-[10px]")?;
        tree.record_layers()?;
        tree.assert_full_scene_matches()
    }

    #[test]
    fn lazy_inheritance_propagates_text_through_unstyled_containers() -> Result<(), Error> {
        let mut tree = Tree::new(MonoShaper::default());
        let root = tree.view()?;
        let styled = tree.view()?;
        let mid1 = tree.view()?;
        let mid2 = tree.view()?;
        let text = tree.text("hello", 16.0, [0, 0, 0, 255])?;
        tree.add_child(root, styled)?;
        tree.add_child(styled, mid1)?;
        tree.add_child(mid1, mid2)?;
        tree.add_child(mid2, text)?;

        tree.set_class_str(styled, "text-red-500 text-2xl font-bold")?;
        tree.flush_styles()?;

        assert!(tree.style.nodes.get(mid1.index).is_none());
        assert!(tree.style.nodes.get(mid2.index).is_none());
        let t = tree.node(text)?.text().unwrap();
        assert_eq!(t.color, [251, 44, 54, 255]);
        assert_eq!(t.font_size, 24.0);
        assert_eq!(t.style.weight, 700);

        tree.set_class_str(styled, "text-white text-xs")?;
        tree.flush_styles()?;
        assert!(tree.style.nodes.get(mid1.index).is_none());
        assert!(tree.style.nodes.get(mid2.index).is_none());
        let t = tree.node(text)?.text().unwrap();
        assert_eq!(t.color, [255, 255, 255, 255]);
        assert_eq!(t.font_size, 12.0);
        assert_eq!(t.style.weight, 400);
        Ok(())
    }

    #[test]
    fn lazy_inheritance_propagates_and_reverts_rtl_through_unstyled_containers() -> Result<(), Error>
    {
        let mut tree = Tree::new(MonoShaper::default());
        let root = tree.view()?;
        let ancestor = tree.view()?;
        let mid1 = tree.view()?;
        let mid2 = tree.view()?;
        let text = tree.text("rtl", 14.0, [0, 0, 0, 255])?;
        tree.add_child(root, ancestor)?;
        tree.add_child(ancestor, mid1)?;
        tree.add_child(mid1, mid2)?;
        tree.add_child(mid2, text)?;

        tree.set_inline_style(
            ancestor,
            Some(StylePatch::parse([("direction", Str("rtl"))])?),
        )?;
        tree.flush_styles()?;
        assert!(tree.style.nodes.get(mid1.index).is_none());
        assert!(tree.style.nodes.get(mid2.index).is_none());
        assert_eq!(tree.node(mid1)?.style().direction, taffy::Direction::Rtl);
        assert_eq!(tree.node(mid2)?.style().direction, taffy::Direction::Rtl);
        assert_eq!(tree.node(text)?.style().direction, taffy::Direction::Rtl);
        assert!(tree.node(text)?.text().unwrap().style.direction_rtl);

        tree.set_inline_style(
            ancestor,
            Some(StylePatch::parse([("direction", Str("ltr"))])?),
        )?;
        tree.flush_styles()?;
        assert!(tree.style.nodes.get(mid1.index).is_none());
        assert!(tree.style.nodes.get(mid2.index).is_none());
        assert_eq!(tree.node(mid1)?.style().direction, taffy::Direction::Ltr);
        assert_eq!(tree.node(mid2)?.style().direction, taffy::Direction::Ltr);
        assert_eq!(tree.node(text)?.style().direction, taffy::Direction::Ltr);
        assert!(!tree.node(text)?.text().unwrap().style.direction_rtl);
        Ok(())
    }

    #[test]
    fn dynamic_reparenting_of_unstyled_subtree_updates_inherited_text_and_rtl() -> Result<(), Error>
    {
        let mut tree = Tree::new(MonoShaper::default());
        let root = tree.view()?;
        let styled = tree.view()?;
        let plain_host = tree.view()?;
        tree.set_class_str(styled, "text-red-500")?;
        tree.set_inline_style(
            styled,
            Some(StylePatch::parse([("direction", Str("rtl"))])?),
        )?;
        tree.add_child(root, styled)?;
        tree.add_child(root, plain_host)?;

        let subtree = tree.view()?;
        let text = tree.text("moved", 14.0, [0, 0, 0, 255])?;
        tree.add_child(subtree, text)?;
        tree.add_child(plain_host, subtree)?;
        tree.flush_styles()?;
        assert!(!tree.node(text)?.text().unwrap().style.direction_rtl);
        assert_eq!(tree.node(text)?.text().unwrap().color, [0, 0, 0, 255]);

        // Move unstyled subtree under styled RTL+red ancestor.
        tree.add_child(styled, subtree)?;
        tree.flush_styles()?;
        assert!(tree.style.nodes.get(subtree.index).is_none());
        assert_eq!(tree.node(subtree)?.style().direction, taffy::Direction::Rtl);
        assert!(tree.node(text)?.text().unwrap().style.direction_rtl);
        assert_eq!(tree.node(text)?.text().unwrap().color, [251, 44, 54, 255]);

        // Move back under plain LTR host.
        tree.add_child(plain_host, subtree)?;
        tree.flush_styles()?;
        assert_eq!(tree.node(subtree)?.style().direction, taffy::Direction::Ltr);
        assert!(!tree.node(text)?.text().unwrap().style.direction_rtl);
        assert_eq!(tree.node(text)?.text().unwrap().color, [0, 0, 0, 255]);
        Ok(())
    }
}
