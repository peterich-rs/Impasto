//! Style queue flushing, cascade resolution, and layout/paint application.

use super::super::store::NodeStore;
use super::super::viewport::ViewportState;
use super::*;

/// Read-only context for pure style-resolution and ancestor queries.
#[derive(Clone, Copy)]
pub(super) struct StyleResolveReadCtx<'a> {
    pub(super) store: &'a NodeStore,
    pub(super) style: &'a StyleEngine,
    pub(super) viewport: &'a ViewportState,
}

impl<'a> StyleResolveReadCtx<'a> {
    #[inline]
    fn get(self, id: NodeId) -> Option<super::super::node::NodeRef<'a>> {
        self.store.nodes.get(id)
    }

    #[inline]
    fn node(self, id: NodeId) -> Result<super::super::node::NodeRef<'a>, Error> {
        self.store.nodes.node(id)
    }

    fn ancestor_group_id(self, id: NodeId, name: &str) -> Option<NodeId> {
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

    fn ancestor_group(self, id: NodeId, name: &str) -> Option<super::super::node::NodeRef<'a>> {
        self.get(self.ancestor_group_id(id, name)?)
    }

    fn container_width(self, id: NodeId) -> Option<f32> {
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

    fn sibling_spacing(self, id: NodeId) -> Option<&'a tailwind::Space> {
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

    fn node_has_grid_ancestor(self, mut parent: Option<NodeId>) -> bool {
        while let Some(node) = parent.and_then(|id| self.get(id)) {
            if node.kind() == Kind::View && node.style().display == Display::Grid {
                return true;
            }
            parent = node.parent();
        }
        false
    }
}

/// Resolves inherited and authored text declarations on one node before layout flush.
pub(super) fn resolve_text_style(
    tree: &mut Tree,
    id: NodeId,
    base: crate::style::TextStyle,
) -> Result<crate::style::TextStyle, Error> {
    if !tree.style.positional_parents.is_empty() {
        tree.flush_positions();
    }
    let parent = tree.node(id)?.parent();
    let parent_inherited = tree.inherited_text_from_ancestors(id);
    if tree.style.nodes.get(id.index).is_none() {
        return Ok(crate::style::TextStyle {
            color: base.color.or(parent_inherited.color),
            ..base
        });
    }
    let mut inherited = parent_inherited;
    if base.color.is_some() {
        inherited.color = base.color;
    }
    let rtl = parent
        .and_then(|parent| layout_direction_rtl(tree.style_read_ctx(), parent))
        .unwrap_or(false);
    let position = tree.style_position(id, None)?;
    let mut cache = std::mem::take(&mut tree.style.resolved);
    let resolved = resolve_with_ch(
        tree.style_read_ctx(),
        id,
        inherited,
        rtl,
        position,
        tailwind::DEFAULT_CH,
        &mut cache,
    );
    tree.style.resolved = cache;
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

struct ApplyingStyleGuard<'a>(&'a mut Tree);

impl std::ops::Deref for ApplyingStyleGuard<'_> {
    type Target = Tree;

    fn deref(&self) -> &Self::Target {
        self.0
    }
}

impl std::ops::DerefMut for ApplyingStyleGuard<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.0
    }
}

impl Drop for ApplyingStyleGuard<'_> {
    fn drop(&mut self) {
        self.0.style.applying = false;
    }
}

/// Resolves dirty nodes in ancestor order.
pub(super) fn flush_styles(tree: &mut Tree) -> Result<(), Error> {
    if !tree.style.has_pending_work() || tree.style.applying {
        return Ok(());
    }
    tree.style.applying = true;
    let mut guard = ApplyingStyleGuard(tree);
    flush_style_queue(&mut guard)
}

fn flush_style_queue(tree: &mut Tree) -> Result<(), Error> {
    let mut pending = Vec::new();
    // Resolving styles can queue descendants, but sibling links stay fixed during the flush.
    let mut sibling_indices = FxHashMap::default();
    while tree.style.has_pending_work() {
        if !tree.style.positional_parents.is_empty() {
            tree.flush_positions();
        }
        if tree.style.queue.is_empty() {
            continue;
        }
        std::mem::swap(&mut pending, &mut tree.style.queue);
        if pending.len() > 1 {
            let parent = tree.get(pending[0]).and_then(|node| node.parent());
            if pending[1..]
                .iter()
                .any(|&id| tree.get(id).and_then(|node| node.parent()) != parent)
            {
                pending.sort_by_cached_key(|&id| tree.depth_of(id));
            }
        }
        for (index, &id) in pending.iter().enumerate() {
            if tree.store.nodes.opt_idx(id).is_none() {
                continue;
            }
            let Some(slot) = tree
                .style
                .nodes
                .get_mut(id.index)
                .filter(|slot| slot.is_queued())
            else {
                continue;
            };
            slot.set_queued(false);
            if let Err(error) = resolve_style(tree, id, &mut sibling_indices) {
                tree.enqueue_style(id);
                tree.style.queue.extend_from_slice(&pending[index + 1..]);
                return Err(error);
            }
        }
        pending.clear();
    }
    Ok(())
}

fn resolve_style(
    tree: &mut Tree,
    id: NodeId,
    sibling_indices: &mut FxHashMap<NodeId, usize>,
) -> Result<(), Error> {
    tree.style.resolves = tree.style.resolves.saturating_add(1);
    let parent = tree.node(id)?.parent();
    let inherited = tree.inherited_text_from_ancestors(id);
    let rtl = parent
        .and_then(|parent| layout_direction_rtl(tree.style_read_ctx(), parent))
        .unwrap_or(false);
    let position = tree.style_position(id, Some(sibling_indices))?;
    let mut cache = std::mem::take(&mut tree.style.resolved);
    let result = compute_style(tree, id, inherited, rtl, position, &mut cache);
    tree.style.resolved = cache;
    apply_resolved_style(tree, id, result?, inherited)?;
    if let Some(slot) = tree.style.nodes.get_mut(id.index) {
        slot.known_position = (slot.deps() & deps::POSITION != 0).then_some(position);
    }
    Ok(())
}

fn compute_style(
    tree: &mut Tree,
    id: NodeId,
    inherited: InheritedText,
    rtl: bool,
    position: u8,
    cache: &mut crate::style::ResolvedStyleCache,
) -> Result<Rc<ResolvedClassStyle>, Error> {
    let resolved = resolve_with_ch(
        tree.style_read_ctx(),
        id,
        inherited,
        rtl,
        position,
        tailwind::DEFAULT_CH,
        cache,
    )?;
    let slot = tree.style.nodes.get(id.index).ok_or(Error::UnknownNode)?;
    if slot.deps() & deps::CH == 0 {
        return Ok(resolved);
    }
    let initial = tree.style.nodes.initial(id.index);
    let (font_size, paragraph) = projection::measurement_font(initial, &resolved, inherited);
    let width = tree
        .measure_text("0", font_size, f32::INFINITY, [0; 4], &paragraph)
        .width;
    if width.is_finite() && width > 0.0 && width != tailwind::DEFAULT_CH {
        return resolve_with_ch(
            tree.style_read_ctx(),
            id,
            inherited,
            rtl,
            position,
            width,
            cache,
        );
    }
    Ok(resolved)
}

fn resolve_with_ch(
    ctx: StyleResolveReadCtx<'_>,
    id: NodeId,
    inherited: InheritedText,
    rtl: bool,
    position: u8,
    ch: f32,
    cache: &mut crate::style::ResolvedStyleCache,
) -> Result<Rc<ResolvedClassStyle>, Error> {
    let slot = ctx.style.nodes.get(id.index).ok_or(Error::UnknownNode)?;
    let node = ctx.node(id)?;
    let mut active = ctx.style.nodes.inline(id.index).into_iter().chain(
        ctx.style
            .nodes
            .state_styles(id.index)
            .iter()
            .filter_map(|(state, patch)| {
                (node.state().contains(state.state())
                    && (!state.requires_enabled() || !node.state().contains(NodeState::DISABLED)))
                .then_some(patch)
            }),
    );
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
        ctx.ancestor_group(id, name)
            .map_or(0, |node| node.state().bits())
    };
    let data = |name: Option<&str>, key: &str| match name {
        None => ctx.style.nodes.data_contains(id.index, key),
        Some(name) => ctx
            .ancestor_group_id(id, name)
            .is_some_and(|ancestor| ctx.style.nodes.data_contains(ancestor.index, key)),
    };
    let safe = ctx.viewport.safe_area();
    let titlebar = ctx.viewport.titlebar_area();
    let (width, height) = ctx.viewport.viewport_size();
    let preset = slot
        .preset
        .as_ref()
        .unwrap_or(&ctx.store.nodes.default_style);
    let preset_tag = slot.preset_tag();
    Ok(cache.resolve(
        ResolveInput {
            preset,
            preset_tag,
            classes: slot.class_list.as_ref(),
            theme: ctx.style.tailwind.theme(),
            // A token value update only expires entries that depend on tokens.
            theme_rev: if slot.deps() & deps::THEME != 0 {
                ctx.style.theme_rev
            } else {
                0
            },
            patches,
            spacing: ctx.sibling_spacing(id),
            bypass_cache: preset_tag == 0
                || ctx.store.root == Some(id)
                || ctx.style.nodes.layout_inset(id.index).is_some()
                || !ctx.style.nodes.state_styles(id.index).is_empty()
                || node.text().is_some_and(|text| text.editor.is_some())
                || (node.state().bits() & state::INTERACTION != 0
                    && slot.deps() & deps::STATE != 0
                    && ctx.node_has_grid_ancestor(node.parent())),
        },
        &ResolveContext {
            classes: Context {
                env: ctx.style.class_env,
                window: size(px(width), px(height)),
                rtl,
                states: node.state().bits(),
                position,
                group: &group,
                container_width: (slot.deps() & deps::CONTAINER != 0)
                    .then(|| ctx.container_width(id))
                    .flatten(),
            },
            data: &data,
            inherited_color: inherited.color,
            ch,
            safe_area: [safe.top, safe.right, safe.bottom, safe.left],
            titlebar_area: [titlebar.x, titlebar.y, titlebar.w, titlebar.h],
            keyboard_height: ctx.style.keyboard_height,
        },
    ))
}

fn apply_resolved_style(
    tree: &mut Tree,
    id: NodeId,
    resolved: Rc<ResolvedClassStyle>,
    inherited: InheritedText,
) -> Result<(), Error> {
    let mut layout = Rc::clone(&resolved.layout);
    let _ = tree.style.nodes.get(id.index).ok_or(Error::UnknownNode)?;
    if let Some((edges, mode)) = tree.style.nodes.layout_inset(id.index)
        && mode != InsetMode::Translate
    {
        projection::apply_layout_insets(Rc::make_mut(&mut layout), edges, mode);
    }
    let node = tree.node(id)?;
    let direction_changed = node.style().direction != layout.direction;
    if !Rc::ptr_eq(node.style(), &layout) {
        tree.write_shared_style(id, layout)?;
    }
    let node = tree.node(id)?;
    let slot = tree.style.nodes.get(id.index).ok_or(Error::UnknownNode)?;
    let initial = tree.style.nodes.initial(id.index);
    let cold = tree.style.nodes.cold_ref(id.index);
    let (authored, inherited) = project(node, initial, cold, &resolved, inherited);
    let projected_size = (node.w(), node.h());
    let prev_inherited = slot.inherited_text();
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
    let has_motion = tree.motion.motions.iter().any(|motion| motion.node == id);
    let graph_props = tree.motion.graph_engine.graph_bound_props(id);
    let slot_motion = tree.style.nodes.motion(id.index);
    if !slot_motion.is_empty() || has_motion || !graph_props.is_empty() || transition.is_some() {
        let live = Presentation::capture(node);
        let mut next = authored.clone();
        let motion = slot_motion.to_vec();
        if slot.resolved.is_some()
            && let Some(spec) = transition
        {
            let prev = tree
                .style
                .nodes
                .authored(id.index)
                .cloned()
                .unwrap_or_else(|| live.clone());
            transitions::drive_transitions(tree, id, &prev, &authored, &mut next, spec, &live);
        } else {
            tree.motion.cancel_transition_motions(id);
        }
        for prop in motion
            .into_iter()
            .chain(tree.motion.motions.iter().filter_map(|motion| {
                (motion.node == id && motion.origin == MotionOrigin::Imperative)
                    .then_some(motion.prop)
            }))
            .chain(graph_props)
        {
            next.preserve_channel(&live, prop);
        }
        transitions::apply_presentation(tree, id, &next)?;
    } else {
        transitions::apply_presentation(tree, id, &authored)?;
    }
    apply_box_flags(tree, id, &resolved)?;
    tree.ensure_style_slot(id)?;
    let interned_inherited = tree.style.nodes.intern_inherited(inherited);
    if let Some(slot) = tree.style.nodes.get_mut(id.index) {
        slot.inherited = interned_inherited;
        slot.resolved = Some(Rc::clone(&resolved));
    }
    if transition.is_some() || depends_on_size {
        let cold = tree.style.nodes.cold_mut(id.index);
        cold.authored = Some(authored);
        cold.last_projected_size = depends_on_size.then_some(projected_size);
    } else if let Some(cold) = tree.style.nodes.cold_get_mut(id.index) {
        cold.authored = None;
        cold.last_projected_size = None;
        tree.style.nodes.prune_cold(id.index);
    }

    if inherited != prev_inherited || direction_changed || space_changed {
        tree.enqueue_inheriting_children(id, direction_changed, space_changed);
    }
    if depends_on_size {
        tree.style.size_dependent.insert(id);
    } else {
        tree.style.size_dependent.remove(&id);
    }
    Ok(())
}

pub(super) fn refresh_size_dependent_styles(tree: &mut Tree) -> Result<(), Error> {
    let resized: Vec<_> = tree
        .style
        .size_dependent
        .iter()
        .filter_map(|&id| {
            let _ = tree.style.nodes.get(id.index)?;
            let node = tree.get(id)?;
            let size = (node.w(), node.h());
            (tree.style.nodes.last_projected_size(id.index) != Some(size)).then_some((id, size))
        })
        .collect();
    for (id, size) in resized {
        let Some(slot) = tree.style.nodes.get(id.index) else {
            continue;
        };
        let Some(resolved) = slot.resolved.as_ref() else {
            continue;
        };
        let authored = tree
            .style
            .nodes
            .authored(id.index)
            .cloned()
            .unwrap_or_else(Presentation::plain);
        let node = tree.node(id)?;
        let mut next = Presentation::capture(node);
        let mut updated = authored.clone();
        let initial = tree.style.nodes.initial(id.index);
        let cold = tree.style.nodes.cold_ref(id.index);
        projection::project_geometry(&mut updated, resolved, node, initial, cold);
        if authored.transform != updated.transform
            && !tree
                .style
                .nodes
                .motion(id.index)
                .iter()
                .copied()
                .any(is_transform)
            && !tree
                .motion
                .motions
                .iter()
                .any(|m| m.node == id && is_transform(m.prop))
            && !tree
                .motion
                .graph_engine
                .graph_bound_props(id)
                .into_iter()
                .any(is_transform)
        {
            next.transform = updated.transform;
        }
        if authored.paint.gradient != updated.paint.gradient {
            next.paint.gradient.clone_from(&updated.paint.gradient);
        }
        if authored.paint.mask_images != updated.paint.mask_images {
            next.paint
                .mask_images
                .clone_from(&updated.paint.mask_images);
        }
        transitions::apply_presentation(tree, id, &next)?;
        tree.ensure_style_slot(id)?;
        let cold = tree.style.nodes.cold_mut(id.index);
        cold.authored = Some(updated);
        cold.last_projected_size = Some(size);
    }
    Ok(())
}

fn apply_box_flags(tree: &mut Tree, id: NodeId, style: &ResolvedClassStyle) -> Result<(), Error> {
    let view = style.view.as_deref();
    let hidden = style.layout.display == Display::None || view.is_some_and(|view| view.hidden);
    let node = tree.node(id)?;
    let was_hidden = node.layout_flags().contains(LayoutFlags::HIDDEN);
    if hidden != was_hidden {
        tree.node_mut(id)?
            .layout_flags_mut()
            .set(LayoutFlags::HIDDEN, hidden);
        tree.mark_semantics_chain(id);
        tree.repaint_ancestors(id);
        if hidden {
            let notices = tree.conceal(id);
            tree.style.push_gestures(notices);
        }
    }
    if tree.node(id)?.z_index() != style.z_index {
        tree.node_mut(id)?.set_z_index(style.z_index);
        tree.repaint_ancestors(id);
    }
    let clip = view.is_some_and(|view| view.overflow_hidden)
        || (!style.was_set(StyleKey::Overflow)
            && tree
                .style
                .nodes
                .get(id.index)
                .is_some_and(|slot| slot.initial_clip()));
    if !tree.node(id)?.is_scroll()
        && tree.node(id)?.paint_flags().contains(PaintFlags::CLIP) != clip
    {
        tree.node_mut(id)?
            .paint_flags_mut()
            .set(PaintFlags::CLIP, clip);
        tree.repaint_ancestors(id);
    }
    let policy = style
        .props
        .as_ref()
        .and_then(|props| props.pointer_events)
        .unwrap_or_default();
    if tree.node(id)?.pointer_events() != policy {
        tree.node_mut(id)?.set_pointer_events(policy);
        tree.interaction.mark_hit_dirty();
    }
    let cursor = view
        .map(|view| view.cursor)
        .filter(|&cursor| cursor != crate::style::Cursor::Auto);
    if cursor.is_some() {
        tree.store.nodes.add_presence(
            id.index,
            crate::tree::node::NodePresenceFlags::HAS_INTERACTION,
        );
    }
    tree.interaction.set_cursor(id, cursor);
    let app_region = view
        .map(|view| view.app_region)
        .filter(|&region| region != crate::style::AppRegion::None);
    if app_region.is_some() {
        tree.store.nodes.add_presence(
            id.index,
            crate::tree::node::NodePresenceFlags::HAS_INTERACTION,
        );
    }
    tree.interaction.set_app_region(id, app_region);
    let is_container = view.is_some_and(|view| view.inline_size_container);
    if is_container != tree.style.containers.contains_key(&id) {
        if is_container {
            tree.style.containers.insert(id, None);
        } else {
            tree.style.remove_container(&id);
        }
        tree.invalidate_container_children(id, None);
    }
    Ok(())
}

pub(super) fn layout_direction_rtl(ctx: StyleResolveReadCtx<'_>, id: NodeId) -> Option<bool> {
    let mut current = Some(id);
    while let Some(id) = current {
        let node = ctx.get(id)?;
        if ctx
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
