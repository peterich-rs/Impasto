//! Render tree. Layout goes through Taffy. Positions, hits, and gestures stay on this type.

mod compositor_motion;
mod constraints;
pub use constraints::{
    AnchorAlign, AnchorBoundary, AnchorConstraint, AnchorTarget, BoundsLink, BoundsLinkMode,
    Constraint, NodeRectChange, ObservationMask, Side,
};
mod debug;
#[cfg(debug_assertions)]
mod dev_error;
mod geometry;
mod gesture;
pub use gesture::FocusOrientation;
mod hit;
mod layout;
mod layout_arena;
pub mod list;
mod motion_graph;
mod node;
#[doc(hidden)]
pub mod ops;
mod paint_props;
#[cfg(feature = "test-support")]
#[doc(hidden)]
pub mod picture_id;
#[cfg(not(feature = "test-support"))]
pub(crate) mod picture_id;
#[doc(hidden)]
pub mod platform_view;
mod record;
mod repaint;
mod scroll;
mod semantics;
mod shader;
mod store;
mod style;
mod style_presets;
pub use self::style::{InsetMode, StateStyle, StyleDebug};
mod text;
#[doc(hidden)]
pub mod topology;
mod viewport;
mod window_drag;

pub use crate::geometry::{NodeId, Rect};
pub use crate::style::PointerEvents;

bitflags::bitflags! {
    /// Runtime states consumed by styles, input and semantics.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct NodeState: u16 {
        const HOVERED = crate::style::tailwind::state::HOVERED;
        const ACTIVE = crate::style::tailwind::state::PRESSED;
        const FOCUSED = crate::style::tailwind::state::FOCUSED;
        const FOCUS_VISIBLE = crate::style::tailwind::state::FOCUS_VISIBLE;
        const FOCUS_WITHIN = crate::style::tailwind::state::FOCUS_WITHIN;
        const DISABLED = crate::style::tailwind::state::DISABLED;
        const SELECTED = crate::style::tailwind::state::SELECTED;
        const CHECKED = crate::style::tailwind::state::CHECKED;
        const EXPANDED = crate::style::tailwind::state::EXPANDED;
        const INVALID = crate::style::tailwind::state::INVALID;
        const INDETERMINATE = crate::style::tailwind::state::INDETERMINATE;
        const ARIA_PRESSED = crate::style::tailwind::state::ARIA_PRESSED;
        const BUSY = crate::style::tailwind::state::BUSY;
    }
}
pub use crate::scene::ScrollValueSource;
pub use debug::{DebugAxis, LayoutIssue};
#[cfg(debug_assertions)]
pub use dev_error::{DevErrorCategory, DevErrorOverlay};
pub use layout::{LayoutCause, LayoutTrace, RootLayoutTrigger, TextProbeTrace};
pub use layout_arena::{LayoutSpec, MAX_MASONRY_COLUMNS};
pub use motion_graph::{MotionBindingId, ScrollProgramBlock, TimelineEndEvent};
pub use node::{
    Alignment, AxisSize, BoxEdge, Discarded, DragClaim, Edges, FocusDirection, Gesture, GridLine,
    Inset, Justify, PanelAlign, RowCrossAlign, ScrollChainMode, ScrollEdge, SubtreeSpace,
    TrackSize,
};
pub use platform_view::PlatformViewPlacement;
pub use repaint::{
    FrameRepaintBatch, FrameRepaintRecord, NodeRepaintStats, PaintPath, PickedViewEvent,
    RemoteOverlayConfig, RepaintReason,
};
pub use scroll::ScrollSample;
pub use text::{InlineAnchor, TextLink};
pub use window_drag::{DragRegionKind, WindowDragRegion};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MotionOrigin {
    Imperative,
    Transition,
}

#[cfg(test)]
use crate::geometry::MAX_GENERATION;

/// Initial configuration for [`Tree::with_config`].
///
/// Defaults live here at the external construction boundary so internal engine
/// subsystems receive explicit parameters without hidden fallbacks.
pub struct TreeConfig {
    pub text_scale: f32,
    pub pixel_scale: f32,
    pub class_env: crate::style::tailwind::ClassEnvironment,
    pub tailwind: crate::style::tailwind::Tailwind,
}

impl Default for TreeConfig {
    fn default() -> Self {
        Self {
            text_scale: 1.0,
            pixel_scale: 1.0,
            class_env: crate::style::tailwind::ClassEnvironment::default(),
            tailwind: crate::style::tailwind::Tailwind::with_default_tokens(),
        }
    }
}

/// Render tree. `layout` writes positions. `pointer` updates click and drag.
///
/// The shaper is erased here so one tree type serves the test shaper and the
/// host's Skia shaper. The trait is not `Send`: the typography
/// context stays on the UI thread, and so does the tree.
pub struct Tree {
    store: store::NodeStore,
    #[doc(hidden)]
    pub drivers: list::DriverSet,
    layout: layout::LayoutEngine,
    /// Press, drag, hover, focus, and cursor state. Structure edits do not clear routes.
    interaction: gesture::InteractionState,
    motion: scroll::MotionScrollEngine,
    scene: record::SceneState,
    constraints: constraints::Constraints,
    semantics: semantics::SemanticsEngine,
    viewport: viewport::ViewportState,
    /// Developer diagnostics. Off by default; see `tree/debug.rs`.
    debug: debug::DebugState,
    style: style::StyleEngine,
}

#[cfg(test)]
mod slot_tests {
    use super::{MAX_GENERATION, Tree};
    use crate::{Error, text::MonoShaper};

    #[test]
    fn recycled_slot_rejects_the_previous_id() -> Result<(), Error> {
        let mut tree = Tree::new(MonoShaper::default());
        let text = tree.text("Hi", 16.0, [0, 0, 0, 255])?;
        let stale = text;
        tree.retire(text.index);
        let reused = tree.text("Yo", 16.0, [0, 0, 0, 255])?;
        assert_eq!(reused.index, stale.index);
        assert!(matches!(
            tree.set_text(stale, "no"),
            Err(Error::UnknownNode)
        ));
        tree.set_text(reused, "Ok")?;
        Ok(())
    }

    #[test]
    fn removed_child_can_be_inserted_until_discard_detached() -> Result<(), Error> {
        let mut tree = Tree::new(MonoShaper::default());
        let parent = tree.column(0.0)?;
        let child = tree.text("Hi", 16.0, [0, 0, 0, 255])?;
        tree.add_child(parent, child)?;
        tree.remove(parent, child)?;
        tree.set_text(child, "still")?;
        tree.add_child(parent, child)?;
        assert_eq!(tree.parent(child)?, Some(parent));
        assert!(tree.discard_detached().ids.is_empty());
        let anchor = tree.text("A", 16.0, [0, 0, 0, 255])?;
        let extra = tree.text("B", 16.0, [0, 0, 0, 255])?;
        tree.add_child(parent, anchor)?;
        tree.remove(parent, anchor)?;
        tree.insert(parent, extra, Some(anchor))?;
        assert_eq!(tree.parent(extra)?, Some(parent));
        tree.remove(parent, child)?;
        tree.remove(parent, child)?;
        let retired = tree.discard_detached();
        assert!(retired.ids.contains(&child));
        assert!(matches!(tree.parent(child), Err(Error::UnknownNode)));
        Ok(())
    }

    #[test]
    fn remove_keeps_taffy_and_the_metrics() -> Result<(), Error> {
        let mut tree = Tree::new(MonoShaper::default());
        let parent = tree.column(0.0)?;
        let child = tree.text("Hi", 16.0, [0, 0, 0, 255])?;
        tree.add_child(parent, child)?;
        tree.layout()?;
        tree.remove(parent, child)?;
        let node = tree.node(child)?;
        assert!(node.has_layout());
        assert!(node.text().and_then(|text| text.metrics.as_ref()).is_some());
        assert!(tree.detach(parent, child)?.is_empty());
        assert!(tree.store.pending_discard.is_empty());
        assert!(tree.node(child)?.has_layout());
        let retired = tree.discard(child)?;
        assert!(retired.ids.contains(&child));
        assert!(matches!(tree.node(child), Err(Error::UnknownNode)));
        Ok(())
    }

    #[test]
    fn generation_cap_retires_the_slot() -> Result<(), Error> {
        let mut tree = Tree::new(MonoShaper::default());
        let text = tree.text("Hi", 16.0, [0, 0, 0, 255])?;
        let index = text.index;
        tree.store.nodes.topo[index as usize].generation = MAX_GENERATION;
        tree.retire(index);
        let next = tree.text("Yo", 16.0, [0, 0, 0, 255])?;
        assert_ne!(next.index, index);
        Ok(())
    }

    #[test]
    fn revive_rebuilds_taffy_after_release() -> Result<(), Error> {
        let mut tree = Tree::new(MonoShaper::default());
        let parent = tree.column(0.0)?;
        let child = tree.text("Hi", 16.0, [0, 0, 0, 255])?;
        tree.add_child(parent, child)?;
        tree.layout()?;
        tree.detach(parent, child)?;
        tree.release_taffy(child)?;
        assert!(!tree.node(child)?.has_layout());
        tree.add_child(parent, child)?;
        assert!(tree.node(child)?.has_layout());
        tree.layout()?;
        assert!(tree.rect(child)?.w > 0.0);
        Ok(())
    }
}

#[cfg(test)]
mod canvas_tests {
    use std::sync::Arc;

    use super::node::{LayoutFlags, PaintFlags};
    use super::{NodeId, Tree};
    use crate::{Error, text::MonoShaper};

    fn near(actual: Option<(f32, f32)>, expected: (f32, f32)) -> bool {
        actual.is_some_and(|(x, y)| {
            (x - expected.0).abs() < 1.0e-3 && (y - expected.1).abs() < 1.0e-3
        })
    }

    fn canvas_with(sources: &[&str]) -> crate::scene::CanvasList {
        let images = sources
            .iter()
            .map(|source| crate::scene::CanvasImageRef {
                source: Arc::<str>::from(*source),
            })
            .collect::<Vec<_>>()
            .into_boxed_slice();
        crate::scene::CanvasList {
            body: Arc::new(crate::scene::CanvasBody {
                ops: Box::new([]),
                images,
                isolation: crate::scene::CanvasIsolation::Shared,
                bytes: 0,
            }),
        }
    }

    #[test]
    fn canvas_picture_bit_stays_independent_of_list_rows() -> Result<(), Error> {
        let mut tree = Tree::new(MonoShaper::default());
        let parent = tree.column(0.0)?;
        let row = tree.sized(40.0, 24.0)?;
        tree.add_child(parent, row)?;
        tree.layout()?;
        let passes = tree.layout_passes();
        tree.node_mut(parent)?
            .paint_flags_mut()
            .remove(PaintFlags::REPAINT_DIRTY);
        tree.node_mut(row)?
            .paint_flags_mut()
            .remove(PaintFlags::REPAINT_DIRTY);

        tree.set_canvas(row, Some(crate::scene::CanvasList::empty()))?;
        assert!(
            tree.node(row)?
                .paint_flags()
                .contains(PaintFlags::PICTURE_FROM_CANVAS)
        );
        assert!(
            !tree
                .node(row)?
                .paint_flags()
                .contains(PaintFlags::PICTURE_OWNER)
        );
        assert!(tree.is_picture_owner(row));
        assert!(
            tree.node(row)?
                .paint_flags()
                .contains(PaintFlags::REPAINT_DIRTY)
        );
        assert!(
            tree.node(parent)?
                .paint_flags()
                .contains(PaintFlags::REPAINT_DIRTY)
        );
        assert!(
            !tree
                .node(row)?
                .layout_flags()
                .contains(LayoutFlags::LAYOUT_DIRTY)
        );
        assert!(!tree.needs_layout());
        assert_eq!(tree.layout_passes(), passes);
        tree.record()?;
        assert!(tree.scene.pictures.contains_key(&row));
        assert_eq!(
            tree.scene
                .subtree_layers
                .get(&parent)
                .map(|summary| summary.picture_owners),
            Some(true)
        );

        // Replacing the list does not clear the list-row bit or dirty the parent
        // again: this node was already a picture owner.
        tree.set_picture_owner(row, true)?;
        tree.node_mut(parent)?
            .paint_flags_mut()
            .remove(PaintFlags::REPAINT_DIRTY);
        tree.set_canvas(row, Some(crate::scene::CanvasList::empty()))?;
        assert!(
            tree.node(row)?
                .paint_flags()
                .contains(PaintFlags::PICTURE_OWNER)
        );
        assert!(
            tree.node(row)?
                .paint_flags()
                .contains(PaintFlags::PICTURE_FROM_CANVAS)
        );
        assert!(
            !tree
                .node(parent)?
                .paint_flags()
                .contains(PaintFlags::REPAINT_DIRTY)
        );
        assert!(!tree.needs_layout());

        tree.set_picture_owner(row, false)?;
        assert!(
            !tree
                .node(row)?
                .paint_flags()
                .contains(PaintFlags::PICTURE_OWNER)
        );
        assert!(
            tree.node(row)?
                .paint_flags()
                .contains(PaintFlags::PICTURE_FROM_CANVAS)
        );
        assert!(tree.node(row)?.canvas().is_some());
        assert!(tree.is_picture_owner(row));

        tree.set_picture_owner(row, true)?;
        tree.set_canvas(row, None)?;
        assert!(
            tree.node(row)?
                .paint_flags()
                .contains(PaintFlags::PICTURE_OWNER)
        );
        assert!(
            !tree
                .node(row)?
                .paint_flags()
                .contains(PaintFlags::PICTURE_FROM_CANVAS)
        );
        assert!(tree.node(row)?.canvas().is_none());
        assert!(tree.is_picture_owner(row));
        tree.record()?;
        assert!(tree.scene.pictures.contains_key(&row));

        tree.set_picture_owner(row, false)?;
        assert!(!tree.is_picture_owner(row));
        tree.set_canvas(row, Some(crate::scene::CanvasList::empty()))?;
        tree.set_picture_owner(row, false)?;
        assert!(tree.is_picture_owner(row));
        assert!(tree.node(row)?.canvas().is_some());
        Ok(())
    }

    #[test]
    fn canvas_owner_paints_after_its_parent_background() -> Result<(), Error> {
        let mut tree = Tree::new(MonoShaper::default());
        let parent = tree.sized(100.0, 80.0)?;
        tree.node_mut(parent)?.write_paint(|paint| {
            paint.fill = Some([10, 20, 30, 255]);
        });
        let canvas = tree.sized(80.0, 40.0)?;
        tree.add_child(parent, canvas)?;
        tree.layout()?;
        tree.set_canvas(canvas, Some(crate::scene::CanvasList::empty()))?;
        tree.record()?;

        let layers = &tree.scene.layers;
        let root = &layers.layers[layers.root.0 as usize];
        let crate::scene::LayerKind::Picture { picture } = root.kind else {
            panic!("parent background should be the first picture");
        };
        let background = layers.picture(picture).expect("background picture");
        assert!(matches!(
            background.commands().first(),
            Some(crate::scene::Command::Rect {
                color: [10, 20, 30, 255],
                ..
            })
        ));
        let owner = &layers.layers[root.next.expect("canvas offset").0 as usize];
        let child = &layers.layers[owner.first_child.expect("canvas picture").0 as usize];
        let crate::scene::LayerKind::Picture { picture } = child.kind else {
            panic!("canvas owner should contain its picture");
        };
        let canvas = layers.picture(picture).expect("canvas picture");
        assert!(matches!(
            canvas.commands().first(),
            Some(crate::scene::Command::Canvas { .. })
        ));
        Ok(())
    }

    #[test]
    fn canvas_command_sits_in_the_content_box() -> Result<(), Error> {
        let mut tree = Tree::new(MonoShaper::default());
        let host = tree.sized(100.0, 80.0)?;
        tree.set_padding(host, 10.0)?;
        tree.node_mut(host)?.write_paint(|paint| {
            paint.fill = Some([10, 20, 30, 255]);
            paint.outline_width = 2.0;
            paint.outline_color = [1, 2, 3, 255];
        });
        let child = tree.sized(8.0, 8.0)?;
        tree.node_mut(child)?
            .write_paint(|paint| paint.fill = Some([9, 9, 9, 255]));
        tree.add_child(host, child)?;
        tree.layout()?;
        tree.set_canvas(host, Some(crate::scene::CanvasList::empty()))?;
        assert!(!tree.needs_layout());

        let stored_x = tree.node(host)?.x() + tree.node(host)?.content_x();
        let stored_y = tree.node(host)?.y() + tree.node(host)?.content_y();
        let content_w = tree.node(host)?.content_w();
        let content_h = tree.node(host)?.content_h();
        assert!(tree.node(host)?.content_x() > 0.0 && tree.node(host)?.content_y() > 0.0);
        assert!(content_w > 0.0 && content_h > 0.0);

        let list = tree.record()?;
        let canvas_at = list.commands.iter().position(|command| {
            matches!(
                command,
                crate::scene::Command::Canvas { x, y, width, height, .. }
                    if *x == stored_x && *y == stored_y && *width == content_w && *height == content_h
            )
        });
        let Some(canvas_at) = canvas_at else {
            panic!("missing canvas at the content box");
        };
        let fill_at = list.commands.iter().position(|command| {
            matches!(
                command,
                crate::scene::Command::Rect {
                    color: [10, 20, 30, 255],
                    ..
                }
            )
        });
        let outline_at = list.commands.iter().position(|command| {
            matches!(command, crate::scene::Command::Rect { stroke_width, .. } if *stroke_width > 0.0)
        });
        let child_at = list.commands.iter().position(|command| {
            matches!(
                command,
                crate::scene::Command::Rect {
                    color: [9, 9, 9, 255],
                    ..
                }
            )
        });
        assert!(fill_at.is_some_and(|index| index < canvas_at));
        assert!(outline_at.is_some_and(|index| index < canvas_at));
        assert!(child_at.is_some_and(|index| index > canvas_at));

        let mut empty = Tree::new(MonoShaper::default());
        let blank = empty.column(0.0)?;
        empty.layout()?;
        assert_eq!(empty.node(blank)?.content_w(), 0.0);
        assert_eq!(empty.node(blank)?.content_h(), 0.0);
        empty.set_canvas(blank, Some(crate::scene::CanvasList::empty()))?;
        let hidden = empty.record()?;
        assert!(
            hidden
                .commands
                .iter()
                .all(|command| !matches!(command, crate::scene::Command::Canvas { .. }))
        );
        Ok(())
    }

    #[test]
    fn canvas_sources_join_the_census_until_cleared_or_retired() -> Result<(), Error> {
        let mut tree = Tree::new(MonoShaper::default());
        let host = tree.sized(32.0, 32.0)?;
        let photo = tree.image("asset:photo", 8.0, 8.0)?;
        tree.add_child(host, photo)?;
        tree.set_canvas(host, Some(canvas_with(&["asset:photo", "asset:mark"])))?;
        let counts = tree.image_census();
        assert_eq!(counts.counts.get("asset:photo").copied(), Some(2));
        assert_eq!(counts.counts.get("asset:mark").copied(), Some(1));

        tree.set_canvas(host, Some(canvas_with(&["asset:mark"])))?;
        let counts = tree.image_census();
        assert_eq!(counts.counts.get("asset:photo").copied(), Some(1));
        assert_eq!(counts.counts.get("asset:mark").copied(), Some(1));

        tree.set_canvas(host, None)?;
        let counts = tree.image_census();
        assert_eq!(counts.counts.get("asset:photo").copied(), Some(1));
        assert!(counts.counts.get("asset:mark").is_none());

        tree.set_canvas(host, Some(canvas_with(&["asset:gone"])))?;
        assert_eq!(
            tree.image_census().counts.get("asset:gone").copied(),
            Some(1)
        );
        tree.discard(host)?;
        assert!(tree.image_census().counts.is_empty());
        Ok(())
    }

    #[test]
    fn canvas_local_undoes_scroll_and_the_node_transform() -> Result<(), Error> {
        let mut tree = Tree::new(MonoShaper::default());
        tree.set_viewport(0.0, 0.0, 100.0, 80.0)?;
        let scroll = tree.scroll()?;
        tree.set_max_size(scroll, 80.0, 60.0)?;
        let outer = tree.transform()?;
        tree.set_transform(outer, 4.0, 5.0, 0.0, 1.0)?;
        let node = tree.transform()?;
        tree.set_size(node, 200.0, 240.0)?;
        tree.set_padding(node, 6.0)?;
        tree.add_child(outer, node)?;
        tree.add_child(scroll, outer)?;
        tree.layout()?;
        tree.set_transform(node, 12.0, 18.0, 0.0, 1.0)?;
        tree.set_scroll_offset(scroll, 30.0, 40.0)?;

        let (bx, by) = tree.layout_point(node)?;
        let content_x = tree.node(node)?.content_x();
        let content_y = tree.node(node)?.content_y();
        let (scroll_x, scroll_y) = tree.node(scroll)?.scroll_paint();
        assert!(content_x > 0.0 && content_y > 0.0);
        assert_ne!((scroll_x, scroll_y), (0.0, 0.0));
        let cx = 8.0;
        let cy = 5.0;
        let px = bx + content_x + cx;
        let py = by + content_y + cy;
        let scene_x = px - scroll_x + 12.0 + 4.0;
        let scene_y = py - scroll_y + 18.0 + 5.0;
        assert!(near(tree.canvas_local(node, scene_x, scene_y), (cx, cy)));
        assert_ne!(
            tree.hit_ctx().scene_to_layout(node, scene_x, scene_y),
            Some((px, py))
        );

        tree.set_transform(node, 12.0, 18.0, std::f32::consts::FRAC_PI_4, 1.5)?;
        let scene = tree.hit_ctx().layout_to_scene(node, px, py);
        assert!(scene.is_some());
        if let Some((sx, sy)) = scene {
            assert!(near(tree.canvas_local(node, sx, sy), (cx, cy)));
        }

        tree.set_transform(node, 1.0, 1.0, 0.0, 0.0)?;
        assert!(tree.canvas_local(node, scene_x, scene_y).is_none());

        tree.set_transform(node, 12.0, 18.0, 0.0, 1.0)?;
        tree.node_mut(node)?
            .layout_flags_mut()
            .insert(LayoutFlags::HIDDEN);
        assert!(tree.canvas_local(node, scene_x, scene_y).is_none());
        assert!(
            tree.canvas_local(
                NodeId {
                    index: 9,
                    generation: 3
                },
                0.0,
                0.0
            )
            .is_none()
        );
        Ok(())
    }

    #[test]
    fn canvas_culling_tracks_nested_clips_scroll_and_resize() -> Result<(), Error> {
        let mut tree = Tree::new(MonoShaper::default());
        tree.set_viewport(0.0, 0.0, 140.0, 100.0)?;
        let outer = tree.scroll()?;
        let page = tree.column(0.0)?;
        let clip = tree.clip(12.0)?;
        let inner = tree.scroll()?;
        let stack = tree.column(0.0)?;
        let spacer = tree.sized(80.0, 130.0)?;
        let canvas = tree.sized(80.0, 40.0)?;
        let tail = tree.sized(80.0, 100.0)?;
        let below = tree.sized(80.0, 200.0)?;
        tree.set_size(outer, 100.0, 80.0)?;
        tree.set_size(clip, 100.0, 80.0)?;
        tree.set_size(inner, 100.0, 80.0)?;
        tree.add_child(outer, page)?;
        tree.add_child(page, clip)?;
        tree.add_child(page, below)?;
        tree.add_child(clip, inner)?;
        tree.add_child(inner, stack)?;
        for child in [spacer, canvas, tail] {
            tree.add_child(stack, child)?;
        }
        tree.layout()?;
        assert!(tree.canvas_is_offscreen(canvas));
        let epoch = tree.canvas_geometry_epoch();
        tree.set_scroll_offset(inner, 0.0, 140.0)?;
        assert_ne!(tree.canvas_geometry_epoch(), epoch);
        assert!(!tree.canvas_is_offscreen(canvas));
        tree.set_scroll_offset(outer, 0.0, 100.0)?;
        assert!(tree.canvas_is_offscreen(canvas));

        tree.set_scroll_offset(outer, 0.0, 0.0)?;
        assert!(!tree.canvas_is_offscreen(canvas));
        super::scroll::apply_overscroll(
            &mut tree,
            inner,
            crate::motion::AnimProp::OverscrollY,
            -100.0,
        );
        assert!(tree.canvas_is_offscreen(canvas));
        super::scroll::apply_overscroll(
            &mut tree,
            inner,
            crate::motion::AnimProp::OverscrollY,
            0.0,
        );
        assert!(!tree.canvas_is_offscreen(canvas));

        tree.set_viewport(0.0, 0.0, 40.0, 8.0)?;
        tree.set_scroll_offset(inner, 0.0, 110.0)?;
        tree.layout()?;
        assert!(tree.canvas_is_offscreen(canvas));
        tree.set_viewport(0.0, 0.0, 140.0, 100.0)?;
        tree.layout()?;
        assert!(!tree.canvas_is_offscreen(canvas));
        tree.remove(stack, canvas)?;
        assert!(tree.canvas_is_offscreen(canvas));
        Ok(())
    }

    #[test]
    fn canvas_surface_uses_the_content_box_and_inherited_direction() -> Result<(), Error> {
        let mut tree = Tree::new(MonoShaper::default());
        let parent = tree.sized(100.0, 80.0)?;
        let mut style = tree.node(parent)?.style().as_ref().clone();
        style.direction = taffy::style::Direction::Rtl;
        tree.write_shared_style(parent, std::rc::Rc::new(style))?;
        let child = tree.sized(40.0, 30.0)?;
        tree.set_padding(child, 4.0)?;
        tree.add_child(parent, child)?;
        tree.layout()?;
        let Some(surface) = tree.canvas_surface(child) else {
            panic!("missing surface");
        };
        assert!(!surface.hidden);
        assert!(surface.rtl);
        assert_eq!(surface.width, tree.node(child)?.content_w());
        assert_eq!(surface.height, tree.node(child)?.content_h());
        assert!(surface.width < 40.0 && surface.height < 30.0);

        let mut ltr_style = tree.node(parent)?.style().as_ref().clone();
        ltr_style.direction = taffy::style::Direction::Ltr;
        tree.write_shared_style(parent, std::rc::Rc::new(ltr_style))?;
        let Some(ltr) = tree.canvas_surface(child) else {
            panic!("missing ltr surface");
        };
        assert!(!ltr.rtl);
        let mut rtl_style = tree.node(parent)?.style().as_ref().clone();
        rtl_style.direction = taffy::style::Direction::Rtl;
        tree.write_shared_style(parent, std::rc::Rc::new(rtl_style))?;

        tree.node_mut(parent)?
            .layout_flags_mut()
            .insert(LayoutFlags::HIDDEN);
        let Some(hidden) = tree.canvas_surface(child) else {
            panic!("missing hidden surface");
        };
        assert!(hidden.hidden);
        assert!(
            tree.canvas_surface(NodeId {
                index: 9,
                generation: 3
            })
            .is_none()
        );
        Ok(())
    }

    #[test]
    fn canvas_text_metrics_ignore_text_scale() -> Result<(), Error> {
        let mut tree = Tree::new(MonoShaper::default());
        tree.set_text_scale(2.0)?;
        let metrics =
            tree.canvas_text_metrics("ab", &crate::canvas::CanvasFont::default(), false)?;
        assert!((metrics.width - 10.0).abs() < 0.01);
        assert!((metrics.font_bounding_box_ascent - 8.0).abs() < 0.01);
        assert!((metrics.font_bounding_box_descent - 2.0).abs() < 0.01);
        let empty = tree.canvas_text_metrics("", &crate::canvas::CanvasFont::default(), false)?;
        assert_eq!(empty.width, 0.0);
        assert!((empty.font_bounding_box_ascent - 8.0).abs() < 0.01);
        Ok(())
    }

    #[test]
    fn plain_node_retains_backdrop_material_and_color_filter() -> Result<(), Error> {
        let mut tree = Tree::new(MonoShaper::default());

        let material_node = tree.sized(40.0, 40.0)?;
        let material = Arc::new(crate::scene::BackdropMaterial {
            sigma: 12.0,
            saturation: 1.0,
            brightness: 1.0,
            tint: [0.0, 0.0, 0.0, 0.0],
            taper: 0.0,
        });
        tree.set_backdrop_material(material_node, Some(Arc::clone(&material)))?;
        assert_eq!(
            tree.node(material_node)?.backdrop_material(),
            Some(&material)
        );
        assert!(tree.node(material_node)?.paint_props().is_some());
        tree.set_backdrop_material(material_node, None)?;
        assert!(tree.node(material_node)?.backdrop_material().is_none());
        assert!(tree.node(material_node)?.paint_props().is_none());

        let filter_node = tree.sized(40.0, 40.0)?;
        let matrix = Arc::new([
            [1.0, 0.0, 0.0, 0.0, 0.0],
            [0.0, 0.5, 0.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 0.0, 1.0, 0.0],
        ]);
        tree.set_color_filter(filter_node, Some(Arc::clone(&matrix)))?;
        assert_eq!(tree.node(filter_node)?.color_filter(), Some(&matrix));
        assert!(tree.node(filter_node)?.paint_props().is_some());
        tree.set_color_filter(filter_node, None)?;
        assert!(tree.node(filter_node)?.color_filter().is_none());
        assert!(tree.node(filter_node)?.paint_props().is_none());
        Ok(())
    }

    #[test]
    #[ignore = "baseline P1.4a memory measurement across 10k laid-out UI nodes"]
    fn bench_memory_10k_nodes() -> Result<(), Error> {
        let mut tree = Tree::new(MonoShaper::default());
        let root = tree.view()?;
        tree.set_viewport(0.0, 0.0, 390.0, 844.0)?;

        let mut total_nodes = 1usize;
        for row_idx in 0..500 {
            let row = tree.view()?;
            tree.set_class_str(row, "flex-row items-center gap-2 p-2")?;
            tree.add_child(root, row)?;
            total_nodes += 1;

            let wrap1 = tree.view()?;
            let wrap2 = tree.view()?;
            tree.add_child(row, wrap1)?;
            tree.add_child(wrap1, wrap2)?;
            total_nodes += 2;

            for i in 0..17 {
                if total_nodes >= 10_000 {
                    break;
                }
                if i % 3 == 0 {
                    let txt = tree.text(format!("Item {row_idx}.{i}"), 14.0, [20, 20, 20, 255])?;
                    tree.set_class_str(txt, "text-sm")?;
                    tree.add_child(wrap2, txt)?;
                } else if i % 3 == 1 {
                    let cell = tree.view()?;
                    tree.set_class_str(cell, "w-4 h-4 bg-white")?;
                    tree.add_child(wrap2, cell)?;
                } else {
                    let plain = tree.view()?;
                    tree.add_child(wrap2, plain)?;
                }
                total_nodes += 1;
            }
            if total_nodes >= 10_000 {
                break;
            }
        }
        tree.flush_styles()?;
        tree.layout()?;

        let (dense_bytes, cold_map_bytes, content_heap, topo_sz, geom_sz, content_sz) =
            tree.store.nodes.memory_stats();
        let (taffy_live, live_caches, taffy_node_sz, cache_sz, taffy_vec_bytes, taffy_extra_bytes) =
            tree.layout.arena.memory_stats();
        let taffy_cache_total = live_caches * cache_sz;
        let (style_occupied, style_node_sz, style_bytes) = tree.style.nodes.memory_stats();

        let total_bytes = dense_bytes
            + cold_map_bytes
            + content_heap
            + taffy_vec_bytes
            + taffy_extra_bytes
            + style_bytes;
        #[expect(clippy::cast_precision_loss, reason = "benchmark byte summary")]
        let bytes_per_node = total_bytes as f64 / total_nodes as f64;
        #[expect(clippy::cast_precision_loss, reason = "benchmark percentage summary")]
        let cache_pct = (taffy_cache_total as f64 / total_bytes as f64) * 100.0;
        #[expect(clippy::cast_precision_loss, reason = "benchmark MiB summary")]
        let total_mib = total_bytes as f64 / (1024.0 * 1024.0);

        println!("=== P1.4 10k-Node SoA Memory ===");
        println!(
            "nodes={total_nodes}, live_taffy={taffy_live}, live_caches={live_caches}, style_nodes={style_occupied}"
        );
        println!(
            "sizeof(TopoSlot)={topo_sz}, sizeof(GeomSlot)={geom_sz}, sizeof(Content)={content_sz}, sizeof(LayoutNodeState)={taffy_node_sz}, sizeof(taffy::Cache)={cache_sz}, sizeof(NodeStyle)={style_node_sz}, sizeof(taffy::Style)={}",
            size_of::<taffy::Style>(),
        );
        println!(
            "soa_dense={dense_bytes} B, cold_maps={cold_map_bytes} B, taffy_vec={taffy_vec_bytes} B, taffy_extra={taffy_extra_bytes} B, styles={style_bytes} B, content_heap={content_heap} B"
        );
        println!(
            "TOTAL={total_bytes} B ({total_mib:.2} MiB), {bytes_per_node:.1} B/node, taffy::Cache={taffy_cache_total} B ({cache_pct:.1}%)"
        );
        Ok(())
    }
}
