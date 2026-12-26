use crate::motion::{AnimProp, ScrollPhase, Spring};
use crate::tree::store::ListSeparatorCommands;
use crate::tree::{NodeId, Tree};

use super::super::window::{HEIGHT_EPS, sticky_translate, thumb_offset};
use super::{ListAxis, ListDriver, Slot};

impl ListDriver {
    #[inline]
    fn fallback_item_extent(&self) -> f32 {
        let scaled = self.estimate * self.scale;
        if scaled.is_finite() && scaled >= 0.0 {
            scaled
        } else {
            0.0
        }
    }

    #[inline]
    fn sanitize_extent(raw: f32, fallback: f32) -> (Option<f32>, f32) {
        if raw.is_finite() && raw >= 0.0 {
            (Some(raw), raw)
        } else {
            (None, fallback)
        }
    }

    pub fn layout_and_measure(&mut self, tree: &mut Tree) -> bool {
        let Some(viewport) = self.nodes.viewport else {
            return false;
        };
        self.reap_dying_slots(tree, false, None);
        let axis = ListAxis::for_viewport(tree, viewport);
        let axis_changed = axis != self.axis;
        self.axis = axis;
        self.layout.axis = axis;
        let Some((viewport, main, cross, mut offset)) = self.sample(tree) else {
            return false;
        };
        let scale = tree.text_scale();
        let resized = cross != self.placed_w || main != self.placed_h;
        let dirty_cell = || {
            tree.has_dirty_cells()
                && self
                    .slots
                    .iter()
                    .chain([&self.pin])
                    .filter_map(Slot::bound)
                    .map(|(_, node)| node)
                    .chain([self.nodes.header, self.nodes.footer].into_iter().flatten())
                    .chain(self.nodes.empty.filter(|_| self.len == 0))
                    .any(|node| tree.is_cell_dirty(node))
        };
        if !self.force
            && !self.pending_measure
            && self.pending_scroll_to.is_none()
            && self.pending_anchor.is_none()
            && !axis_changed
            && !resized
            && scale == self.scale
            && !dirty_cell()
        {
            return false;
        }
        self.pending_measure = false;
        let phase = tree.scroll_phase(viewport).ok();
        let idle = self.placed && phase == Some(ScrollPhase::Idle);
        let active_scroll = matches!(phase, Some(ScrollPhase::Dragging | ScrollPhase::Coasting));
        let overscrolling = matches!(phase, Some(ScrollPhase::Dragging | ScrollPhase::Settling));
        let mut active_anchor_shift = false;
        let updated = if let Some((from, to)) = self.pending_anchor.take() {
            if idle && (from - offset).abs() <= HEIGHT_EPS {
                Some((from, to))
            } else if active_scroll {
                let delta = to - from;
                if delta.abs() > HEIGHT_EPS {
                    let (dx, dy) = axis.dimensions(delta, 0.0);
                    if crate::tree::scroll::shift_scroll_anchor(tree, viewport, dx, dy) {
                        offset += delta;
                        active_anchor_shift = true;
                    }
                }
                None
            } else {
                None
            }
        } else {
            None
        };
        let logical_up = self.logical_offset(offset, main) + HEIGHT_EPS
            < self.logical_offset(self.previous_offset, main);
        let anchor = (idle || self.placed && logical_up)
            .then(|| self.anchor(updated.map_or(offset, |(_, to)| to)))
            .flatten();
        let mut changed = resized || updated.is_some() || active_anchor_shift;
        if axis_changed || cross != self.placed_w || scale != self.scale {
            self.scale = scale;
            self.sizes.clear();
            self.rebuild_prefix();
            changed = true;
        }
        self.placed_w = cross;
        self.placed_h = main;
        self.placed = true;
        for (node, extent, visible) in [
            (self.nodes.header, &mut self.layout.header_extent, true),
            (self.nodes.footer, &mut self.layout.footer_extent, true),
            (self.nodes.empty, &mut self.empty_extent, self.len == 0),
        ] {
            if let Some(node) = node {
                tree.set_cell_spare(node, !visible);
                let next = if visible {
                    measured(tree, node, axis, cross).map(|raw| Self::sanitize_extent(raw, 0.0).1)
                } else {
                    Some(0.0)
                };
                if let Some(next) = next
                    && *extent != next
                {
                    *extent = next;
                    changed = true;
                }
            }
        }

        let cols = self.cols();
        let has_row_prefix = self.has_row_prefix();
        let uses_masonry = self.plan.uses_masonry();
        let uses_span_grid = self.plan.uses_span_grid();
        let mut masonry_dirty = false;
        for slot in &self.slots {
            if let Some((index, node)) = slot.bound() {
                let item_cross = self.item_cross(index as usize, cross);
                if let Some(raw) = measured(tree, node, axis, item_cross) {
                    let (stored, effective) =
                        Self::sanitize_extent(raw, self.fallback_item_extent());
                    if let Some(valid) = stored {
                        self.sizes.insert(index, valid);
                    } else {
                        self.sizes.remove(&index);
                    }
                    let index = index as usize;
                    let prev = self.prefix.height_at(index);
                    if (effective - prev).abs() > f32::EPSILON && self.prefix.set(index, effective)
                    {
                        if uses_masonry {
                            masonry_dirty = true;
                        } else if uses_span_grid {
                            self.plan.on_item_measured(index, &self.prefix);
                        } else if has_row_prefix {
                            let row = index / cols;
                            let next = self.row_extent(row);
                            self.row_prefix.set(row, next);
                        }
                        changed = true;
                    }
                    tree.set_cell_spare(node, false);
                }
            }
        }
        if masonry_dirty {
            self.plan
                .rebuild(cols, self.layout.main_gap, self.layout.mode, &self.prefix);
        }
        if let Some((idx, node)) = self.pin.bound()
            && measured(tree, node, axis, self.item_cross(idx as usize, cross)).is_some()
        {
            tree.set_cell_spare(node, false);
        }

        if let Some(content) = self.nodes.content {
            let (w, h) = axis.dimensions(self.total_extent(), cross);
            crate::tree::scroll::set_list_content_extent(tree, viewport, content, w, h);
        } else if axis == ListAxis::Vertical {
            let _ = tree.set_content_min(viewport, self.total_extent());
        }
        let limit = (self.total_extent() - main).max(0.0);
        // Compare with the old edge before an append or a measurement moves it.
        // Scrolling away releases the edge until the reader returns.
        let end = if self.mirror_main() { 0.0 } else { limit };
        let follow = self.layout.follow_end
            && self
                .previous_end
                .is_none_or(|old| (old - offset).abs() <= HEIGHT_EPS);
        self.previous_end = Some(end);
        let (cur_x, cur_y) = tree.scroll_offset(viewport).unwrap_or((0.0, 0.0));
        let cross_offset = match axis {
            ListAxis::Vertical => cur_x,
            ListAxis::Horizontal => cur_y,
        };
        let mut target = if follow {
            end
        } else if let Some((index, inside)) = anchor {
            self.anchored_offset(index, inside).clamp(0.0, limit)
        } else if let Some((_, next)) = updated {
            next.clamp(0.0, limit)
        } else if overscrolling {
            offset
        } else {
            offset.clamp(0.0, limit)
        };
        if self.layout.inverted && !self.inverted_anchored && self.len > 0 {
            self.inverted_anchored = true;
            if !follow && self.pending_scroll_to.is_none() {
                target = limit;
            }
        }
        if let Some(mut pending) = self.pending_scroll_to.take()
            && let Some(next) = self.offset_for_index(pending.index as usize, pending.align, main)
        {
            if pending.animated {
                if changed {
                    let (x, y) = axis.dimensions(next, cross_offset);
                    let _ =
                        tree.scroll_to(viewport, x, y, crate::motion::ScrollMotion::DefaultSpring);
                }
            } else {
                target = next;
            }
            let in_range = (self.range.start..self.range.end).contains(&(pending.index as usize));
            let close = (next - target).abs() <= HEIGHT_EPS;
            if in_range || close {
                pending.passes_left = pending.passes_left.saturating_sub(1);
            }
            if pending.passes_left > 0
                && !self.sizes.contains_key(&pending.index)
                && pending.index < self.len
            {
                self.pending_scroll_to = Some(pending);
            }
        }
        if (target - offset).abs() > HEIGHT_EPS {
            let (x, y) = axis.dimensions(target, cross_offset);
            if tree.set_scroll_offset(viewport, x, y).is_ok() {
                offset = target;
                changed = true;
            }
        }
        self.force |= changed;
        self.place_cells(tree, offset, main, cross);
        changed
    }

    pub(super) fn cell_cross(&self, cross: f32) -> f32 {
        let cols = f32::from(self.layout.columns.get());
        ((cross - (cols - 1.0) * self.layout.cross_gap) / cols).max(0.0)
    }

    pub(super) fn place_cells(&mut self, tree: &mut Tree, offset: f32, main: f32, cross: f32) {
        let total = self.total_extent();
        let cols = self.cols();
        let cell_cross = self.cell_cross(cross);
        let rtl = self.layout.rtl;
        let mirror_main = self.mirror_main();
        let position = |start, extent, cross| {
            let main = if mirror_main {
                total - start - extent
            } else {
                start
            };
            self.axis.dimensions(main, cross)
        };
        let mut order = Vec::with_capacity(self.by_index.len() + self.dying_slots.len() + 3);
        if let Some(node) = self.nodes.header {
            let (x, y) = position(0.0, self.layout.header_extent, 0.0);
            tree.set_cell_origin(node, x, y);
            order.push(node);
        }
        for dying in &self.dying_slots {
            tree.set_cell_origin(dying.node, dying.x, dying.y);
            order.push(dying.node);
        }
        let pin = self
            .pin
            .bound()
            .filter(|&(_, node)| tree.is_cell_ready(node));
        let mut cells: Vec<_> = self
            .slots
            .iter()
            .enumerate()
            .filter_map(|(id, slot)| {
                let (index, node) = slot.bound()?;
                Some((crate::cast::u32_from_usize(id), index, node))
            })
            .collect();
        cells.sort_unstable_by_key(|&(_, index, _)| index);
        let mut sep_rects = Vec::new();
        let mut last_sep_row_start: Option<f32> = None;
        let sep_cfg = (!self.plan.uses_masonry())
            .then_some(self.layout.separator)
            .flatten()
            .filter(|s| s.thickness > 0.0 && s.color[3] > 0);
        for &(slot_id, index, node) in &cells {
            let idx = index as usize;
            let (col, span, row_main_start, row_main_extent) =
                if let Some(p) = self.plan.placement(idx, &self.prefix) {
                    (
                        usize::from(p.col),
                        usize::from(p.span).min(cols),
                        p.main_start,
                        p.main_extent,
                    )
                } else {
                    (
                        idx % cols,
                        1,
                        self.item_main_start(idx),
                        self.item_main_size(idx),
                    )
                };
            let col = if rtl && self.axis == ListAxis::Vertical {
                cols.saturating_sub(col + span)
            } else {
                col
            };
            let cross_pos = f32::from(u16::try_from(col).unwrap_or(u16::MAX))
                * (cell_cross + self.layout.cross_gap);
            let extent = self.sizes.get(&index).copied().unwrap_or(row_main_extent);
            let (x, y) = position(
                self.layout.header_extent + row_main_start,
                extent,
                cross_pos,
            );
            tree.set_cell_origin(node, x, y);
            if let Some(sep) = sep_cfg {
                let row_start = self.layout.header_extent + row_main_start;
                let has_next_row = if self.plan.uses_span_grid() {
                    self.plan.item_has_next_row(idx)
                } else {
                    ((idx / cols) + 1) * cols < self.len as usize
                };
                if has_next_row
                    && last_sep_row_start.is_none_or(|prev| (prev - row_start).abs() > HEIGHT_EPS)
                {
                    last_sep_row_start = Some(row_start);
                    let row_end = row_start + row_main_extent;
                    let sep_main = row_end + (self.layout.main_gap - sep.thickness).max(0.0) * 0.5;
                    let sep_cross_len = (cross - sep.inset_start - sep.inset_end).max(0.0);
                    let sep_cross_start = if rtl && self.axis == ListAxis::Vertical {
                        sep.inset_end
                    } else {
                        sep.inset_start
                    };
                    if sep_cross_len > 0.0 {
                        let (sx, sy) = position(sep_main, sep.thickness, sep_cross_start);
                        let (sw, sh) = self.axis.dimensions(sep.thickness, sep_cross_len);
                        sep_rects.push([sx, sy, sw, sh]);
                    }
                }
            }
            if self.animation.enabled {
                if self.animation.move_items
                    && let Some((old_x, old_y)) = self.prev_origins.remove(&slot_id)
                {
                    let cur_tx = tree
                        .motion_position(node, AnimProp::TranslateX)
                        .unwrap_or(0.0);
                    let cur_ty = tree
                        .motion_position(node, AnimProp::TranslateY)
                        .unwrap_or(0.0);
                    let dx = (old_x + cur_tx) - x;
                    let dy = (old_y + cur_ty) - y;
                    if dx.abs() > HEIGHT_EPS {
                        tree.animate(
                            node,
                            AnimProp::TranslateX,
                            Box::new(Spring {
                                x0: dx,
                                v0: 0.0,
                                target: 0.0,
                                stiffness: self.animation.stiffness,
                                damping: self.animation.damping,
                                threshold: crate::motion::RestThreshold::POINTS,
                            }),
                        );
                    }
                    if dy.abs() > HEIGHT_EPS {
                        tree.animate(
                            node,
                            AnimProp::TranslateY,
                            Box::new(Spring {
                                x0: dy,
                                v0: 0.0,
                                target: 0.0,
                                stiffness: self.animation.stiffness,
                                damping: self.animation.damping,
                                threshold: crate::motion::RestThreshold::POINTS,
                            }),
                        );
                    }
                }
                if self.animation.insert
                    && tree.is_cell_ready(node)
                    && self.pending_inserts.remove(&index)
                {
                    let _ = tree.write_alpha(node, 1);
                    tree.animate(
                        node,
                        AnimProp::Opacity,
                        Box::new(Spring {
                            x0: 1.0 / 255.0,
                            v0: 0.0,
                            target: 1.0,
                            stiffness: self.animation.stiffness,
                            damping: self.animation.damping,
                            threshold: crate::motion::RestThreshold::for_prop(AnimProp::Opacity),
                        }),
                    );
                }
            }
            let _ = tree.set_cull_paint(node, pin.is_some_and(|(pinned, _)| pinned == index));
            order.push(node);
        }
        self.prev_origins.clear();
        if let Some(node) = self.nodes.empty
            && self.len == 0
        {
            let (x, y) = position(self.layout.header_extent, self.empty_extent, 0.0);
            tree.set_cell_origin(node, x, y);
            order.push(node);
        }
        if let Some(node) = self.nodes.footer {
            let (x, y) = position(
                total - self.layout.footer_extent,
                self.layout.footer_extent,
                0.0,
            );
            tree.set_cell_origin(node, x, y);
            order.push(node);
        }
        if let Some(content) = self.nodes.content {
            tree.set_list_child_order(content, order);
            let seps = sep_cfg
                .filter(|_| !sep_rects.is_empty())
                .map(|sep| ListSeparatorCommands {
                    color: sep.color,
                    rects: sep_rects,
                });
            tree.set_list_separators(content, seps);
        }
        self.place_chrome(tree, offset, main, cross);
    }

    pub(super) fn place_chrome(&self, tree: &mut Tree, offset: f32, main: f32, cross: f32) {
        let total = self.total_extent();
        let mirror_main = self.mirror_main();
        let pin = self
            .pin
            .bound()
            .filter(|&(_, node)| tree.is_cell_ready(node));
        if let Some(container) = self.nodes.pin {
            let (extent, translate) = if let Some((_, node)) = pin {
                let extent = tree
                    .rect(node)
                    .map_or(0.0, |rect| self.axis.dimensions(rect.w, rect.h).0);
                let (_, next) = self.sticky_at(offset, main);
                let shift = sticky_translate(next, self.logical_offset(offset, main), extent);
                let (x, y) = self
                    .axis
                    .dimensions(if mirror_main { main - extent } else { 0.0 }, 0.0);
                tree.set_cell_origin(node, x, y);
                (extent, if mirror_main { -shift } else { shift })
            } else {
                (0.0, 0.0)
            };
            let (w, h) = self.axis.dimensions(extent, cross);
            crate::tree::scroll::set_list_container_extent(tree, container, w, h);
            let (x, y) = self.axis.dimensions(translate, 0.0);
            let _ = tree.set_transform(container, x, y, 0.0, 1.0);
        }
        let (x, y) = self.axis.dimensions(thumb_offset(main, total, offset), 0.0);
        if let Some(id) = self.nodes.v_thumb {
            let _ = tree.set_transform(id, 0.0, y, 0.0, 1.0);
        }
        if let Some(id) = self.nodes.h_thumb {
            let _ = tree.set_transform(id, x, 0.0, 0.0, 1.0);
        }
    }
}

pub(super) fn measured(tree: &mut Tree, node: NodeId, axis: ListAxis, cross: f32) -> Option<f32> {
    let (w, h) = tree.layout_list_cell(node, axis, cross).ok()?;
    Some(axis.dimensions(w, h).0)
}
