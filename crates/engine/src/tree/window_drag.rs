//! Paint-ordered projection of desktop window drag/no-drag regions.

use super::hit::SubtreeHitPolicy;
use super::node::PaintFlags;
use super::{NodeId, PointerEvents, Rect, Tree};
pub use crate::scene::{DragRegionKind, WindowDragRegion};

impl Tree {
    /// Enables or disables paint-ordered window drag region projection for desktop hosts.
    pub fn set_window_drag_regions_enabled(&mut self, enabled: bool) {
        self.interaction.window_drag_regions_enabled = enabled;
    }

    pub fn window_drag_regions_enabled(&self) -> bool {
        self.interaction.window_drag_regions_enabled
    }

    /// Active drag envelopes (default titlebar area plus visible explicit `app-drag` bounds).
    pub(super) fn drag_region_envelopes(&self) -> Vec<Rect> {
        let mut envelopes = Vec::new();
        let titlebar = self.viewport.titlebar_area();
        if !titlebar.is_empty() {
            envelopes.push(titlebar);
        }
        for (&id, &region) in &self.interaction.app_regions {
            if region == ::style::AppRegion::Drag
                && self.is_drag_region_active(id)
                && let Ok(bounds) = self.visible_scene_rect(id)
                && !bounds.is_empty()
            {
                envelopes.push(bounds);
            }
        }
        envelopes
    }

    /// Paint-ordered window drag and no-drag regions in scene points.
    ///
    /// Hosts hit-test this slice in reverse order so the topmost painted node wins.
    /// Returns an empty list immediately when disabled (mobile/headless hosts) or when
    /// neither a titlebar area nor an explicit `app-drag` node is active.
    pub fn window_drag_regions(&self) -> Vec<WindowDragRegion> {
        if !self.interaction.window_drag_regions_enabled || !self.layout.laid_out {
            return Vec::new();
        }
        let envelopes = self.drag_region_envelopes();
        if envelopes.is_empty() {
            return Vec::new();
        }
        let mut regions = Vec::new();
        let titlebar = self.viewport.titlebar_area();
        if !titlebar.is_empty() {
            regions.push(WindowDragRegion {
                bounds: titlebar,
                kind: DragRegionKind::Drag,
            });
        }
        if let Some(root) = self.store.root {
            self.collect_drag_regions(root, true, &envelopes, &mut regions);
        }
        regions
    }

    fn is_drag_region_active(&self, id: NodeId) -> bool {
        let mut current = Some(id);
        let mut is_self = true;
        while let Some(node_id) = current {
            let Some(node) = self.get(node_id) else {
                return false;
            };
            if node.hidden_from_paint() {
                return false;
            }
            match self.hit_ctx().node_hit_policy(node_id) {
                SubtreeHitPolicy::SkipSubtree => return false,
                SubtreeHitPolicy::SelfOnly if !is_self => return false,
                _ => {}
            }
            if is_self && node.pointer_events() == PointerEvents::BoxNone {
                return false;
            }
            is_self = false;
            current = node.parent();
        }
        true
    }

    fn collect_drag_regions(
        &self,
        id: NodeId,
        ancestor_interactive: bool,
        envelopes: &[Rect],
        out: &mut Vec<WindowDragRegion>,
    ) {
        if !ancestor_interactive {
            return;
        }
        let Some(node) = self.get(id) else {
            return;
        };
        if node.hidden_from_paint() {
            return;
        }
        let (self_allows_hit, children_interactive) = match self.hit_ctx().node_hit_policy(id) {
            SubtreeHitPolicy::SkipSubtree => return,
            SubtreeHitPolicy::SelfOnly => (true, false),
            SubtreeHitPolicy::SelfAndChildren(_) => {
                (node.pointer_events() != PointerEvents::BoxNone, true)
            }
        };

        let bounds = self.visible_scene_rect(id).ok();
        if (node.is_scroll() || node.paint_flags().contains(PaintFlags::CLIP))
            && let Some(clip) = bounds
            && !envelopes.iter().any(|env| clip.intersects(*env))
        {
            return;
        }

        if self_allows_hit {
            let pv_ctx = super::platform_view::PlatformViewCtx::new(
                &self.store,
                &self.layout,
                self.hit_ctx(),
            );
            let hit_bounds = super::platform_view::platform_hit_bounds(pv_ctx, id)
                .or(bounds)
                .filter(|rect| !rect.is_empty());
            match self.interaction.app_regions.get(&id).copied() {
                Some(::style::AppRegion::Drag) => {
                    if let Some(rect) = bounds.filter(|rect| !rect.is_empty())
                        && envelopes.iter().any(|env| rect.intersects(*env))
                    {
                        out.push(WindowDragRegion {
                            bounds: rect,
                            kind: DragRegionKind::Drag,
                        });
                    }
                }
                Some(::style::AppRegion::NoDrag) => {
                    if let Some(rect) = hit_bounds
                        && envelopes.iter().any(|env| rect.intersects(*env))
                    {
                        out.push(WindowDragRegion {
                            bounds: rect,
                            kind: DragRegionKind::NoDrag,
                        });
                    }
                }
                None | Some(::style::AppRegion::None) => {
                    if node.blocks_window_drag()
                        && let Some(rect) = hit_bounds
                        && envelopes.iter().any(|env| rect.intersects(*env))
                    {
                        out.push(WindowDragRegion {
                            bounds: rect,
                            kind: DragRegionKind::NoDrag,
                        });
                    }
                }
            }
        }

        if !children_interactive {
            return;
        }
        if let Some(ordered) = self.ordered_children(id, false) {
            for child in ordered {
                self.collect_drag_regions(child, true, envelopes, out);
            }
        } else if let Some(order) = self.store.list_child_order.get(&id) {
            for &child in order {
                self.collect_drag_regions(child, true, envelopes, out);
            }
        } else {
            let mut child = node.first_child();
            while let Some(child_id) = child {
                self.collect_drag_regions(child_id, true, envelopes, out);
                child = self.get(child_id).and_then(|node| node.next());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Error;
    use crate::input::{EventKind, EventPhase};
    use crate::text::MonoShaper;
    use ::style::{StylePatch, StyleValue};

    fn hit_drag(regions: &[WindowDragRegion], x: f32, y: f32) -> bool {
        for region in regions.iter().rev() {
            if region.bounds.contains(x, y) {
                return region.kind == DragRegionKind::Drag;
            }
        }
        false
    }

    fn apply_style(
        tree: &mut Tree,
        node: NodeId,
        entries: &[(&str, StyleValue<'_>)],
    ) -> Result<(), Error> {
        let patch = StylePatch::parse(entries.iter().copied()).unwrap();
        tree.set_inline_style(node, Some(patch))?;
        Ok(())
    }

    fn setup_tree() -> Result<(Tree, NodeId), Error> {
        let mut tree = Tree::new(MonoShaper::default());
        tree.set_window_drag_regions_enabled(true);
        tree.set_viewport(0.0, 0.0, 800.0, 600.0)?;
        tree.set_titlebar_area(Rect {
            x: 70.0,
            y: 0.0,
            w: 730.0,
            h: 32.0,
        })?;
        let root = tree.view()?;
        apply_style(
            &mut tree,
            root,
            &[
                ("width", StyleValue::Number(800.0)),
                ("height", StyleValue::Number(600.0)),
            ],
        )?;
        tree.store.root = Some(root);
        Ok((tree, root))
    }

    #[test]
    fn disabled_host_short_circuits_even_with_app_drag() -> Result<(), Error> {
        let (mut tree, root) = setup_tree()?;
        tree.set_window_drag_regions_enabled(false);
        apply_style(&mut tree, root, &[("appRegion", StyleValue::Str("drag"))])?;
        tree.layout()?;
        assert!(tree.window_drag_regions().is_empty());
        Ok(())
    }

    #[test]
    fn focusable_keyboard_hover_wheel_and_scroll_do_not_block_titlebar_drag() -> Result<(), Error> {
        let (mut tree, root) = setup_tree()?;
        // DevTools Workbench pattern: full-window focusable + key + hover + wheel + secondaryClick.
        tree.set_focusable(root, true)?;
        for kind in [
            EventKind::Key,
            EventKind::KeyDown,
            EventKind::Hover,
            EventKind::Leave,
            EventKind::Wheel,
            EventKind::SecondaryClick,
        ] {
            tree.set_event_listener(root, kind, EventPhase::Bubble, true)?;
        }
        // Full-window scroll container under the titlebar must not block drag either.
        let scroll = tree.scroll()?;
        apply_style(
            &mut tree,
            scroll,
            &[
                ("position", StyleValue::Str("absolute")),
                ("left", StyleValue::Number(0.0)),
                ("top", StyleValue::Number(0.0)),
                ("width", StyleValue::Number(800.0)),
                ("height", StyleValue::Number(600.0)),
            ],
        )?;
        tree.add_child(root, scroll)?;
        tree.layout()?;

        let regions = tree.window_drag_regions();
        assert!(hit_drag(&regions, 200.0, 16.0));
        // Traffic light area [0, 70) is outside titlebarArea.
        assert!(!hit_drag(&regions, 20.0, 16.0));
        // Below titlebar is not draggable.
        assert!(!hit_drag(&regions, 200.0, 40.0));
        Ok(())
    }

    #[test]
    fn sibling_overlay_button_and_hit_slop_block_explicit_drag() -> Result<(), Error> {
        let (mut tree, root) = setup_tree()?;
        let drag_bg = tree.view()?;
        apply_style(
            &mut tree,
            drag_bg,
            &[
                ("position", StyleValue::Str("absolute")),
                ("left", StyleValue::Number(0.0)),
                ("top", StyleValue::Number(100.0)),
                ("width", StyleValue::Number(400.0)),
                ("height", StyleValue::Number(48.0)),
                ("appRegion", StyleValue::Str("drag")),
            ],
        )?;
        let save_btn = tree.view()?;
        apply_style(
            &mut tree,
            save_btn,
            &[
                ("position", StyleValue::Str("absolute")),
                ("left", StyleValue::Number(100.0)),
                ("top", StyleValue::Number(110.0)),
                ("width", StyleValue::Number(60.0)),
                ("height", StyleValue::Number(24.0)),
                ("zIndex", StyleValue::Number(10.0)),
            ],
        )?;
        tree.set_event_listener(save_btn, EventKind::Click, EventPhase::Bubble, true)?;
        tree.set_hit_slop(save_btn, [8.0, 8.0, 8.0, 8.0])?;
        tree.add_child(root, save_btn)?;
        tree.add_child(root, drag_bg)?;
        tree.layout()?;

        let regions = tree.window_drag_regions();
        // Drag background is draggable outside the button + hitSlop.
        assert!(hit_drag(&regions, 40.0, 120.0));
        // Sibling button with higher zIndex blocks drag inside its box.
        assert!(!hit_drag(&regions, 120.0, 120.0));
        // Expanded hitSlop region (6pt above top=110 -> y=104) also blocks drag.
        assert!(!hit_drag(&regions, 120.0, 104.0));
        Ok(())
    }

    #[test]
    fn pointer_events_none_and_box_only_follow_hit_policy() -> Result<(), Error> {
        let (mut tree, root) = setup_tree()?;
        let none_wrap = tree.view()?;
        apply_style(
            &mut tree,
            none_wrap,
            &[
                ("position", StyleValue::Str("absolute")),
                ("left", StyleValue::Number(100.0)),
                ("top", StyleValue::Number(0.0)),
                ("width", StyleValue::Number(100.0)),
                ("height", StyleValue::Number(32.0)),
                ("pointerEvents", StyleValue::Str("none")),
            ],
        )?;
        let hidden_btn = tree.view()?;
        apply_style(
            &mut tree,
            hidden_btn,
            &[
                ("width", StyleValue::Number(100.0)),
                ("height", StyleValue::Number(32.0)),
            ],
        )?;
        tree.set_event_listener(hidden_btn, EventKind::Click, EventPhase::Bubble, true)?;
        tree.add_child(none_wrap, hidden_btn)?;
        tree.add_child(root, none_wrap)?;

        let box_only = tree.view()?;
        apply_style(
            &mut tree,
            box_only,
            &[
                ("position", StyleValue::Str("absolute")),
                ("left", StyleValue::Number(250.0)),
                ("top", StyleValue::Number(0.0)),
                ("width", StyleValue::Number(100.0)),
                ("height", StyleValue::Number(32.0)),
                ("pointerEvents", StyleValue::Str("box-only")),
            ],
        )?;
        let child_btn = tree.view()?;
        apply_style(
            &mut tree,
            child_btn,
            &[
                ("width", StyleValue::Number(100.0)),
                ("height", StyleValue::Number(32.0)),
            ],
        )?;
        tree.set_event_listener(child_btn, EventKind::Click, EventPhase::Bubble, true)?;
        tree.add_child(box_only, child_btn)?;
        tree.add_child(root, box_only)?;
        tree.layout()?;

        let regions = tree.window_drag_regions();
        // Inside pointerEvents:none, descendant button does not block titlebar drag.
        assert!(hit_drag(&regions, 150.0, 16.0));
        // Inside pointerEvents:box-only (which itself has no click listener), descendant button is unreachable.
        assert!(hit_drag(&regions, 300.0, 16.0));
        Ok(())
    }
}
