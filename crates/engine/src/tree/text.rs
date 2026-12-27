//! Text node setters, caret, and paragraph keys.

use std::sync::Arc;

use crate::scene::{TextAlign, TextStyle};

use super::layout::{finite_number, finite_positive};
use super::node::{Kind, TextPayload};
use super::ops::SelectionAction;
use super::store::utf16_byte;
use super::{NodeId, Rect, Tree};
use crate::text::{Edit, InlineAlign};
use crate::{Error, text::TextSize};

enum RunDirty {
    Paint,
    Measure,
}

fn span_geometry_changed(old: &[crate::scene::TextSpan], new: &[crate::scene::TextSpan]) -> bool {
    old.len() != new.len()
        || old.iter().zip(new).any(|(left, right)| {
            left.utf8 != right.utf8
                || left.weight != right.weight
                || left.underline != right.underline
                || left.line_through != right.line_through
                || left.family != right.family
        })
}

fn span_paint_changed(old: &[crate::scene::TextSpan], new: &[crate::scene::TextSpan]) -> bool {
    old.len() != new.len()
        || old
            .iter()
            .zip(new)
            .any(|(left, right)| left.paint() != right.paint())
}

/// Inclusive-exclusive UTF-16 range. `id` is the value delivered with `ActivateLink`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextLink {
    pub start: u32,
    pub end: u32,
    pub id: u32,
}

/// Associates a logical child with a U+FFFC object in a paragraph.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlineAnchor {
    pub node: NodeId,
    pub utf16_index: u32,
    pub align: InlineAlign,
    pub alt_text: String,
}

impl Tree {
    pub fn is_text(&self, id: NodeId) -> Result<bool, Error> {
        self.store.is_text(id)
    }

    /// Current plain text, borrowed from this tree. Styled text has no plain
    /// replacement equivalent because replacing it also clears spans and links.
    pub fn plain_text(&self, id: NodeId) -> Result<Option<&str>, Error> {
        self.store.plain_text(id)
    }

    /// Replaces the text and clears styled runs. The previous geometry stays
    /// valid for hit testing until the next `layout`.
    pub fn set_text(&mut self, id: NodeId, utf8: impl Into<String>) -> Result<(), Error> {
        set_shared_text(self, id, Arc::from(utf8.into()))
    }

    pub(super) fn set_shared_text(&mut self, id: NodeId, next: Arc<str>) -> Result<(), Error> {
        set_shared_text(self, id, next)
    }

    /// Updates a `<Text>` node wrapping a single `Literal` child in one tree borrow.
    ///
    /// Returns `Ok(None)` when `literal` is no longer the sole child of `parent`.
    /// Otherwise returns `Ok(Some((changed, parent_is_text)))`.
    pub fn set_single_literal_text(
        &mut self,
        parent: NodeId,
        literal: NodeId,
        shared: Arc<str>,
    ) -> Result<Option<(bool, bool)>, Error> {
        set_single_literal_text(self, parent, literal, shared)
    }

    /// Sets the inline objects associated with existing logical children.
    pub fn set_text_inline_boxes(
        &mut self,
        id: NodeId,
        anchors: Vec<InlineAnchor>,
    ) -> Result<(), Error> {
        set_text_inline_boxes(self, id, anchors)
    }

    pub(super) fn refresh_inline_layout(&mut self, id: NodeId) -> Result<(), Error> {
        self.layout.refresh_inline_layout(&self.store, id)
    }

    /// Copies a UTF-16 range, replacing inline objects with their alternative text.
    pub fn text_plain_copy(&self, id: NodeId, start: u32, end: u32) -> Result<String, Error> {
        self.store.text_plain_copy(id, start, end)
    }

    /// Returns the paragraph length in UTF-16 code units, including inline objects.
    pub fn text_len(&self, id: NodeId) -> Result<u32, Error> {
        self.store.text_len(id)
    }

    /// Steps to a grapheme boundary in the paragraph's UTF-16 text.
    pub fn text_grapheme_step(&self, id: NodeId, unit: u32, forward: bool) -> Result<u32, Error> {
        self.store.text_grapheme_step(id, unit, forward)
    }

    pub fn set_font_size(&mut self, id: NodeId, font_size: f32) -> Result<(), Error> {
        set_font_size(self, id, font_size)
    }

    /// Styled runs and UTF-16 links. Non-empty spans replace `utf8` with their concatenation.
    ///
    /// A color or gradient change repaints. A change to the text, weight, family,
    /// or decoration measures again.
    pub fn set_text_runs(
        &mut self,
        id: NodeId,
        spans: Vec<crate::scene::TextSpan>,
        links: Vec<TextLink>,
    ) -> Result<(), Error> {
        set_text_runs(self, id, spans, links)
    }

    /// Replaces spans and keeps the links already stored on `id`.
    pub fn set_text_spans(
        &mut self,
        id: NodeId,
        spans: Vec<crate::scene::TextSpan>,
    ) -> Result<(), Error> {
        let links = self.node(id)?.text().ok_or(Error::NotText)?.links.to_vec();
        set_text_runs(self, id, spans, links)
    }

    pub fn set_max_lines(&mut self, id: NodeId, max_lines: Option<u32>) -> Result<(), Error> {
        if matches!(max_lines, Some(0)) {
            return Err(Error::BadNumber);
        }
        edit_text(self, id, |text| text.style_mut().max_lines = max_lines)
    }

    pub fn set_ellipsis(&mut self, id: NodeId, ellipsis: Option<&str>) -> Result<(), Error> {
        let ellipsis = match ellipsis {
            Some(text) if !text.is_empty() => Some(text.to_owned()),
            _ => None,
        };
        edit_text(self, id, |text| {
            if ellipsis.is_some() {
                text.style_mut().overflow = crate::scene::TextOverflow::Ellipsis;
            } else if text.style_mut().overflow == crate::scene::TextOverflow::Ellipsis {
                text.style_mut().overflow = crate::scene::TextOverflow::Clip;
            }
            text.style_mut().ellipsis = ellipsis;
        })
    }

    pub fn set_overflow(
        &mut self,
        id: NodeId,
        overflow: crate::scene::TextOverflow,
    ) -> Result<(), Error> {
        edit_text(self, id, |text| {
            text.style_mut().overflow = overflow;
            if overflow == crate::scene::TextOverflow::Ellipsis
                && text.style_mut().ellipsis.is_none()
            {
                text.style_mut().ellipsis = Some("…".to_owned());
            }
        })
    }

    pub fn set_soft_wrap(&mut self, id: NodeId, soft_wrap: bool) -> Result<(), Error> {
        edit_text(self, id, |text| text.style_mut().soft_wrap = soft_wrap)
    }

    pub fn set_text_align(&mut self, id: NodeId, align: TextAlign) -> Result<(), Error> {
        edit_text(self, id, |text| text.style_mut().align = align)
    }

    pub fn set_font_weight(&mut self, id: NodeId, weight: u16) -> Result<(), Error> {
        if !matches!(weight, 100 | 200 | 300 | 400 | 500 | 600 | 700 | 800 | 900) {
            return Err(Error::BadNumber);
        }
        edit_text(self, id, |text| text.style_mut().weight = weight)
    }

    pub fn set_text_direction(&mut self, id: NodeId, rtl: bool) -> Result<(), Error> {
        edit_text(self, id, |text| text.style_mut().direction_rtl = rtl)
    }

    /// `0.0` uses the font's own line height.
    pub fn set_line_height(&mut self, id: NodeId, height: f32) -> Result<(), Error> {
        let height = finite_positive(height)?;
        edit_text(self, id, |text| text.style_mut().height = height)
    }

    /// Reflows existing text after a change to font selection or scale.
    pub fn mark_text_dirty(&mut self) {
        mark_text_dirty(self);
    }

    /// Logical font sizes are multiplied by `scale` during measure and record.
    pub fn set_text_scale(&mut self, scale: f32) -> Result<(), Error> {
        finite_number(scale)?;
        if scale <= 0.0 {
            return Err(Error::BadNumber);
        }
        if self.viewport.set_text_scale(scale) {
            mark_text_dirty(self);
        }
        Ok(())
    }

    pub fn text_scale(&self) -> f32 {
        self.viewport.text_scale()
    }

    /// Device pixels per scene point. Scroll offsets snap to whole device
    /// pixels when a motion settles, so text and hairlines land on texel
    /// boundaries. The default of 1.0 keeps scene-point rounding.
    pub fn set_pixel_scale(&mut self, scale: f32) -> Result<(), Error> {
        set_pixel_scale(self, scale)
    }

    pub fn pixel_scale(&self) -> f32 {
        self.viewport.pixel_scale()
    }

    /// `value` in scene points rounded to the nearest device pixel.
    pub(crate) fn settle_pixels(&self, value: f32) -> f32 {
        self.viewport.snap_to_pixel(value)
    }

    /// UTF-16 cap for later edits. `None` clears it. An over-limit edit is rejected.
    pub fn set_text_limit(&mut self, id: NodeId, limit: Option<u32>) -> Result<(), Error> {
        let mut node = self.node_mut(id)?;
        let text = node.text_mut().ok_or(Error::NotText)?;
        text.editor
            .get_or_insert_with(|| crate::text::TextEditor::new(""))
            .set_max_length(limit);
        Ok(())
    }

    /// Applies one edit to the editor stored on `id` and returns the new value.
    ///
    /// Line, word, and vertical motions use this node's paragraph when the
    /// editor string still matches the text node.
    pub fn text_edit(
        &mut self,
        id: NodeId,
        edit: Edit,
    ) -> Result<crate::text::TextEditingValue, Error> {
        text_edit(self, id, edit)
    }

    pub fn set_input_presentation(
        &mut self,
        id: NodeId,
        placeholder: Arc<str>,
        secure: bool,
    ) -> Result<(), Error> {
        let mut node = self.node_mut(id)?;
        let text = node.text_mut().ok_or(Error::NotText)?;
        let changed = text.set_input_presentation(placeholder, secure);
        let _ = node;
        if changed {
            self.touch_measure(id)?;
        }
        Ok(())
    }

    /// Revision and value of the editor on `id`.
    pub fn editor_snapshot(&self, id: NodeId) -> Option<(u64, crate::text::TextEditingValue)> {
        self.store.editor_snapshot(id)
    }

    /// The editor string, after [`Tree::text_edit`]. `None` when this node has no editor.
    pub fn editor_text(&self, id: NodeId) -> Option<String> {
        self.store.editor_text(id)
    }

    /// Rectangles covering a UTF-16 selection, in paragraph space.
    pub fn selection_rects(
        &mut self,
        id: NodeId,
        start: u32,
        end: u32,
    ) -> Result<Vec<Rect>, Error> {
        selection_rects(self, id, start, end)
    }

    pub fn caret_for(
        &mut self,
        id: NodeId,
        unit: u32,
        affinity: crate::text::Affinity,
    ) -> Result<crate::text::Caret, Error> {
        caret_for(self, id, unit, affinity)
    }

    pub fn text_clipboard(&self, id: NodeId) -> Result<Option<String>, Error> {
        self.store.text_clipboard(id)
    }

    /// `None` or `""` uses the family registered on the player.
    pub fn set_family(&mut self, id: NodeId, family: Option<&str>) -> Result<(), Error> {
        let family = match family {
            Some(name) if !name.is_empty() => Some(name.to_owned()),
            _ => None,
        };
        edit_text(self, id, |text| text.style_mut().family = family)
    }

    /// Caret for a scene point over a text node. The returned `x` and `y` are
    /// relative to the paragraph origin.
    pub fn caret_at(&mut self, id: NodeId, x: f32, y: f32) -> Result<crate::text::Caret, Error> {
        caret_at(self, id, x, y)
    }

    /// Absolute layout point of the paragraph's content origin.
    pub fn text_origin(&self, id: NodeId) -> Result<(f32, f32), Error> {
        let (x, y) = self.layout_point(id)?;
        let node = self.node(id)?;
        Ok((x + node.content_x(), y + node.content_y()))
    }

    /// A caret rectangle projected through the paragraph's scroll and transform chain.
    pub fn caret_scene_rect(
        &mut self,
        id: NodeId,
        unit: u32,
        upstream: bool,
    ) -> Result<Rect, Error> {
        caret_scene_rect(self, id, unit, upstream)
    }

    /// Caret rectangle for a UTF-16 index in a text node.
    pub fn caret_at_unit(&mut self, id: NodeId, unit: u32) -> Result<crate::text::Caret, Error> {
        caret_for(self, id, unit, crate::text::Affinity::Downstream)
    }

    /// UTF-16 word range around `unit` in a text node.
    pub fn word_range(&mut self, id: NodeId, unit: u32) -> Result<(u32, u32), Error> {
        word_range(self, id, unit)
    }

    /// Content box, hidden ancestors, and inherited layout direction.
    ///
    /// `None` means the node is gone or an ancestor id does not resolve.
    pub fn canvas_surface(&self, id: NodeId) -> Option<crate::canvas::CanvasSurface> {
        canvas_surface(self, id)
    }

    /// Canvas `measureText`. Font size is scene points and is not multiplied by `text_scale`.
    pub fn canvas_text_metrics(
        &mut self,
        text: &str,
        font: &crate::canvas::CanvasFont,
        direction_rtl: bool,
    ) -> Result<crate::canvas::TextMetrics, crate::canvas::CanvasError> {
        self.open_measure();
        crate::canvas::measure_font(text, font, direction_rtl, &mut *self.layout.shaper)
    }

    /// Prepare one recording with this tree's shaper. Opens the measure window
    /// when the frame has not laid out.
    pub fn prepare_canvas(
        &mut self,
        recording: crate::canvas::Recording,
        deadline: &crate::canvas::Deadline,
    ) -> Result<crate::scene::CanvasList, crate::canvas::CanvasError> {
        self.open_measure();
        crate::canvas::prepare(recording, &mut *self.layout.shaper, deadline)
    }

    pub fn prepare_reusable_canvas(
        &mut self,
        recorder: &mut crate::canvas::Recorder,
        deadline: &crate::canvas::Deadline,
    ) -> Result<crate::scene::CanvasList, crate::canvas::CanvasError> {
        self.open_measure();
        recorder.prepare(&mut *self.layout.shaper, deadline)
    }

    /// Same shaper `layout` used for this tree.
    pub fn measure_text(
        &mut self,
        utf8: &str,
        font_size: f32,
        max_width: f32,
        _color: [u8; 4],
        style: &TextStyle,
    ) -> TextSize {
        self.layout.measure_text(
            utf8,
            font_size,
            max_width,
            self.viewport.text_scale(),
            style,
        )
    }

    /// Registers a face for later measurement and drawing. The window's font
    /// library is shared, so the raster needs no second copy.
    pub fn register_font(&mut self, family: &str, bytes: &[u8]) -> bool {
        let registered = self.layout.shaper.register_font(family, bytes);
        if registered {
            mark_text_dirty(self);
        }
        registered
    }

    pub fn register_shared_font(&mut self, family: &str, bytes: Arc<[u8]>) -> bool {
        let registered = self.layout.shaper.register_shared_font(family, bytes);
        if registered {
            mark_text_dirty(self);
        }
        registered
    }

    #[cfg(debug_assertions)]
    pub fn unregister_dev_font(&mut self, family: &str) {
        self.layout.shaper.unregister_dev_font(family);
        mark_text_dirty(self);
    }

    pub(super) fn sync_metrics(&mut self) {
        self.layout
            .sync_metrics(&mut self.store, self.viewport.text_scale());
    }

    pub(super) fn sync_metrics_one(&mut self, id: NodeId) -> bool {
        self.layout
            .sync_metrics_one(&mut self.store, id, self.viewport.text_scale())
    }

    pub(super) fn note_text(&mut self, id: NodeId) {
        self.layout.note_text(&mut self.store, id);
    }

    pub(super) fn note_text_tree(&mut self, id: NodeId) {
        self.layout.note_text_tree(&mut self.store, id);
    }

    /// Zeros the sync counters for this frame. `layout` and `record` then add to them.
    pub fn prepare_sync_stats(&mut self) {
        self.layout.metrics.reset_sync_stats();
    }

    pub fn sync_stats(&self) -> (u32, u32) {
        self.layout.metrics.sync_counts()
    }

    pub(super) fn refresh_paragraphs(&mut self, from: NodeId) -> Result<(), Error> {
        refresh_paragraphs(self, from)
    }

    #[doc(hidden)]
    pub fn paragraph_contents(&self, id: NodeId) -> Option<String> {
        self.store.paragraph_contents(id)
    }

    pub(super) fn edit_selection(
        &mut self,
        id: NodeId,
        group: bool,
        action: SelectionAction,
    ) -> Result<Option<String>, Error> {
        edit_selection(self, id, group, action)
    }
}

fn set_shared_text(tree: &mut Tree, id: NodeId, next: Arc<str>) -> Result<(), Error> {
    let (text_changed, cleared_runs) = {
        let mut node = tree.node_mut(id)?;
        let Some(text) = node.text_mut() else {
            return Err(Error::NotText);
        };
        // The editor borrow has to end before `utf8` is replaced.
        let pending = if let Some(editor) = text.editor.as_mut() {
            let changed = editor.replace_keeping_composition(next.to_string());
            Ok((changed, editor.value().text.clone()))
        } else {
            Err(next)
        };
        let text_changed = match pending {
            Ok((changed, stored)) => {
                text.utf8 = Arc::from(stored);
                changed
            }
            Err(next) => {
                let changed = text.utf8 != next;
                if changed {
                    text.utf8 = next;
                }
                changed
            }
        };
        if text_changed {
            text.update_mask();
        }
        let cleared_runs = !text.spans.is_empty() || !text.links.is_empty();
        if cleared_runs {
            text.spans = Arc::from([]);
            text.links = Arc::from([]);
        }
        (text_changed, cleared_runs)
    };
    if !text_changed && !cleared_runs {
        return Ok(());
    }
    super::repaint::stage_repaint(tree, id, super::RepaintReason::TEXT_CONTENT);
    tree.mark_semantics_text(id);
    tree.queue_text_measure(id);
    Ok(())
}

fn set_single_literal_text(
    tree: &mut Tree,
    parent: NodeId,
    literal: NodeId,
    shared: Arc<str>,
) -> Result<Option<(bool, bool)>, Error> {
    if tree.first_child(parent)? != Some(literal) || tree.next_sibling(literal)?.is_some() {
        return Ok(None);
    }
    let parent_of_parent = tree.node(parent)?.parent();
    let parent_is_text = parent_of_parent
        .and_then(|ancestor| tree.get(ancestor))
        .is_some_and(|ancestor| ancestor.kind() == Kind::Text);
    let next = shared.as_ref();
    let unchanged = {
        let p_text = tree.node(parent)?.text().ok_or(Error::NotText)?;
        let l_text = tree.node(literal)?.text().ok_or(Error::NotText)?;
        p_text.editor.is_none()
            && l_text.editor.is_none()
            && p_text.spans.is_empty()
            && p_text.links.is_empty()
            && p_text.utf8.as_ref() == next
            && l_text.utf8.as_ref() == next
    };
    if unchanged {
        return Ok(Some((false, parent_is_text)));
    }
    {
        let mut l_node = tree.node_mut(literal)?;
        let l_text = l_node.text_mut().ok_or(Error::NotText)?;
        if l_text.editor.is_some() {
            return set_shared_text(tree, literal, Arc::clone(&shared))
                .and_then(|()| set_shared_text(tree, parent, shared))
                .map(|()| Some((true, parent_is_text)));
        }
        if l_text.utf8.as_ref() != next {
            l_text.utf8 = Arc::clone(&shared);
            l_text.update_mask();
        }
        if !l_text.spans.is_empty() || !l_text.links.is_empty() {
            l_text.spans = Arc::from([]);
            l_text.links = Arc::from([]);
        }
    }
    {
        let mut p_node = tree.node_mut(parent)?;
        let p_text = p_node.text_mut().ok_or(Error::NotText)?;
        if p_text.editor.is_some() {
            return set_shared_text(tree, parent, shared).map(|()| Some((true, parent_is_text)));
        }
        if p_text.utf8.as_ref() != next {
            p_text.utf8 = shared;
            p_text.update_mask();
        }
        if !p_text.spans.is_empty() || !p_text.links.is_empty() {
            p_text.spans = Arc::from([]);
            p_text.links = Arc::from([]);
        }
    }
    super::repaint::stage_repaint(tree, parent, super::RepaintReason::TEXT_CONTENT);
    tree.mark_semantics_text(parent);
    tree.queue_text_measure(parent);
    Ok(Some((true, parent_is_text)))
}

fn set_text_inline_boxes(
    tree: &mut Tree,
    id: NodeId,
    mut anchors: Vec<InlineAnchor>,
) -> Result<(), Error> {
    let text = tree.node(id)?.text().ok_or(Error::NotText)?;
    if text.editor.is_some() && !anchors.is_empty() {
        return Err(Error::WrongKind);
    }
    anchors.sort_by_key(|anchor| anchor.utf16_index);
    let mut nodes = rustc_hash::FxHashSet::default();
    let mut previous = None;
    for anchor in &anchors {
        if tree.node(anchor.node)?.parent() != Some(id) {
            return Err(Error::NotAChild);
        }
        if previous == Some(anchor.utf16_index)
            || !nodes.insert(anchor.node)
            || !utf16_byte(&text.utf8, anchor.utf16_index)
                .and_then(|index| text.utf8.get(index..))
                .is_some_and(|tail| tail.starts_with('\u{fffc}'))
        {
            return Err(Error::BadNumber);
        }
        previous = Some(anchor.utf16_index);
    }
    if text.inline_anchors.as_ref() == anchors {
        return Ok(());
    }
    tree.node_mut(id)?
        .text_mut()
        .ok_or(Error::NotText)?
        .inline_anchors = anchors.into();
    tree.layout.refresh_inline_layout(&tree.store, id)?;
    tree.mark_semantics_text(id);
    tree.touch_measure(id)
}

fn set_font_size(tree: &mut Tree, id: NodeId, font_size: f32) -> Result<(), Error> {
    finite_number(font_size)?;
    if font_size < 0.0 {
        return Err(Error::BadNumber);
    }
    {
        let mut node = tree.node_mut(id)?;
        let text = node.text_mut().ok_or(Error::NotText)?;
        if text.font_size == font_size {
            return Ok(());
        }
        text.font_size = font_size;
    }
    tree.touch_measure(id)
}

fn set_text_runs(
    tree: &mut Tree,
    id: NodeId,
    spans: Vec<crate::scene::TextSpan>,
    links: Vec<TextLink>,
) -> Result<(), Error> {
    let dirty = {
        let mut node = tree.node_mut(id)?;
        let text = node.text_mut().ok_or(Error::NotText)?;
        let geometry = span_geometry_changed(text.spans.as_ref(), &spans);
        let paint = span_paint_changed(text.spans.as_ref(), &spans)
            || text.links.as_ref() != links.as_slice();
        let joined = (!spans.is_empty()).then(|| {
            spans
                .iter()
                .map(|span| span.utf8.as_str())
                .collect::<String>()
        });
        let utf8_changed = joined
            .as_deref()
            .is_some_and(|joined| text.utf8.as_ref() != joined);
        if !geometry && !paint && !utf8_changed {
            return Ok(());
        }
        if let Some(joined) = joined
            && utf8_changed
        {
            text.utf8 = Arc::from(joined);
        }
        text.spans = Arc::from(spans);
        text.links = Arc::from(links);
        if geometry || utf8_changed {
            RunDirty::Measure
        } else {
            RunDirty::Paint
        }
    };
    match dirty {
        RunDirty::Paint => {
            tree.mark_repaint(id);
            Ok(())
        }
        RunDirty::Measure => {
            tree.mark_semantics_text(id);
            if tree
                .node(id)?
                .text()
                .is_some_and(|text| !text.inline_anchors.is_empty())
            {
                tree.layout.refresh_inline_layout(&tree.store, id)?;
            }
            tree.touch_measure(id)
        }
    }
}

fn mark_text_dirty(tree: &mut Tree) {
    let ids: Vec<NodeId> = tree
        .store
        .nodes
        .topo
        .iter()
        .enumerate()
        .filter_map(|(index, topo)| {
            (topo.is_live() && tree.store.nodes.contents[index].text().is_some()).then_some(
                NodeId {
                    index: crate::cast::u32_from_usize(index),
                    generation: topo.generation,
                },
            )
        })
        .collect();
    for id in ids {
        tree.store.clear_metrics(id);
        let _ = tree.touch_measure(id);
    }
}

fn set_pixel_scale(tree: &mut Tree, scale: f32) -> Result<(), Error> {
    finite_number(scale)?;
    if scale <= 0.0 {
        return Err(Error::BadNumber);
    }
    if tree.viewport.set_pixel_scale(scale) {
        tree.canvas_geometry_changed();
        snap_resting_scrolls(tree);
        mark_text_dirty(tree);
        tree.scene.bump_layer_epoch();
        tree.mark_paint();
    }
    Ok(())
}

fn snap_resting_scrolls(tree: &mut Tree) {
    let scrolls: Vec<NodeId> = tree
        .store
        .nodes
        .topo
        .iter()
        .enumerate()
        .filter_map(|(index, topo)| {
            topo.is_live().then_some(NodeId {
                index: crate::cast::u32_from_usize(index),
                generation: topo.generation,
            })
        })
        .collect();
    for id in scrolls {
        if tree.scroll_phase(id).ok() == Some(crate::motion::ScrollPhase::Idle) {
            super::scroll::settle_scroll_pixels(tree, id);
        }
    }
}

fn text_edit(
    tree: &mut Tree,
    id: NodeId,
    edit: Edit,
) -> Result<crate::text::TextEditingValue, Error> {
    let lines = editor_lines(tree, id);
    let mut editor = tree
        .node_mut(id)?
        .text_mut()
        .ok_or(Error::NotText)?
        .editor
        .take()
        .unwrap_or_else(|| crate::text::TextEditor::new(""));
    struct Query<'a> {
        tree: &'a mut Tree,
        id: NodeId,
    }
    impl crate::text::EditQuery for Query<'_> {
        fn word_at(&mut self, text: &str, unit: u32) -> (u32, u32) {
            word_at(self.tree, self.id, text, unit)
        }
        fn caret_at(&mut self, unit: u32, affinity: crate::text::Affinity) -> crate::text::Caret {
            caret_for(self.tree, self.id, unit, affinity).unwrap_or(crate::text::Caret {
                unit,
                x: 0.0,
                y: 0.0,
                w: 1.0,
                h: 0.0,
                affinity,
            })
        }
        fn hit_at(&mut self, x: f32, y: f32) -> crate::text::Caret {
            caret_at_local(self.tree, self.id, x, y).unwrap_or(crate::text::Caret {
                unit: 0,
                x,
                y,
                w: 1.0,
                h: 0.0,
                affinity: crate::text::Affinity::Downstream,
            })
        }
    }
    let prior_selection = editor.value().selection;
    let mut query = Query { tree, id };
    editor.apply_in(edit, &lines, &mut query);
    let value = editor.value().clone();
    let changed = {
        let mut node = tree.node_mut(id)?;
        let text = node.text_mut().ok_or(Error::NotText)?;
        let changed = text.utf8.as_ref() != value.text;
        text.editor = Some(editor);
        if changed {
            text.utf8 = Arc::from(value.text.as_str());
            text.update_mask();
        }
        changed
    };
    if changed {
        tree.touch_measure(id)?;
    }
    if changed || value.selection != prior_selection {
        tree.mark_semantics_text(id);
    }
    Ok(value)
}

fn selection_rects(tree: &mut Tree, id: NodeId, start: u32, end: u32) -> Result<Vec<Rect>, Error> {
    let (start, end) = if start <= end {
        (start, end)
    } else {
        (end, start)
    };
    if start == end {
        return Ok(Vec::new());
    }
    let (start, end) = if let Some(raw) = tree.store.secure_source_text(id) {
        (
            crate::text::grapheme_index(&raw, start),
            crate::text::grapheme_index(&raw, end),
        )
    } else {
        (start, end)
    };
    if start == end {
        return Ok(Vec::new());
    }
    let key = tree
        .layout
        .text_key_for_editing(&tree.store, id, tree.viewport.text_scale())?;
    Ok(tree.layout.shaper.selection_rects(&key, start, end))
}

fn editor_lines(tree: &mut Tree, id: NodeId) -> Vec<crate::text::TextLine> {
    let matches = tree.node(id).ok().is_some_and(|node| {
        node.text().is_some_and(|text| {
            text.editor
                .as_ref()
                .is_some_and(|editor| editor.value().text == text.utf8.as_ref())
        })
    });
    if !matches {
        return Vec::new();
    }
    let Ok(key) = tree
        .layout
        .text_key_for_editing(&tree.store, id, tree.viewport.text_scale())
    else {
        return Vec::new();
    };
    let mut lines = tree.layout.shaper.metrics(&key).lines.to_vec();
    if let Some(raw) = tree.store.secure_source_text(id) {
        for line in &mut lines {
            line.start = crate::text::grapheme_unit(&raw, line.start);
            line.end = crate::text::grapheme_unit(&raw, line.end);
            line.end_with_break = crate::text::grapheme_unit(&raw, line.end_with_break);
        }
    }
    lines
}

fn word_at(tree: &mut Tree, id: NodeId, text: &str, unit: u32) -> (u32, u32) {
    if let Some(raw) = tree.store.secure_source_text(id)
        && raw.as_ref() == text
        && let Ok(key) =
            tree.layout
                .text_key_for_editing(&tree.store, id, tree.viewport.text_scale())
    {
        let mapped = crate::text::grapheme_index(&raw, unit);
        let (s, e) = tree.layout.shaper.word_range(&key, mapped);
        return (
            crate::text::grapheme_unit(&raw, s),
            crate::text::grapheme_unit(&raw, e),
        );
    }
    if let Ok(key) = tree
        .layout
        .text_key_for_editing(&tree.store, id, tree.viewport.text_scale())
        && key.text.as_ref() == text
    {
        return tree.layout.shaper.word_range(&key, unit);
    }
    crate::text::shaper::whitespace_word(text, unit)
}

fn caret_for(
    tree: &mut Tree,
    id: NodeId,
    unit: u32,
    affinity: crate::text::Affinity,
) -> Result<crate::text::Caret, Error> {
    let key = tree
        .layout
        .text_key_for_editing(&tree.store, id, tree.viewport.text_scale())?;
    let raw = tree.store.secure_source_text(id);
    let mapped = raw
        .as_deref()
        .map_or(unit, |s| crate::text::grapheme_index(s, unit));
    let mut caret = tree.layout.shaper.caret_at_unit(&key, mapped, affinity);
    if let Some(raw) = raw {
        caret.unit = crate::text::grapheme_unit(&raw, caret.unit);
    }
    Ok(caret)
}

fn caret_at_local(
    tree: &mut Tree,
    id: NodeId,
    x: f32,
    y: f32,
) -> Result<crate::text::Caret, Error> {
    let key = tree
        .layout
        .text_key_for_editing(&tree.store, id, tree.viewport.text_scale())?;
    let mut caret = tree.layout.shaper.caret_at_point(&key, x, y);
    if let Some(raw) = tree.store.secure_source_text(id) {
        caret.unit = crate::text::grapheme_unit(&raw, caret.unit);
    }
    Ok(caret)
}

fn caret_at(tree: &mut Tree, id: NodeId, x: f32, y: f32) -> Result<crate::text::Caret, Error> {
    let (local_x, local_y) = tree
        .hit_ctx()
        .scene_to_layout(id, x, y)
        .ok_or(Error::BadNumber)?;
    let (abs_x, abs_y) = tree.text_origin(id)?;
    caret_at_local(tree, id, local_x - abs_x, local_y - abs_y)
}

fn caret_scene_rect(tree: &mut Tree, id: NodeId, unit: u32, upstream: bool) -> Result<Rect, Error> {
    let affinity = if upstream {
        crate::text::Affinity::Upstream
    } else {
        crate::text::Affinity::Downstream
    };
    let caret = caret_for(tree, id, unit, affinity)?;
    let (x, y) = tree.text_origin(id)?;
    let hit = tree.hit_ctx();
    let [x0, y0] = [x + caret.x, y + caret.y];
    let [x1, y1] = [x0 + caret.w, y0 + caret.h];
    let (mut left, mut top) = (f32::INFINITY, f32::INFINITY);
    let (mut right, mut bottom) = (f32::NEG_INFINITY, f32::NEG_INFINITY);
    for (cx, cy) in [(x0, y0), (x1, y0), (x0, y1), (x1, y1)] {
        let (sx, sy) = hit.layout_to_scene(id, cx, cy).ok_or(Error::BadNumber)?;
        (left, top) = (left.min(sx), top.min(sy));
        (right, bottom) = (right.max(sx), bottom.max(sy));
    }
    Ok(Rect {
        x: left,
        y: top,
        w: right - left,
        h: bottom - top,
    })
}

fn word_range(tree: &mut Tree, id: NodeId, unit: u32) -> Result<(u32, u32), Error> {
    let key = tree
        .layout
        .text_key_for_editing(&tree.store, id, tree.viewport.text_scale())?;
    let raw = tree.store.secure_source_text(id);
    let mapped = raw
        .as_deref()
        .map_or(unit, |s| crate::text::grapheme_index(s, unit));
    let (start, end) = tree.layout.shaper.word_range(&key, mapped);
    if let Some(raw) = raw {
        Ok((
            crate::text::grapheme_unit(&raw, start),
            crate::text::grapheme_unit(&raw, end),
        ))
    } else {
        Ok((start, end))
    }
}

fn edit_text(
    tree: &mut Tree,
    id: NodeId,
    edit: impl FnOnce(&mut TextPayload),
) -> Result<(), Error> {
    let (same, transform_changed) = {
        let mut node = tree.node_mut(id)?;
        let text = node.text_mut().ok_or(Error::NotText)?;
        let style = Arc::clone(&text.style);
        let old_transform = text.style.text_transform;
        let has_inlines = !text.inline_anchors.is_empty();
        let color = text.color;
        let utf8 = Arc::clone(&text.utf8);
        edit(text);
        (
            color == text.color && utf8 == text.utf8 && *style == *text.style,
            has_inlines && old_transform != text.style.text_transform,
        )
    };
    if same {
        return Ok(());
    }
    if transform_changed {
        tree.layout.refresh_inline_layout(&tree.store, id)?;
    }
    tree.touch_measure(id)
}

fn canvas_surface(tree: &Tree, id: NodeId) -> Option<crate::canvas::CanvasSurface> {
    let (width, height, mut hidden, mut cursor) = {
        let node = tree.get(id)?;
        (
            node.content_w(),
            node.content_h(),
            node.hidden_from_paint(),
            node.parent(),
        )
    };
    let rtl = tree.layout_direction_rtl(id)?;
    while let Some(parent) = cursor {
        let parent_node = tree.get(parent)?;
        hidden |= parent_node.hidden_from_paint();
        cursor = parent_node.parent();
    }
    Some(crate::canvas::CanvasSurface {
        width,
        height,
        hidden,
        rtl,
    })
}

fn refresh_paragraphs(tree: &mut Tree, from: NodeId) -> Result<(), Error> {
    let mut cursor = Some(from);
    while let Some(id) = cursor {
        cursor = tree.parent(id)?;
        if tree.store.is_paragraph(id) {
            rebuild_paragraph(tree, id)?;
        }
    }
    Ok(())
}

fn rebuild_paragraph(tree: &mut Tree, paragraph: NodeId) -> Result<(), Error> {
    let mut spans = Vec::new();
    let mut boxes = Vec::new();
    let mut offset = 0u32;
    let base = tree.resolve_text_style(paragraph, crate::style::TextStyle::default())?;
    let mut rich = false;
    let mut child = tree.first_child(paragraph)?;
    while let Some(id) = child {
        child = tree.next_sibling(id)?;
        let nested = tree.store.is_paragraph(id);
        rich |= nested;
        let authored = if nested {
            tree.resolve_text_style(id, base)?
        } else {
            base
        };
        let decoration = authored.decoration.unwrap_or_default();
        let utf8 = if let Some(text) = tree.store.paragraph_contents(id) {
            text
        } else {
            let (align, alt) = tree
                .store
                .inline_objects
                .get(&id)
                .map_or((InlineAlign::Baseline, ""), |(align, alt)| {
                    (*align, alt.as_deref().unwrap_or_default())
                });
            boxes.push(InlineAnchor {
                node: id,
                utf16_index: offset,
                align,
                alt_text: alt.to_owned(),
            });
            "\u{fffc}".to_owned()
        };
        offset =
            offset.saturating_add(u32::try_from(utf8.encode_utf16().count()).unwrap_or(u32::MAX));
        spans.push(crate::scene::TextSpan {
            utf8,
            color: authored
                .color
                .map_or([24, 24, 27, 255], |color| color.0.to_be_bytes()),
            gradient: None,
            weight: authored.font_weight.unwrap_or(400),
            underline: decoration.underline,
            line_through: decoration.line_through,
            family: authored.font_family.map(|family| family.name().to_string()),
        });
    }
    if rich {
        tree.set_text_spans(paragraph, spans)?;
    } else {
        set_shared_text(
            tree,
            paragraph,
            Arc::from(
                spans
                    .iter()
                    .map(|span| span.utf8.as_str())
                    .collect::<String>(),
            ),
        )?;
    }
    set_text_inline_boxes(tree, paragraph, boxes)
}

fn edit_selection(
    tree: &mut Tree,
    id: NodeId,
    group: bool,
    action: SelectionAction,
) -> Result<Option<String>, Error> {
    let mut visit = vec![id];
    let mut selected = Vec::new();
    while let Some(id) = visit.pop() {
        if group && !tree.store.is_text(id).unwrap_or(false) {
            let start = visit.len();
            let mut child = tree.first_child(id).ok().flatten();
            while let Some(id) = child {
                visit.push(id);
                child = tree.next_sibling(id)?;
            }
            visit[start..].reverse();
        }
        let Some(text) = tree.store.paragraph_contents(id) else {
            continue;
        };
        let state = tree.store.editor_snapshot(id);
        match action {
            SelectionAction::SelectAll => {
                if state.is_none() {
                    text_edit(tree, id, Edit::Load(text))?;
                }
                text_edit(tree, id, Edit::SelectAll)?;
            }
            SelectionAction::Clear => {
                if let Some((_, state)) = state {
                    text_edit(tree, id, Edit::SetCaret(state.selection.extent))?;
                }
            }
            SelectionAction::Copy => {
                if let Some((_, state)) = state {
                    let start = state.selection.base.min(state.selection.extent);
                    let end = state.selection.base.max(state.selection.extent);
                    if start < end {
                        selected.push(tree.store.text_plain_copy(id, start, end)?);
                    }
                }
            }
        }
    }
    Ok((!selected.is_empty()).then(|| selected.join("\n")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_input_with_placeholder_queries_empty_caret() -> Result<(), Error> {
        let mut tree = Tree::new(crate::text::MonoShaper::new());
        let root = tree.sized(200.0, 40.0)?;
        let input = tree.text("", 16.0, [0, 0, 0, 255])?;
        tree.set_input_presentation(input, Arc::from("Enter password here"), false)?;
        tree.text_edit(input, Edit::Load(String::new()))?;
        tree.add_child(root, input)?;
        tree.layout()?;

        let caret = tree.caret_at(input, 120.0, 10.0)?;
        assert_eq!(caret.unit, 0);
        assert_eq!(caret.x, 0.0);
        Ok(())
    }

    #[test]
    fn secure_input_masks_emoji_as_single_bullet_and_maps_offsets() -> Result<(), Error> {
        let mut tree = Tree::new(crate::text::MonoShaper::new());
        let root = tree.sized(200.0, 40.0)?;
        let input = tree.text("😀a", 16.0, [0, 0, 0, 255])?;
        tree.set_input_presentation(input, Arc::from(""), true)?;
        tree.text_edit(input, Edit::Load("😀a".to_owned()))?;
        tree.add_child(root, input)?;
        tree.layout()?;

        let display = tree
            .node(input)?
            .text()
            .ok_or(Error::NotText)?
            .display_text();
        assert_eq!(display.as_ref(), "••");
        assert_eq!(tree.caret_at_unit(input, 2)?.unit, 2);
        assert_eq!(tree.caret_at_unit(input, 3)?.unit, 3);
        let rects = tree.selection_rects(input, 0, 2)?;
        assert_eq!(rects.len(), 1);
        Ok(())
    }

    #[test]
    fn text_transform_remaps_link_and_inline_anchor_offsets() -> Result<(), Error> {
        let mut tree = Tree::new(crate::text::MonoShaper::new());
        let root = tree.sized(300.0, 60.0)?;
        let source = "straße \u{fffc} link";
        let text = tree.text(source, 16.0, [0, 0, 0, 255])?;
        let inline = tree.sized(12.0, 12.0)?;
        tree.add_child(root, text)?;
        tree.add_child(text, inline)?;
        edit_text(&mut tree, text, |payload| {
            payload.style_mut().text_transform = crate::scene::TextTransform::Uppercase;
        })?;
        let obj_u16 = crate::text::utf16_len("straße ");
        let link_start = crate::text::utf16_len("straße \u{fffc} ");
        let link_end = crate::text::utf16_len(source);
        tree.set_text_inline_boxes(
            text,
            vec![InlineAnchor {
                utf16_index: obj_u16,
                node: inline,
                align: InlineAlign::Middle,
                alt_text: String::new(),
            }],
        )?;
        tree.set_text_runs(
            text,
            Vec::new(),
            vec![TextLink {
                id: 7,
                start: link_start,
                end: link_end,
            }],
        )?;
        tree.layout()?;

        // In "STRASSE \u{fffc} LINK", "ß" expanded from 1 to 2 UTF-16 units.
        let (mapped_start, mapped_end) = tree.store.display_utf16_range(text, link_start, link_end);
        assert_eq!((mapped_start, mapped_end), (link_start + 1, link_end + 1));
        let key = tree
            .layout
            .text_key(&tree.store, text, tree.viewport.text_scale())?;
        assert_eq!(key.inline_boxes.len(), 1);
        assert_eq!(
            key.inline_boxes[0].byte_index,
            "STRASSE ".len(),
            "inline anchor byte index must point at U+FFFC in transformed string"
        );
        Ok(())
    }

    #[test]
    fn set_pixel_scale_bumps_layer_epoch_and_marks_paint_without_canvases() -> Result<(), Error> {
        let mut tree = Tree::new(crate::text::MonoShaper::new());
        let root = tree.sized(100.0, 100.0)?;
        tree.layout()?;
        let _ = tree.record()?;
        let epoch_before = tree.layer_epoch();
        let _ = root;
        tree.set_pixel_scale(2.0)?;
        assert_ne!(tree.layer_epoch(), epoch_before);
        assert!(tree.scene.needs_paint);
        Ok(())
    }
}
