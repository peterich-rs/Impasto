//! Per-node declarations and their projection into layout and scene state.

mod projection;
mod resolve;
#[cfg(test)]
mod tests;
mod transitions;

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
use transitions::position_bits;

use super::{
    Gesture, MotionOrigin, NodeId, NodeState, RepaintReason, Tree,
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

    pub(in crate::tree) fn has_pointer_style(&self, id: NodeId, states: NodeState) -> bool {
        self.nodes.get(id.index).is_some_and(|slot| {
            slot.tracked_states() & states.bits() != 0
                || slot
                    .class_list
                    .as_ref()
                    .is_some_and(|list| !list.groups().is_empty())
        }) || self.groups.contains_key(&id)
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

    pub fn node_state(&self, id: NodeId) -> Result<NodeState, Error> {
        Ok(self.node(id)?.state())
    }

    pub(super) fn has_pointer_style(&self, id: NodeId, states: NodeState) -> bool {
        self.style.has_pointer_style(id, states)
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
