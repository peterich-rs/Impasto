//! Walk a laid-out tree into a semantics update.

use rustc_hash::FxHashSet;

use super::hit::Affine;
use super::node::{Kind, PaintFlags};
use super::{NodeId, Rect, Tree};
use crate::semantics::{
    SemanticsActions, SemanticsFlags, SemanticsId, SemanticsMode, SemanticsNode, SemanticsOp,
    SemanticsPatch, SemanticsRole, SemanticsUpdate,
};

struct CachedSemantics {
    node: SemanticsNode,
    seen: u64,
}

/// Owned semantics cache, dirty tracking, and accessibility/autofill mode state.
pub(super) struct SemanticsEngine {
    /// Last semantics nodes. A clean node reuses its strings.
    cache: rustc_hash::FxHashMap<SemanticsId, CachedSemantics>,
    generation: u64,
    mode_seen: SemanticsMode,
    autofill_seen: bool,
    dirty: Vec<NodeId>,
    dirty_subtrees: Vec<NodeId>,
    order: Vec<SemanticsId>,
    /// Hint or structure changed. The next patch walks the whole tree.
    full: bool,
    enabled: bool,
    autofill_enabled: bool,
    autofill_nodes: FxHashSet<NodeId>,
    /// Scroll nodes whose offset changed since the last full semantics walk.
    scroll_dirty: Vec<NodeId>,
}

impl SemanticsEngine {
    pub(super) fn new() -> Self {
        Self {
            cache: rustc_hash::FxHashMap::default(),
            generation: 0,
            mode_seen: SemanticsMode::Off,
            autofill_seen: false,
            dirty: Vec::new(),
            dirty_subtrees: Vec::new(),
            order: Vec::new(),
            full: false,
            enabled: false,
            autofill_enabled: false,
            autofill_nodes: FxHashSet::default(),
            scroll_dirty: Vec::new(),
        }
    }

    fn mode(&self) -> SemanticsMode {
        if self.enabled {
            SemanticsMode::Full
        } else if self.autofill_enabled && !self.autofill_nodes.is_empty() {
            SemanticsMode::AutofillOnly
        } else {
            SemanticsMode::Off
        }
    }

    fn publishes(&self) -> bool {
        self.mode() != SemanticsMode::Off
    }

    fn pending(&self) -> bool {
        self.mode_seen != self.mode()
            || (self.publishes()
                && (self.full
                    || !self.dirty.is_empty()
                    || !self.dirty_subtrees.is_empty()
                    || !self.scroll_dirty.is_empty()))
    }

    fn enabled(&self) -> bool {
        self.enabled
    }

    fn set_enabled(&mut self, enabled: bool) {
        if self.enabled != enabled {
            self.enabled = enabled;
            self.full = true;
        }
    }

    fn autofill_enabled(&self) -> bool {
        self.autofill_enabled
    }

    fn set_autofill_enabled(&mut self, enabled: bool) {
        if self.autofill_enabled != enabled {
            self.autofill_enabled = enabled;
            self.full = true;
        }
    }

    fn count(&self) -> u32 {
        crate::cast::u32_from_usize(self.cache.len())
    }

    fn mark_geometry_changed(&mut self, subtree: Option<NodeId>) {
        if !self.publishes() {
            return;
        }
        if let Some(id) = subtree {
            self.dirty_subtrees.push(id);
        } else {
            self.full = true;
        }
    }

    pub(super) fn mark_scroll_changed(&mut self, id: NodeId) {
        if self.publishes() {
            self.scroll_dirty.push(id);
        }
    }

    fn mark_full(&mut self) {
        self.full = true;
    }

    pub(super) fn remove_autofill_node(&mut self, id: &NodeId) {
        self.autofill_nodes.remove(id);
    }
}

#[derive(Clone, Copy)]
struct SemanticsGeometry {
    origin: (f32, f32),
    scroll: (f32, f32),
    transform: Option<Affine>,
    clip: Option<Rect>,
}

impl SemanticsGeometry {
    fn root(tree: &Tree) -> Self {
        Self {
            origin: tree.viewport.origin(),
            scroll: (0.0, 0.0),
            transform: None,
            clip: None,
        }
    }

    fn before(tree: &Tree, id: NodeId) -> Option<Self> {
        let parent = tree.get(id)?.parent();
        match parent {
            Some(parent) => {
                let (rect, next) = Self::before(tree, parent)?.enter(tree, parent)?;
                tree.semantics_first_child(parent, rect)?;
                Some(next)
            }
            None => Some(Self::root(tree)),
        }
    }

    fn enter(mut self, tree: &Tree, id: NodeId) -> Option<(Rect, Self)> {
        let node = tree.get(id).filter(|node| !node.hidden_from_semantics())?;
        self.origin.0 += node.x();
        self.origin.1 += node.y();
        let x = self.origin.0 - self.scroll.0;
        let y = self.origin.1 - self.scroll.1;
        if let Some(geom) =
            super::scroll::effective_transform(&tree.store, &tree.layout, &tree.motion, id)
                .filter(|geom| !geom.is_identity())
        {
            let geom = geom.placed(x, y, node.w(), node.h());
            let matrix = Affine::paint(
                geom.translate_x,
                geom.translate_y,
                geom.rotate_rad,
                geom.scale_x,
                geom.scale_y,
            );
            self.transform = Some(self.transform.map_or(matrix, |outer| outer.around(matrix)));
        }
        let raw = if let Some(matrix) = self.transform {
            let (mut left, mut top) = matrix.apply(x, y);
            let (mut right, mut bottom) = (left, top);
            for (x, y) in [
                (x + node.w(), y),
                (x, y + node.h()),
                (x + node.w(), y + node.h()),
            ] {
                let (x, y) = matrix.apply(x, y);
                left = left.min(x);
                top = top.min(y);
                right = right.max(x);
                bottom = bottom.max(y);
            }
            Rect {
                x: left,
                y: top,
                w: right - left,
                h: bottom - top,
            }
        } else {
            Rect {
                x,
                y,
                w: node.w(),
                h: node.h(),
            }
        };
        let visible = self.clip.map_or(raw, |clip| {
            let x = raw.x.max(clip.x);
            let y = raw.y.max(clip.y);
            Rect {
                x,
                y,
                w: ((raw.x + raw.w).min(clip.x + clip.w) - x).max(0.0),
                h: ((raw.y + raw.h).min(clip.y + clip.h) - y).max(0.0),
            }
        });
        if node.is_scroll() || node.paint_flags().contains(PaintFlags::CLIP) {
            self.clip = Some(visible);
        }
        if node.is_scroll() {
            let scroll = node.scroll_paint();
            if let Some(outer) = self.transform {
                let shift = Affine::paint(-scroll.0, -scroll.1, 0.0, 1.0, 1.0);
                self.transform = Some(outer.around(shift));
            } else {
                self.scroll.0 += scroll.0;
                self.scroll.1 += scroll.1;
            }
        }
        Some((visible, self))
    }
}

struct Snapshot<'a> {
    pointer: bool,
    role: SemanticsRole,
    text: &'a str,
    hint_label: Option<&'a str>,
    value: Option<&'a str>,
    selection: Option<(u32, u32)>,
    description: Option<&'a str>,
    autofill: Option<&'a crate::semantics::AutofillField>,
    live: crate::semantics::LiveRegion,
    scroll_content: Option<(f32, f32)>,
    actions: SemanticsActions,
    flags: SemanticsFlags,
    scroll: Option<(f32, f32)>,
}

impl Tree {
    pub fn semantics_pending(&self) -> bool {
        self.semantics.pending()
    }

    /// One node per laid-out scene node. `None` before the first successful layout.
    pub fn semantics(&self) -> Option<SemanticsUpdate> {
        let root = self.store.root?;
        if !self.layout.laid_out {
            return None;
        }
        let mut nodes = Vec::new();
        self.walk_semantics(root, None, SemanticsGeometry::root(self), &mut nodes);
        if nodes.is_empty() {
            return None;
        }
        Some(SemanticsUpdate {
            root: SemanticsId::from_node(root),
            nodes,
        })
    }

    fn walk_semantics(
        &self,
        id: NodeId,
        parent: Option<SemanticsId>,
        geometry: SemanticsGeometry,
        out: &mut Vec<SemanticsNode>,
    ) {
        let Some((rect, next)) = geometry.enter(self, id) else {
            return;
        };
        let Some(node) = self.build_semantics_at(id, parent, rect, false) else {
            return;
        };
        let sid = node.id;
        out.push(node);
        if self.semantics_first_child(id, rect).is_some() {
            self.for_each_logical_child(id, |id| self.walk_semantics(id, Some(sid), next, out));
        }
    }

    fn semantics_snapshot(&self, id: NodeId, autofill_only: bool) -> Option<Snapshot<'_>> {
        let node = self.node(id).ok()?;
        if node.hidden_from_semantics() {
            return None;
        }
        let hint = node.semantics();
        let role = hint
            .and_then(|hint| hint.role)
            .unwrap_or(match node.kind() {
                Kind::Text => SemanticsRole::Text,
                Kind::Image => SemanticsRole::Image,
                Kind::Scroll => SemanticsRole::Scroll,
                Kind::View | Kind::Stack => SemanticsRole::Generic,
            });
        let disabled = node.state().contains(super::NodeState::DISABLED);
        let read_only = hint.is_some_and(|hint| hint.read_only == Some(true));
        let mut actions = SemanticsActions(0);
        if node.is_pointer() && !disabled {
            actions.0 |= SemanticsActions::ACTIVATE;
        }
        if node.is_scroll() {
            actions.0 |= SemanticsActions::SCROLL;
        }
        let mut flags = SemanticsFlags(0);
        if self.store.platform_views.contains(&id) {
            flags.0 |= SemanticsFlags::PLATFORM_VIEW;
        }
        if node.is_focusable() && !disabled {
            flags.0 |= SemanticsFlags::FOCUSABLE;
        }
        if self.interaction.focused() == Some(id) {
            flags.0 |= SemanticsFlags::FOCUSED;
        }
        if disabled {
            flags.0 |= SemanticsFlags::DISABLED;
        }
        let password = hint.is_some_and(|hint| hint.password);
        if password {
            flags.0 |= SemanticsFlags::PASSWORD;
        }
        for (state, flag) in [
            (super::NodeState::CHECKED, SemanticsFlags::CHECKED),
            (super::NodeState::SELECTED, SemanticsFlags::SELECTED),
            (super::NodeState::EXPANDED, SemanticsFlags::EXPANDED),
            (super::NodeState::INVALID, SemanticsFlags::INVALID),
        ] {
            if node.state().contains(state) {
                flags.0 |= flag;
            }
        }
        if read_only {
            flags.0 |= SemanticsFlags::READ_ONLY;
        } else if !disabled && hint.is_some_and(|hint| hint.editable == Some(true)) {
            flags.0 |= SemanticsFlags::EDITABLE;
        }
        let editor = node.text().and_then(|text| text.editor.as_ref());
        let selection = (!password)
            .then(|| {
                hint.and_then(|hint| hint.selection).or_else(|| {
                    let selection = &editor?.value().selection;
                    Some((selection.base, selection.extent))
                })
            })
            .flatten();
        if flags.contains(SemanticsFlags::EDITABLE) {
            actions.0 |= SemanticsActions::SET_TEXT;
            if selection.is_some() {
                actions.0 |= SemanticsActions::SET_SELECTION;
            }
        }
        let scroll = node.is_scroll().then_some(node.scroll_offset());
        let live = hint
            .and_then(|hint| hint.live)
            .unwrap_or(crate::semantics::LiveRegion::Off);
        let scroll_content = (!autofill_only && node.is_scroll())
            .then(|| self.hit_ctx().scroll_content(id))
            .flatten();
        let pointer = node.is_pointer();
        let text = node.text().map_or("", |text| text.utf8.as_ref());
        let autofill = hint
            .filter(|_| {
                self.semantics.autofill_enabled() && flags.contains(SemanticsFlags::EDITABLE)
            })
            .and_then(|hint| hint.autofill.as_ref());
        Some(Snapshot {
            pointer: pointer && !autofill_only,
            role,
            hint_label: hint.and_then(|hint| hint.label.as_deref()),
            value: (!password)
                .then(|| {
                    hint.and_then(|hint| hint.value.as_deref())
                        .or_else(|| editor.map(|editor| editor.value().text.as_str()))
                })
                .flatten(),
            selection,
            description: hint.and_then(|hint| hint.description.as_deref()),
            autofill,
            live,
            scroll_content,
            text,
            actions,
            flags,
            scroll,
        })
    }

    fn focused_caret(&self, id: NodeId) -> Option<u32> {
        if self.interaction.focused() != Some(id) {
            return None;
        }
        Some(
            self.node(id)
                .ok()?
                .text()?
                .editor
                .as_ref()?
                .value()
                .selection
                .extent,
        )
    }

    fn descendant_text(&self, id: NodeId) -> String {
        fn append(tree: &Tree, id: NodeId, output: &mut String) {
            let Some(node) = tree.get(id).filter(|node| !node.hidden_from_semantics()) else {
                return;
            };
            if node.semantics().is_some_and(|hint| hint.password) {
                return;
            }
            if let Some(text) = node.text() {
                if !text.utf8.is_empty() {
                    if !output.is_empty() {
                        output.push(' ');
                    }
                    output.push_str(&text.utf8);
                }
                return;
            }
            tree.for_each_logical_child(id, |id| append(tree, id, output));
        }
        let mut output = String::new();
        append(self, id, &mut output);
        output
    }

    pub fn set_semantics_hidden(&mut self, id: NodeId, hidden: bool) -> Result<(), crate::Error> {
        let mut node = self.node_mut(id)?;
        if node.as_ref().behavior().is_some_and(|b| b.semantics_hidden) != hidden {
            node.behavior_mut().semantics_hidden = hidden;
            self.mark_semantics_chain(id);
        }
        Ok(())
    }

    pub fn set_semantics(
        &mut self,
        id: NodeId,
        hint: crate::semantics::SemanticsHint,
    ) -> Result<(), crate::Error> {
        let supports_autofill = hint.autofill.is_some();
        let mut node = self.node_mut(id)?;
        let was_password = node
            .as_ref()
            .semantics()
            .is_some_and(|prior| prior.password);
        let structural = was_password != hint.password;
        let component = node
            .as_ref()
            .behavior()
            .map(|b| b.component_state)
            .unwrap_or_default();
        let disabled =
            hint.disabled.unwrap_or(false) || component.contains(super::NodeState::DISABLED);
        let checked =
            hint.checked.unwrap_or(false) || component.contains(super::NodeState::CHECKED);
        node.behavior_mut().semantics = Some(hint);
        let autofill_membership = if supports_autofill {
            self.semantics.autofill_nodes.insert(id)
        } else {
            self.semantics.autofill_nodes.remove(&id)
        };
        self.set_state_bit(id, super::NodeState::DISABLED, disabled);
        self.set_state_bit(id, super::NodeState::CHECKED, checked);
        if structural || (autofill_membership && self.semantics.autofill_enabled()) {
            self.mark_semantics_chain(id);
        } else {
            self.mark_semantics_text(id);
        }
        Ok(())
    }

    /// Updates `label` in place when semantics metadata is already attached.
    /// Returns `Ok(true)` if updated in place, or `Ok(false)` if full initialization is needed.
    pub fn update_semantics_label(
        &mut self,
        id: NodeId,
        label: Option<String>,
    ) -> Result<bool, crate::Error> {
        let node = self.node_mut(id)?;
        let idx = node.idx;
        let Some(hint) = node
            .arena
            .behavior
            .get_mut(&idx)
            .and_then(|behavior| behavior.semantics.as_mut())
        else {
            return Ok(false);
        };
        if hint.label != label {
            hint.label = label;
            self.mark_semantics_text(id);
        }
        Ok(true)
    }

    pub(super) fn mark_semantics_chain(&mut self, id: NodeId) {
        if !self.publish_semantics() {
            return;
        }
        self.semantics.mark_full();
        self.mark_semantics_text(id);
    }

    pub(super) fn mark_semantics_text(&mut self, id: NodeId) {
        match self.semantics_mode() {
            SemanticsMode::Off => return,
            SemanticsMode::AutofillOnly if !self.semantics.autofill_nodes.contains(&id) => return,
            _ => {}
        }
        self.queue_semantics(id);
        if self.semantics.enabled() {
            let mut ancestor = self.get(id).and_then(|node| node.parent());
            while let Some(id) = ancestor {
                let Some(node) = self.get(id) else { break };
                ancestor = node.parent();
                if node.is_pointer() && node.semantics().is_none_or(|hint| hint.label.is_none()) {
                    self.queue_semantics(id);
                }
            }
        }
    }

    fn queue_semantics(&mut self, id: NodeId) {
        if let Ok(mut node) = self.node_mut(id)
            && !node.as_ref().semantics_dirty()
        {
            node.set_semantics_dirty(true);
            self.semantics.dirty.push(id);
        }
    }

    pub(super) fn semantics_geometry_changed(&mut self, subtree: Option<NodeId>) {
        self.semantics.mark_geometry_changed(subtree);
    }

    pub fn semantics_enabled(&self) -> bool {
        self.semantics.enabled()
    }

    pub fn autofill_enabled(&self) -> bool {
        self.semantics.autofill_enabled()
    }

    pub fn set_autofill_enabled(&mut self, enabled: bool) {
        self.semantics.set_autofill_enabled(enabled);
    }

    pub fn semantics_count(&self) -> u32 {
        self.semantics.count()
    }

    #[doc(hidden)]
    pub fn semantics_mode(&self) -> SemanticsMode {
        self.semantics.mode()
    }

    pub(super) fn publish_semantics(&self) -> bool {
        self.semantics.publishes()
    }

    /// Hosts with an on-demand accessibility tree can suspend its snapshots.
    pub fn set_semantics_enabled(&mut self, enabled: bool) {
        self.semantics.set_enabled(enabled);
    }

    /// Publish only the fields changed since the previous frame.
    pub fn semantics_patch(&mut self) -> Option<SemanticsPatch> {
        let root = self.store.root?;
        if !self.layout.laid_out {
            return None;
        }
        let mode = self.semantics.mode();
        let mode_changed = mode != self.semantics.mode_seen;
        self.semantics.mode_seen = mode;
        let autofill_changed = std::mem::replace(
            &mut self.semantics.autofill_seen,
            self.semantics.autofill_enabled,
        ) != self.semantics.autofill_enabled;
        let full = std::mem::take(&mut self.semantics.full) || mode_changed;
        let mut dirty = std::mem::take(&mut self.semantics.dirty);
        let mut subtrees = std::mem::take(&mut self.semantics.dirty_subtrees);
        let mut scroll = std::mem::take(&mut self.semantics.scroll_dirty);
        let mut ops = Vec::new();
        let mut order = None;
        match mode {
            SemanticsMode::Off => {
                if !self.semantics.cache.is_empty() {
                    ops.extend(
                        self.semantics
                            .cache
                            .drain()
                            .map(|(id, _)| SemanticsOp::Remove(id)),
                    );
                    self.semantics.order.clear();
                    order = Some(Vec::new());
                }
            }
            SemanticsMode::AutofillOnly => {
                if full || !dirty.is_empty() || !subtrees.is_empty() || !scroll.is_empty() {
                    order = self.autofill_patch(root, &mut ops);
                }
            }
            SemanticsMode::Full => {
                subtrees.extend(scroll.iter().copied());
                let membership_changed = subtrees.iter().any(|&id| {
                    SemanticsGeometry::before(self, id)
                        .is_some_and(|geometry| self.semantics_membership_changed(id, geometry))
                });
                if full || membership_changed {
                    order =
                        self.semantics_full_patch(root, mode_changed || autofill_changed, &mut ops);
                } else {
                    for &id in &subtrees {
                        if let Some(geometry) = SemanticsGeometry::before(self, id) {
                            self.refresh_semantics_geometry(id, geometry, &mut ops);
                        }
                    }
                    for &id in &dirty {
                        let sid = SemanticsId::from_node(id);
                        if let Some(cached) = self.semantics.cache.get(&sid)
                            && let Some(node) = self.build_semantics(id, cached.node.parent, false)
                        {
                            self.write_semantics(node, &mut ops);
                        }
                    }
                }
            }
        }
        for id in dirty.drain(..) {
            if let Ok(mut node) = self.node_mut(id) {
                node.set_semantics_dirty(false);
            }
        }
        subtrees.clear();
        scroll.clear();
        self.semantics.dirty = dirty;
        self.semantics.dirty_subtrees = subtrees;
        self.semantics.scroll_dirty = scroll;
        if ops.is_empty() && order.is_none() {
            return None;
        }
        Some(SemanticsPatch {
            root: SemanticsId::from_node(root),
            ops,
            order,
        })
    }

    fn write_semantics(&mut self, node: SemanticsNode, ops: &mut Vec<SemanticsOp>) {
        use std::collections::hash_map::Entry;
        let entry = self.semantics.cache.entry(node.id);
        let seen = self.semantics.generation;
        match entry {
            Entry::Occupied(mut entry) => {
                let cached = entry.get_mut();
                cached.seen = seen;
                if cached.node != node {
                    ops.push(SemanticsOp::Upsert(node.clone()));
                    cached.node = node;
                }
            }
            Entry::Vacant(entry) => {
                ops.push(SemanticsOp::Upsert(node.clone()));
                entry.insert(CachedSemantics { node, seen });
            }
        }
    }

    fn finish_semantics_order(
        &mut self,
        order: Vec<SemanticsId>,
        ops: &mut Vec<SemanticsOp>,
    ) -> Option<Vec<SemanticsId>> {
        let seen = self.semantics.generation;
        self.semantics.cache.retain(|&id, cached| {
            if cached.seen == seen {
                true
            } else {
                ops.push(SemanticsOp::Remove(id));
                false
            }
        });
        (order != self.semantics.order).then(|| {
            self.semantics.order.clone_from(&order);
            order
        })
    }

    fn autofill_patch(
        &mut self,
        root: NodeId,
        ops: &mut Vec<SemanticsOp>,
    ) -> Option<Vec<SemanticsId>> {
        self.semantics.generation = self.semantics.generation.wrapping_add(1);
        let root_id = SemanticsId::from_node(root);
        let mut ids: Vec<_> = self.semantics.autofill_nodes.iter().copied().collect();
        ids.sort_unstable_by_key(|id| SemanticsId::from_node(*id).0);
        let mut order = Vec::with_capacity(ids.len() + 1);
        if let Some(node) = self.build_semantics(root, None, true) {
            order.push(root_id);
            self.write_semantics(node, ops);
        }
        for id in ids {
            let sid = SemanticsId::from_node(id);
            if sid == root_id || self.semantics_edit_target(sid, true).is_none() {
                continue;
            }
            if let Some(node) = self.build_semantics(id, Some(root_id), true) {
                order.push(sid);
                self.write_semantics(node, ops);
            }
        }
        self.finish_semantics_order(order, ops)
    }

    fn semantics_full_patch(
        &mut self,
        root: NodeId,
        rebuild: bool,
        ops: &mut Vec<SemanticsOp>,
    ) -> Option<Vec<SemanticsId>> {
        self.semantics.generation = self.semantics.generation.wrapping_add(1);
        let mut order = Vec::with_capacity(self.semantics.order.len());
        let geometry = SemanticsGeometry::root(self);
        self.collect_semantics(root, None, geometry, rebuild, &mut order, ops);
        self.finish_semantics_order(order, ops)
    }

    fn collect_semantics(
        &mut self,
        id: NodeId,
        parent: Option<SemanticsId>,
        geometry: SemanticsGeometry,
        rebuild: bool,
        order: &mut Vec<SemanticsId>,
        ops: &mut Vec<SemanticsOp>,
    ) {
        let Some((rect, geometry)) = geometry.enter(self, id) else {
            return;
        };
        let sid = SemanticsId::from_node(id);
        let dirty = rebuild || self.get(id).is_some_and(|node| node.semantics_dirty());
        if !dirty && self.semantics.cache.contains_key(&sid) {
            self.refresh_cached_geometry(id, sid, rect, parent, ops);
        } else if let Some(next) = self.build_semantics_at(id, parent, rect, false) {
            self.write_semantics(next, ops);
        }
        order.push(sid);
        if self.semantics_first_child(id, rect).is_some() {
            self.for_each_logical_child_mut(id, |tree, id| {
                tree.collect_semantics(id, Some(sid), geometry, rebuild, order, ops);
            });
        }
    }

    fn refresh_cached_geometry(
        &mut self,
        id: NodeId,
        sid: SemanticsId,
        rect: Rect,
        parent: Option<SemanticsId>,
        ops: &mut Vec<SemanticsOp>,
    ) {
        let scroll = self
            .get(id)
            .filter(|node| node.is_scroll())
            .map(|node| node.scroll_offset());
        let content = scroll.and_then(|_| self.hit_ctx().scroll_content(id));
        if let Some(cached) = self.semantics.cache.get_mut(&sid) {
            cached.seen = self.semantics.generation;
            let node = &mut cached.node;
            if node.rect != rect
                || node.parent != parent
                || node.scroll != scroll
                || node.scroll_content != content
            {
                node.rect = rect;
                node.parent = parent;
                node.scroll = scroll;
                node.scroll_content = content;
                ops.push(SemanticsOp::Upsert(node.clone()));
            }
        }
    }

    fn semantics_first_child(&self, id: NodeId, rect: Rect) -> Option<NodeId> {
        let node = self.get(id)?;
        if node.semantics().is_some_and(|hint| hint.password)
            || (node.paint_flags().contains(PaintFlags::CLIP) && (rect.w == 0.0 || rect.h == 0.0))
        {
            return None;
        }
        node.first_child()
    }

    fn semantics_membership_changed(&self, id: NodeId, geometry: SemanticsGeometry) -> bool {
        let Some((rect, next)) = geometry.enter(self, id) else {
            return self
                .semantics
                .cache
                .contains_key(&SemanticsId::from_node(id));
        };
        let Some(cached) = self.semantics.cache.get(&SemanticsId::from_node(id)) else {
            return true;
        };
        let child = self.semantics_first_child(id, rect);
        if child != self.semantics_first_child(id, cached.node.rect) {
            return true;
        }
        let mut changed = false;
        if child.is_some() {
            self.for_each_logical_child(id, |id| {
                changed |= !changed && self.semantics_membership_changed(id, next)
            });
        }
        changed
    }

    fn refresh_semantics_geometry(
        &mut self,
        id: NodeId,
        geometry: SemanticsGeometry,
        ops: &mut Vec<SemanticsOp>,
    ) {
        let sid = SemanticsId::from_node(id);
        if let Some((rect, next)) = geometry.enter(self, id)
            && let Some(cached) = self.semantics.cache.get(&sid)
        {
            self.refresh_cached_geometry(id, sid, rect, cached.node.parent, ops);
            if self.semantics_first_child(id, rect).is_some() {
                self.for_each_logical_child_mut(id, |tree, id| {
                    tree.refresh_semantics_geometry(id, next, ops)
                });
            }
        }
    }

    fn build_semantics(
        &self,
        id: NodeId,
        parent: Option<SemanticsId>,
        autofill_only: bool,
    ) -> Option<SemanticsNode> {
        let (rect, _) = SemanticsGeometry::before(self, id)?.enter(self, id)?;
        self.build_semantics_at(id, parent, rect, autofill_only)
    }

    fn build_semantics_at(
        &self,
        id: NodeId,
        parent: Option<SemanticsId>,
        rect: Rect,
        autofill_only: bool,
    ) -> Option<SemanticsNode> {
        let snapshot = self.semantics_snapshot(id, autofill_only)?;
        let password = snapshot.flags.contains(SemanticsFlags::PASSWORD);
        let label = if autofill_only {
            String::new()
        } else if let Some(label) = snapshot.hint_label {
            label.to_owned()
        } else if password {
            String::new()
        } else if snapshot.pointer {
            self.descendant_text(id)
        } else {
            snapshot.text.to_owned()
        };
        Some(SemanticsNode {
            id: SemanticsId::from_node(id),
            parent,
            rect,
            role: snapshot.role,
            label,
            value: snapshot.value.map(str::to_owned),
            actions: snapshot.actions,
            flags: snapshot.flags,
            scroll: snapshot.scroll,
            selection: snapshot.selection,
            caret: (!password).then(|| self.focused_caret(id)).flatten(),
            description: snapshot
                .description
                .filter(|_| !autofill_only)
                .map(str::to_owned),
            autofill: snapshot
                .autofill
                .map(|field| crate::semantics::AutofillField {
                    hint: field.hint,
                    value: self.editor_text(id).unwrap_or_else(|| field.value.clone()),
                }),
            live: snapshot.live,
            scroll_content: snapshot.scroll_content,
        })
    }

    /// Turns an accessibility action into pointer or scroll updates.
    pub fn semantics_action(
        &mut self,
        action: crate::semantics::SemanticsAction,
    ) -> Vec<super::Gesture> {
        match action {
            crate::semantics::SemanticsAction::Focus(id) => self
                .lookup(id)
                .filter(|node| {
                    self.semantics_snapshot(*node, false)
                        .is_some_and(|snapshot| snapshot.flags.contains(SemanticsFlags::EDITABLE))
                })
                .and_then(|node| self.focus(node).ok())
                .unwrap_or_default(),
            crate::semantics::SemanticsAction::Activate(id) => {
                let Some(node) = self.lookup(id) else {
                    return Vec::new();
                };
                if !self.hit_ctx().inside_scope(node)
                    || self.get(node).is_none_or(|n| {
                        n.hidden_from_semantics() || n.state().contains(super::NodeState::DISABLED)
                    })
                {
                    return Vec::new();
                }
                let mut gestures = self.move_focus(Some(node));
                gestures.push(super::Gesture::Press(node));
                gestures.push(super::Gesture::Release(node));
                gestures.push(super::Gesture::Click(node));
                gestures
            }
            crate::semantics::SemanticsAction::Scroll { id, dx, dy } => {
                let Some(node) = self.lookup(id) else {
                    return Vec::new();
                };
                let Ok((x, y)) = self.scroll_offset(node) else {
                    return Vec::new();
                };
                let _ = self.set_scroll_offset(node, x + dx, y + dy);
                Vec::new()
            }
            crate::semantics::SemanticsAction::SetText { id, text } => {
                self.replace_semantics_text(id, text, false)
            }
            crate::semantics::SemanticsAction::Autofill { id, text } => {
                self.replace_semantics_text(id, text, true)
            }
            crate::semantics::SemanticsAction::SetSelection { id, start, end } => {
                let Some(node) = self.lookup(id) else {
                    return Vec::new();
                };
                if self.interaction.focused() != Some(node)
                    || !self
                        .semantics_snapshot(node, false)
                        .is_some_and(|snapshot| {
                            snapshot.actions.contains(SemanticsActions::SET_SELECTION)
                        })
                {
                    return Vec::new();
                }
                if self
                    .text_edit(node, crate::text::Edit::SetSelection { start, end })
                    .is_err()
                {
                    return Vec::new();
                }
                vec![super::Gesture::TextReplaced(node)]
            }
        }
    }

    pub fn editor_autofill_hint(&self, node: NodeId) -> Option<&'static str> {
        self.get(node)?
            .semantics()?
            .autofill
            .as_ref()
            .map(|field| field.hint)
    }

    /// Resolves the field again on the UI thread before a platform fill or edit.
    pub fn semantics_edit_target(&self, id: SemanticsId, autofill: bool) -> Option<NodeId> {
        let node = self.lookup(id)?;
        let snapshot = self.semantics_snapshot(node, false)?;
        if !snapshot.actions.contains(SemanticsActions::SET_TEXT) {
            return None;
        }
        if autofill {
            let (rect, _) = SemanticsGeometry::before(self, node)?.enter(self, node)?;
            if snapshot.autofill.is_none() || rect.w <= 0.0 || rect.h <= 0.0 {
                return None;
            }
        }
        let mut current = Some(node);
        while let Some(ancestor) = current {
            let entry = self.node(ancestor).ok()?;
            if entry.hidden_from_semantics() {
                return None;
            }
            if Some(ancestor) == self.store.root {
                return Some(node);
            }
            current = entry.parent();
        }
        None
    }

    fn replace_semantics_text(
        &mut self,
        id: SemanticsId,
        text: String,
        autofill: bool,
    ) -> Vec<super::Gesture> {
        let Some(node) = self.semantics_edit_target(id, autofill) else {
            return Vec::new();
        };
        if self.text_edit(node, crate::text::Edit::Load(text)).is_err() {
            return Vec::new();
        }
        vec![super::Gesture::TextReplaced(node)]
    }

    fn lookup(&self, id: SemanticsId) -> Option<NodeId> {
        let node = NodeId::from_raw(id.0);
        self.node(node).ok().map(|_| node)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_view_slots_follow_scene_reading_order() -> Result<(), crate::Error> {
        let mut tree = Tree::new(crate::text::MonoShaper::new());
        tree.set_semantics_enabled(true);
        let root = tree.column(0.0)?;
        let first = tree.text("first", 16.0, [0, 0, 0, 255])?;
        let native = tree.column(0.0)?;
        tree.set_platform_view(native, "editor")?;
        tree.add_child(root, first)?;
        tree.add_child(root, native)?;
        tree.layout()?;

        let patch = tree.semantics_patch().expect("initial semantics");
        let root_id = SemanticsId::from_node(root);
        let text_id = SemanticsId::from_node(first);
        let native_id = SemanticsId::from_node(native);
        assert_eq!(patch.order, Some(vec![root_id, text_id, native_id]));
        assert!(
            patch
                .ops
                .iter()
                .any(|op| matches!(op, SemanticsOp::Upsert(node)
            if node.id == native_id && node.flags.contains(SemanticsFlags::PLATFORM_VIEW)))
        );

        tree.insert(root, native, Some(first))?;
        tree.layout()?;
        assert_eq!(
            tree.semantics_patch().and_then(|patch| patch.order),
            Some(vec![root_id, native_id, text_id])
        );
        Ok(())
    }

    #[test]
    fn restoring_semantics_publishes_current_labels_without_another_layout()
    -> Result<(), crate::Error> {
        let mut tree = Tree::new(crate::text::MonoShaper::new());
        tree.set_semantics_enabled(true);
        let text = tree.text("before", 16.0, [0, 0, 0, 255])?;
        tree.layout()?;
        assert!(tree.semantics_patch().is_some());

        tree.set_semantics_enabled(false);
        tree.set_text(text, "after")?;
        tree.layout()?;
        let removed = tree
            .semantics_patch()
            .expect("disabled tree removes published nodes");
        assert!(
            removed
                .ops
                .iter()
                .all(|op| matches!(op, SemanticsOp::Remove(_)))
        );

        tree.set_semantics_enabled(true);
        let patch = tree.semantics_patch().expect("restored snapshot");
        assert!(patch.ops.iter().any(|op| matches!(
            op, SemanticsOp::Upsert(node) if node.id == SemanticsId::from_node(text) && node.label == "after"
        )));
        assert!(tree.semantics_patch().is_none());
        Ok(())
    }

    #[test]
    fn hidden_subtree_is_removed_from_the_incremental_snapshot() -> Result<(), crate::Error> {
        let mut tree = Tree::new(crate::text::MonoShaper::new());
        tree.set_semantics_enabled(true);
        let root = tree.column(0.0)?;
        let panel = tree.column(0.0)?;
        let text = tree.text("hidden", 16.0, [0, 0, 0, 255])?;
        tree.add_child(root, panel)?;
        tree.add_child(panel, text)?;
        tree.layout()?;
        assert!(tree.semantics_patch().is_some());

        tree.node_mut(panel)?
            .layout_flags_mut()
            .insert(super::super::node::LayoutFlags::HIDDEN);
        tree.mark_semantics_chain(panel);
        let patch = tree
            .semantics_patch()
            .expect("removed subtrees are published");
        assert!(patch.ops.iter().any(
            |op| matches!(op, SemanticsOp::Remove(id) if *id == SemanticsId::from_node(text))
        ));
        Ok(())
    }

    #[test]
    fn activate_after_scroll_clicks_target_not_scrolled_neighbor() -> Result<(), crate::Error> {
        let mut tree = Tree::new(crate::text::MonoShaper::new());
        tree.set_semantics_enabled(true);
        let root = tree.sized(200.0, 80.0)?;
        let scroll = tree.scroll_with(crate::motion::ScrollAxis::Vertical)?;
        let col = tree.column(0.0)?;
        let button_a = tree.sized(200.0, 40.0)?;
        let button_b = tree.sized(200.0, 40.0)?;
        let button_c = tree.sized(200.0, 40.0)?;
        tree.set_focusable(button_a, true)?;
        tree.set_focusable(button_b, true)?;
        tree.set_focusable(button_c, true)?;
        tree.add_child(root, scroll)?;
        tree.add_child(scroll, col)?;
        tree.add_child(col, button_a)?;
        tree.add_child(col, button_b)?;
        tree.add_child(col, button_c)?;
        tree.layout()?;
        tree.set_scroll_offset(scroll, 0.0, 40.0)?;

        let gestures = tree.semantics_action(crate::semantics::SemanticsAction::Activate(
            SemanticsId::from_node(button_a),
        ));
        assert!(
            gestures.contains(&super::super::Gesture::Click(button_a)),
            "expected Click(button_a), got {gestures:?}"
        );
        assert!(
            !gestures.contains(&super::super::Gesture::Click(button_b)),
            "must not click neighbor button_b, got {gestures:?}"
        );
        Ok(())
    }
}
