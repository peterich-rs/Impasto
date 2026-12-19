//! Style queue flushing, cascade resolution, and layout/paint application.

use super::*;

impl Tree {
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
        let titlebar = self.viewport.titlebar_area();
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
                titlebar_area: [titlebar.x, titlebar.y, titlebar.w, titlebar.h],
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
        let graph_props = self.graph_bound_props(id);
        if !slot.motion().is_empty()
            || has_motion
            || !graph_props.is_empty()
            || transition.is_some()
        {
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
                    (motion.node == id && motion.origin == MotionOrigin::Imperative)
                        .then_some(motion.prop)
                }))
                .chain(graph_props)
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

    pub(in crate::tree) fn refresh_size_dependent_styles(&mut self) -> Result<(), Error> {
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
                && !self.graph_bound_props(id).into_iter().any(is_transform)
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
        let app_region = view
            .map(|view| view.app_region)
            .filter(|&region| region != style::AppRegion::None);
        self.interaction.set_app_region(id, app_region);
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

    pub(in crate::tree) fn layout_direction_rtl(&self, id: NodeId) -> Option<bool> {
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
}
