//! Text node setters, caret, and paragraph keys.

use std::sync::Arc;

use crate::scene::{TextAlign, TextStyle};

use super::layout::{finite_number, finite_positive};
use super::node::{Kind, LayoutFlags, TextPayload};
use super::ops::SelectionAction;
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

fn utf16_byte(text: &str, unit: u32) -> Option<usize> {
    let mut offset = 0;
    for (index, ch) in text.char_indices() {
        if offset == unit {
            return Some(index);
        }
        offset += if ch.len_utf16() == 1 { 1 } else { 2 };
        if offset > unit {
            return None;
        }
    }
    (offset == unit).then_some(text.len())
}

impl Tree {
    pub fn is_text(&self, id: NodeId) -> Result<bool, Error> {
        Ok(self.node(id)?.kind() == Kind::Text)
    }

    /// Current plain text, borrowed from this tree. Styled text has no plain
    /// replacement equivalent because replacing it also clears spans and links.
    pub fn plain_text(&self, id: NodeId) -> Result<Option<&str>, Error> {
        let text = self.node(id)?.text().ok_or(Error::NotText)?;
        Ok((text.spans.is_empty() && text.links.is_empty()).then_some(text.utf8.as_ref()))
    }

    /// Replaces the text and clears styled runs. The previous geometry stays
    /// valid for hit testing until the next `layout`.
    pub fn set_text(&mut self, id: NodeId, utf8: impl Into<String>) -> Result<(), Error> {
        self.set_shared_text(id, Arc::from(utf8.into()))
    }

    pub(super) fn set_shared_text(&mut self, id: NodeId, next: Arc<str>) -> Result<(), Error> {
        let (text_changed, cleared_runs) = {
            let mut node = self.node_mut(id)?;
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
        self.stage_repaint(id, super::RepaintReason::TEXT_CONTENT);
        self.mark_semantics_text(id);
        self.queue_text_measure(id);
        Ok(())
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
        if self.first_child(parent)? != Some(literal) || self.next_sibling(literal)?.is_some() {
            return Ok(None);
        }
        let parent_of_parent = self.node(parent)?.parent();
        let parent_is_text = parent_of_parent
            .and_then(|ancestor| self.get(ancestor))
            .is_some_and(|ancestor| ancestor.kind() == Kind::Text);
        let next = shared.as_ref();
        let unchanged = {
            let p_node = self.node(parent)?;
            let l_node = self.node(literal)?;
            let Some(p_text) = p_node.text() else {
                return Err(Error::NotText);
            };
            let Some(l_text) = l_node.text() else {
                return Err(Error::NotText);
            };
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
            let mut l_node = self.node_mut(literal)?;
            let Some(l_text) = l_node.text_mut() else {
                return Err(Error::NotText);
            };
            if l_text.editor.is_some() {
                return self
                    .set_shared_text(literal, Arc::clone(&shared))
                    .and_then(|()| self.set_shared_text(parent, shared))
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
            let mut p_node = self.node_mut(parent)?;
            let Some(p_text) = p_node.text_mut() else {
                return Err(Error::NotText);
            };
            if p_text.editor.is_some() {
                return self
                    .set_shared_text(parent, shared)
                    .map(|()| Some((true, parent_is_text)));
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
        self.stage_repaint(parent, super::RepaintReason::TEXT_CONTENT);
        self.mark_semantics_text(parent);
        self.queue_text_measure(parent);
        Ok(Some((true, parent_is_text)))
    }

    /// Sets the inline objects associated with existing logical children.
    pub fn set_text_inline_boxes(
        &mut self,
        id: NodeId,
        mut anchors: Vec<InlineAnchor>,
    ) -> Result<(), Error> {
        let text = self.node(id)?.text().ok_or(Error::NotText)?;
        if text.editor.is_some() && !anchors.is_empty() {
            return Err(Error::WrongKind);
        }
        anchors.sort_by_key(|anchor| anchor.utf16_index);
        let mut nodes = std::collections::HashSet::new();
        let mut previous = None;
        for anchor in &anchors {
            if self.node(anchor.node)?.parent() != Some(id) {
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
        self.node_mut(id)?
            .text_mut()
            .ok_or(Error::NotText)?
            .inline_anchors = anchors.into();
        self.refresh_inline_layout(id)?;
        self.mark_semantics_text(id);
        self.touch_measure(id)
    }

    pub(super) fn refresh_inline_layout(&mut self, id: NodeId) -> Result<(), Error> {
        let node = self.store.nodes.node(id)?;
        let Some(paragraph) = node.has_layout().then_some(node.idx) else {
            return Ok(());
        };
        let text = node.text().ok_or(Error::NotText)?;
        let transform = text.style.text_transform;
        let apply_transform =
            text.editor.is_none() && transform != crate::scene::TextTransform::None;
        let children = text
            .inline_anchors
            .iter()
            .filter_map(|anchor| {
                let child = self.store.nodes.get(anchor.node)?;
                let orig_byte = utf16_byte(&text.utf8, anchor.utf16_index)?;
                if child.parent() != Some(id)
                    || !text.utf8.get(orig_byte..)?.starts_with('\u{fffc}')
                {
                    return None;
                }
                let byte_index = if apply_transform {
                    transformed_offset(text, transform, anchor.utf16_index).1
                } else {
                    orig_byte
                };
                Some((
                    child.has_layout().then_some(child.idx)?,
                    crate::text::InlineBoxKey {
                        id: anchor.node.to_raw(),
                        byte_index,
                        align: anchor.align,
                        width_bits: 0,
                        height_bits: 0,
                        baseline_bits: None,
                    },
                ))
            })
            .collect();
        self.layout
            .arena
            .set_inline(&self.store.nodes, paragraph, children);
        Ok(())
    }

    pub(super) fn display_utf16_range(&self, id: NodeId, start: u32, end: u32) -> (u32, u32) {
        let Ok(node) = self.node(id) else {
            return (start, end);
        };
        let Some(text) = node.text() else {
            return (start, end);
        };
        let transform = text.style.text_transform;
        if text.editor.is_some() || transform == crate::scene::TextTransform::None {
            return (start, end);
        }
        (
            transformed_offset(text, transform, start).0,
            transformed_offset(text, transform, end).0,
        )
    }

    /// Copies a UTF-16 range, replacing inline objects with their alternative text.
    pub fn text_plain_copy(&self, id: NodeId, start: u32, end: u32) -> Result<String, Error> {
        let text = self.node(id)?.text().ok_or(Error::NotText)?;
        let length = crate::text::utf16_len(&text.utf8);
        let start = start.min(length);
        let end = end.min(length);
        let (start, end) = (start.min(end), start.max(end));
        if start == end {
            return Ok(String::new());
        }
        let start_byte = utf16_byte(&text.utf8, start)
            .or_else(|| utf16_byte(&text.utf8, start.saturating_sub(1)))
            .ok_or(Error::BadNumber)?;
        let end_byte = utf16_byte(&text.utf8, end)
            .or_else(|| utf16_byte(&text.utf8, end.saturating_add(1)))
            .ok_or(Error::BadNumber)?;
        let mut copy = String::new();
        let mut cursor = start_byte;
        for anchor in text.inline_anchors.iter().filter(|anchor| {
            (start..end).contains(&anchor.utf16_index)
                && self
                    .get(anchor.node)
                    .is_some_and(|node| node.parent() == Some(id))
        }) {
            if let Some(index) = utf16_byte(&text.utf8, anchor.utf16_index)
                && text
                    .utf8
                    .get(index..end_byte)
                    .is_some_and(|tail| tail.starts_with('\u{fffc}'))
            {
                copy.push_str(&text.utf8[cursor..index]);
                copy.push_str(&anchor.alt_text);
                cursor = index + '\u{fffc}'.len_utf8();
            }
        }
        copy.push_str(&text.utf8[cursor..end_byte]);
        Ok(copy)
    }

    /// Returns the paragraph length in UTF-16 code units, including inline objects.
    pub fn text_len(&self, id: NodeId) -> Result<u32, Error> {
        Ok(crate::text::utf16_len(
            &self.node(id)?.text().ok_or(Error::NotText)?.utf8,
        ))
    }

    /// Steps to a grapheme boundary in the paragraph's UTF-16 text.
    pub fn text_grapheme_step(&self, id: NodeId, unit: u32, forward: bool) -> Result<u32, Error> {
        let text = &self.node(id)?.text().ok_or(Error::NotText)?.utf8;
        let index = crate::text::grapheme_index(text, unit);
        let next = if forward {
            index.saturating_add(1)
        } else {
            index.saturating_sub(1)
        };
        Ok(crate::text::grapheme_unit(text, next))
    }

    pub fn set_font_size(&mut self, id: NodeId, font_size: f32) -> Result<(), Error> {
        finite_number(font_size)?;
        if font_size < 0.0 {
            return Err(Error::BadNumber);
        }
        {
            let mut node = self.node_mut(id)?;
            let Some(text) = node.text_mut() else {
                return Err(Error::NotText);
            };
            if text.font_size == font_size {
                return Ok(());
            }
            text.font_size = font_size;
        }
        self.touch_measure(id)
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
        let dirty = {
            let mut node = self.node_mut(id)?;
            let Some(text) = node.text_mut() else {
                return Err(Error::NotText);
            };
            let geometry = span_geometry_changed(text.spans.as_ref(), &spans);
            let paint = span_paint_changed(text.spans.as_ref(), &spans)
                || text.links.as_ref() != links.as_slice();
            let joined = if spans.is_empty() {
                None
            } else {
                Some(
                    spans
                        .iter()
                        .map(|span| span.utf8.as_str())
                        .collect::<String>(),
                )
            };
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
                self.mark_repaint(id);
                Ok(())
            }
            RunDirty::Measure => {
                self.mark_semantics_text(id);
                if self
                    .node(id)?
                    .text()
                    .is_some_and(|text| !text.inline_anchors.is_empty())
                {
                    self.refresh_inline_layout(id)?;
                }
                self.touch_measure(id)
            }
        }
    }

    /// Replaces spans and keeps the links already stored on `id`.
    pub fn set_text_spans(
        &mut self,
        id: NodeId,
        spans: Vec<crate::scene::TextSpan>,
    ) -> Result<(), Error> {
        let links = {
            let text = self.node(id)?.text().ok_or(Error::NotText)?;
            text.links.to_vec()
        };
        self.set_text_runs(id, spans, links)
    }

    pub fn set_max_lines(&mut self, id: NodeId, max_lines: Option<u32>) -> Result<(), Error> {
        if matches!(max_lines, Some(0)) {
            return Err(Error::BadNumber);
        }
        self.edit_text(id, |text| text.style_mut().max_lines = max_lines)
    }

    pub fn set_ellipsis(&mut self, id: NodeId, ellipsis: Option<&str>) -> Result<(), Error> {
        let ellipsis = match ellipsis {
            Some(text) if !text.is_empty() => Some(text.to_owned()),
            _ => None,
        };
        self.edit_text(id, |text| {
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
        self.edit_text(id, |text| {
            text.style_mut().overflow = overflow;
            if overflow == crate::scene::TextOverflow::Ellipsis
                && text.style_mut().ellipsis.is_none()
            {
                text.style_mut().ellipsis = Some("…".to_owned());
            }
        })
    }

    pub fn set_soft_wrap(&mut self, id: NodeId, soft_wrap: bool) -> Result<(), Error> {
        self.edit_text(id, |text| text.style_mut().soft_wrap = soft_wrap)
    }

    pub fn set_text_align(&mut self, id: NodeId, align: TextAlign) -> Result<(), Error> {
        self.edit_text(id, |text| text.style_mut().align = align)
    }

    pub fn set_font_weight(&mut self, id: NodeId, weight: u16) -> Result<(), Error> {
        if !matches!(weight, 100 | 200 | 300 | 400 | 500 | 600 | 700 | 800 | 900) {
            return Err(Error::BadNumber);
        }
        self.edit_text(id, |text| text.style_mut().weight = weight)
    }

    pub fn set_text_direction(&mut self, id: NodeId, rtl: bool) -> Result<(), Error> {
        self.edit_text(id, |text| text.style_mut().direction_rtl = rtl)
    }

    /// `0.0` uses the font's own line height.
    pub fn set_line_height(&mut self, id: NodeId, height: f32) -> Result<(), Error> {
        let height = finite_positive(height)?;
        self.edit_text(id, |text| text.style_mut().height = height)
    }

    /// Reflows existing text after a change to font selection or scale.
    pub fn mark_text_dirty(&mut self) {
        let ids: Vec<NodeId> = self
            .store
            .nodes
            .topo
            .iter()
            .enumerate()
            .filter_map(|(index, topo)| {
                (topo.is_live() && self.store.nodes.contents[index].text().is_some()).then_some(
                    NodeId {
                        index: crate::cast::u32_from_usize(index),
                        generation: topo.generation,
                    },
                )
            })
            .collect();
        for id in ids {
            self.clear_metrics(id);
            let _ = self.touch_measure(id);
        }
    }

    /// Logical font sizes are multiplied by `scale` during measure and record.
    pub fn set_text_scale(&mut self, scale: f32) -> Result<(), Error> {
        finite_number(scale)?;
        if scale <= 0.0 {
            return Err(Error::BadNumber);
        }
        if !self.viewport.set_text_scale(scale) {
            return Ok(());
        }
        self.mark_text_dirty();
        Ok(())
    }

    pub fn text_scale(&self) -> f32 {
        self.viewport.text_scale()
    }

    /// Device pixels per scene point. Scroll offsets snap to whole device
    /// pixels when a motion settles, so text and hairlines land on texel
    /// boundaries. The default of 1.0 keeps scene-point rounding.
    pub fn set_pixel_scale(&mut self, scale: f32) -> Result<(), Error> {
        finite_number(scale)?;
        if scale <= 0.0 {
            return Err(Error::BadNumber);
        }
        if self.viewport.set_pixel_scale(scale) {
            self.canvas_geometry_changed();
            self.snap_resting_scrolls();
            self.mark_text_dirty();
            self.scene.bump_layer_epoch();
            self.mark_paint();
        }
        Ok(())
    }

    fn snap_resting_scrolls(&mut self) {
        let scrolls: Vec<NodeId> = self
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
            if self.scroll_phase(id).ok() == Some(crate::motion::ScrollPhase::Idle) {
                self.settle_scroll_pixels(id);
            }
        }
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
        let lines = self.editor_lines(id);
        let mut editor = self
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
                self.tree.word_at(self.id, text, unit)
            }
            fn caret_at(
                &mut self,
                unit: u32,
                affinity: crate::text::Affinity,
            ) -> crate::text::Caret {
                self.tree
                    .caret_for(self.id, unit, affinity)
                    .unwrap_or(crate::text::Caret {
                        unit,
                        x: 0.0,
                        y: 0.0,
                        w: 1.0,
                        h: 0.0,
                        affinity,
                    })
            }
            fn hit_at(&mut self, x: f32, y: f32) -> crate::text::Caret {
                self.tree
                    .caret_at_local(self.id, x, y)
                    .unwrap_or(crate::text::Caret {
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
        let mut query = Query { tree: self, id };
        editor.apply_in(edit, &lines, &mut query);
        let value = editor.value().clone();
        let changed = {
            let mut node = self.node_mut(id)?;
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
            self.touch_measure(id)?;
        }
        if changed || value.selection != prior_selection {
            self.mark_semantics_text(id);
        }
        Ok(value)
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
        let editor = self.node(id).ok()?.text()?.editor.as_ref()?;
        Some((editor.revision(), editor.value().clone()))
    }

    /// The editor string, after [`Tree::text_edit`]. `None` when this node has no editor.
    pub fn editor_text(&self, id: NodeId) -> Option<String> {
        self.node(id)
            .ok()?
            .text()?
            .editor
            .as_ref()
            .map(|editor| editor.value().text.clone())
    }

    /// Rectangles covering a UTF-16 selection, in paragraph space.
    pub fn selection_rects(
        &mut self,
        id: NodeId,
        start: u32,
        end: u32,
    ) -> Result<Vec<Rect>, Error> {
        let (start, end) = if start <= end {
            (start, end)
        } else {
            (end, start)
        };
        if start == end {
            return Ok(Vec::new());
        }
        let (start, end) = if let Some(raw) = self.secure_source_text(id) {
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
        let key = self.text_key_for_editing(id)?;
        Ok(self.layout.shaper.selection_rects(&key, start, end))
    }

    pub(super) fn editor_lines(&mut self, id: NodeId) -> Vec<crate::text::TextLine> {
        let matches = self.node(id).ok().is_some_and(|node| {
            node.text().is_some_and(|text| {
                text.editor
                    .as_ref()
                    .is_some_and(|editor| editor.value().text == text.utf8.as_ref())
            })
        });
        if !matches {
            return Vec::new();
        }
        let Ok(key) = self.text_key_for_editing(id) else {
            return Vec::new();
        };
        let mut lines = self.layout.shaper.metrics(&key).lines.to_vec();
        if let Some(raw) = self.secure_source_text(id) {
            for line in &mut lines {
                line.start = crate::text::grapheme_unit(&raw, line.start);
                line.end = crate::text::grapheme_unit(&raw, line.end);
                line.end_with_break = crate::text::grapheme_unit(&raw, line.end_with_break);
            }
        }
        lines
    }

    pub(super) fn word_at(&mut self, id: NodeId, text: &str, unit: u32) -> (u32, u32) {
        if let Some(raw) = self.secure_source_text(id)
            && raw.as_ref() == text
            && let Ok(key) = self.text_key_for_editing(id)
        {
            let mapped = crate::text::grapheme_index(&raw, unit);
            let (s, e) = self.layout.shaper.word_range(&key, mapped);
            return (
                crate::text::grapheme_unit(&raw, s),
                crate::text::grapheme_unit(&raw, e),
            );
        }
        if let Ok(key) = self.text_key_for_editing(id)
            && key.text.as_ref() == text
        {
            return self.layout.shaper.word_range(&key, unit);
        }
        crate::text::shaper::whitespace_word(text, unit)
    }

    pub fn caret_for(
        &mut self,
        id: NodeId,
        unit: u32,
        affinity: crate::text::Affinity,
    ) -> Result<crate::text::Caret, Error> {
        let key = self.text_key_for_editing(id)?;
        let raw = self.secure_source_text(id);
        let mapped = raw
            .as_deref()
            .map_or(unit, |s| crate::text::grapheme_index(s, unit));
        let mut caret = self.layout.shaper.caret_at_unit(&key, mapped, affinity);
        if let Some(raw) = raw {
            caret.unit = crate::text::grapheme_unit(&raw, caret.unit);
        }
        Ok(caret)
    }

    pub(super) fn caret_at_local(
        &mut self,
        id: NodeId,
        x: f32,
        y: f32,
    ) -> Result<crate::text::Caret, Error> {
        let key = self.text_key_for_editing(id)?;
        let mut caret = self.layout.shaper.caret_at_point(&key, x, y);
        if let Some(raw) = self.secure_source_text(id) {
            caret.unit = crate::text::grapheme_unit(&raw, caret.unit);
        }
        Ok(caret)
    }

    pub fn text_clipboard(&self, id: NodeId) -> Result<Option<String>, Error> {
        let node = self.node(id)?;
        Ok(node
            .text()
            .and_then(|text| text.editor.as_ref())
            .and_then(|editor| editor.clipboard().map(str::to_owned)))
    }

    /// `None` or `""` uses the family registered on the player.
    pub fn set_family(&mut self, id: NodeId, family: Option<&str>) -> Result<(), Error> {
        let family = match family {
            Some(name) if !name.is_empty() => Some(name.to_owned()),
            _ => None,
        };
        self.edit_text(id, |text| text.style_mut().family = family)
    }

    pub(super) fn edit_text(
        &mut self,
        id: NodeId,
        edit: impl FnOnce(&mut TextPayload),
    ) -> Result<(), Error> {
        let (same, transform_changed) = {
            let mut node = self.node_mut(id)?;
            let Some(text) = node.text_mut() else {
                return Err(Error::NotText);
            };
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
            self.refresh_inline_layout(id)?;
        }
        self.touch_measure(id)
    }

    /// Caret for a scene point over a text node. The returned `x` and `y` are
    /// relative to the paragraph origin.
    pub fn caret_at(&mut self, id: NodeId, x: f32, y: f32) -> Result<crate::text::Caret, Error> {
        let (local_x, local_y) = self.scene_to_layout(id, x, y).ok_or(Error::BadNumber)?;
        let (abs_x, abs_y) = self.text_origin(id)?;
        self.caret_at_local(id, local_x - abs_x, local_y - abs_y)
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
        let affinity = if upstream {
            crate::text::Affinity::Upstream
        } else {
            crate::text::Affinity::Downstream
        };
        let caret = self.caret_for(id, unit, affinity)?;
        let (x, y) = self.text_origin(id)?;
        let (x, y) = (x + caret.x, y + caret.y);
        let (mut left, mut top, mut right, mut bottom) = (
            f32::INFINITY,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NEG_INFINITY,
        );
        for (x, y) in [
            (x, y),
            (x + caret.w, y),
            (x, y + caret.h),
            (x + caret.w, y + caret.h),
        ] {
            let (sx, sy) = self.layout_to_scene(id, x, y).ok_or(Error::BadNumber)?;
            left = left.min(sx);
            top = top.min(sy);
            right = right.max(sx);
            bottom = bottom.max(sy);
        }
        Ok(Rect {
            x: left,
            y: top,
            w: right - left,
            h: bottom - top,
        })
    }

    /// Caret rectangle for a UTF-16 index in a text node.
    pub fn caret_at_unit(&mut self, id: NodeId, unit: u32) -> Result<crate::text::Caret, Error> {
        self.caret_for(id, unit, crate::text::Affinity::Downstream)
    }

    /// UTF-16 word range around `unit` in a text node.
    pub fn word_range(&mut self, id: NodeId, unit: u32) -> Result<(u32, u32), Error> {
        let key = self.text_key_for_editing(id)?;
        let raw = self.secure_source_text(id);
        let mapped = raw
            .as_deref()
            .map_or(unit, |s| crate::text::grapheme_index(s, unit));
        let (start, end) = self.layout.shaper.word_range(&key, mapped);
        if let Some(raw) = raw {
            Ok((
                crate::text::grapheme_unit(&raw, start),
                crate::text::grapheme_unit(&raw, end),
            ))
        } else {
            Ok((start, end))
        }
    }

    /// Content box, hidden ancestors, and inherited layout direction.
    ///
    /// `None` means the node is gone or an ancestor id does not resolve.
    pub fn canvas_surface(&self, id: NodeId) -> Option<crate::canvas::CanvasSurface> {
        let (width, height, mut hidden, mut cursor) = {
            let node = self.get(id)?;
            (
                node.content_w(),
                node.content_h(),
                node.hidden_from_paint(),
                node.parent(),
            )
        };
        let rtl = self.layout_direction_rtl(id)?;
        while let Some(parent) = cursor {
            let parent_node = self.get(parent)?;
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
        let key = crate::text::metrics_key(
            Arc::from(utf8),
            Arc::new(style.clone()),
            &[],
            font_size * self.viewport.text_scale(),
            max_width,
        );
        self.layout.shaper.metrics(&key).size
    }

    fn secure_source_text(&self, id: NodeId) -> Option<Arc<str>> {
        let text = self.node(id).ok()?.text()?;
        (text.secure && !text.utf8.is_empty()).then(|| Arc::clone(&text.utf8))
    }

    fn text_key_for_editing(&self, id: NodeId) -> Result<crate::text::MetricsKey, Error> {
        self.text_key_inner(id, true)
    }

    pub(super) fn text_key(&self, id: NodeId) -> Result<crate::text::MetricsKey, Error> {
        self.text_key_inner(id, false)
    }

    fn text_key_inner(&self, id: NodeId, editing: bool) -> Result<crate::text::MetricsKey, Error> {
        let node = self.node(id)?;
        let text = node.text().ok_or(Error::NotText)?;
        let transform = text.style.text_transform;
        let apply_transform =
            text.editor.is_none() && transform != crate::scene::TextTransform::None;
        let transformed_spans: Option<Vec<crate::scene::TextSpan>> =
            (apply_transform && !text.spans.is_empty()).then(|| {
                text.spans
                    .iter()
                    .map(|span| {
                        let mut span = span.clone();
                        span.utf8 = transform.apply(&span.utf8).into_owned();
                        span
                    })
                    .collect()
            });
        let display: Arc<str> = if editing && text.editor.is_some() && text.utf8.is_empty() {
            Arc::from("")
        } else if let Some(ref spans) = transformed_spans {
            Arc::from(
                spans
                    .iter()
                    .map(|span| span.utf8.as_str())
                    .collect::<String>(),
            )
        } else if apply_transform {
            Arc::from(transform.apply(text.display_text()).as_ref())
        } else {
            Arc::clone(text.display_text())
        };
        let spans_slice = transformed_spans.as_deref().unwrap_or(text.spans.as_ref());
        let mut key = crate::text::metrics_key(
            display,
            Arc::clone(&text.style),
            spans_slice,
            text.font_size * self.viewport.text_scale(),
            text.max_width.get(),
        );
        if !text.inline_anchors.is_empty() && node.has_layout() {
            key.inline_boxes = self.layout.arena.inline_metrics(node.idx);
        }
        Ok(key)
    }

    /// Registers a face for later measurement and drawing. The window's font
    /// library is shared, so the raster needs no second copy.
    pub fn register_font(&mut self, family: &str, bytes: &[u8]) -> bool {
        let registered = self.layout.shaper.register_font(family, bytes);
        if registered {
            self.mark_text_dirty();
        }
        registered
    }

    pub fn register_shared_font(&mut self, family: &str, bytes: Arc<[u8]>) -> bool {
        let registered = self.layout.shaper.register_shared_font(family, bytes);
        if registered {
            self.mark_text_dirty();
        }
        registered
    }

    #[cfg(debug_assertions)]
    pub fn unregister_dev_font(&mut self, family: &str) {
        self.layout.shaper.unregister_dev_font(family);
        self.mark_text_dirty();
    }

    pub(super) fn sync_metrics(&mut self) {
        let started = std::time::Instant::now();
        let ids = std::mem::take(&mut self.layout.pending_text);
        for id in ids {
            let flagged = self.node_mut(id).ok().is_some_and(|mut node| {
                let flagged = node
                    .as_ref()
                    .layout_flags()
                    .contains(LayoutFlags::TEXT_DIRTY);
                node.layout_flags_mut().remove(LayoutFlags::TEXT_DIRTY);
                flagged && node.as_ref().text().is_some()
            });
            if !flagged {
                continue;
            }
            let synced = self.sync_metrics_one(id);
            self.layout.metrics.record_sync_visit(synced);
        }
        self.layout
            .metrics
            .add_sync_ms(started.elapsed().as_secs_f64() * 1000.0);
    }

    pub(super) fn sync_metrics_one(&mut self, id: NodeId) -> bool {
        let Ok(key) = self.text_key(id) else {
            return false;
        };
        if key.text.is_empty() {
            self.clear_metrics(id);
            return false;
        }
        let same = self
            .node(id)
            .ok()
            .and_then(|node| node.text())
            .is_some_and(|text| text.cached.as_ref().is_some_and(|cached| *cached == key));
        if same {
            self.layout.shaper.touch(&key);
            return false;
        }
        // Shape at the node's final constraint so the frozen glyphs match the
        // lines Taffy committed to. A wider intrinsic or provisional probe
        // may have reused its size, but it did not shape at this width.
        let metrics = self.layout.shaper.metrics(&key);
        let Ok(mut node) = self.node_mut(id) else {
            return false;
        };
        let Some(text) = node.text_mut() else {
            return false;
        };
        text.metrics = Some(metrics);
        text.cached = Some(key);
        true
    }

    pub(super) fn clear_metrics(&mut self, id: NodeId) {
        if let Ok(mut node) = self.node_mut(id)
            && let Some(text) = node.text_mut()
        {
            text.metrics = None;
            text.cached = None;
            text.painted = None;
        }
    }

    pub(super) fn note_text(&mut self, id: NodeId) {
        let Ok(mut node) = self.node_mut(id) else {
            return;
        };
        if node.as_ref().text().is_none()
            || node
                .as_ref()
                .layout_flags()
                .contains(LayoutFlags::TEXT_DIRTY)
        {
            return;
        }
        node.layout_flags_mut().insert(LayoutFlags::TEXT_DIRTY);
        self.layout.pending_text.push(id);
    }

    pub(super) fn note_text_tree(&mut self, id: NodeId) {
        let mut stack = Vec::new();
        let mut next = Some(id);
        while let Some(current) = next {
            self.note_text(current);
            let Some(node) = self.get(current) else { break };
            if current != id
                && let Some(sibling) = node.next()
            {
                stack.push(sibling);
            }
            next = node.first_child().or_else(|| stack.pop());
        }
    }

    /// Zeros the sync counters for this frame. `layout` and `record` then add to them.
    pub fn prepare_sync_stats(&mut self) {
        self.layout.metrics.reset_sync_stats();
    }

    pub fn sync_stats(&self) -> (u32, u32) {
        self.layout.metrics.sync_counts()
    }

    fn is_paragraph(&self, id: NodeId) -> bool {
        self.get(id)
            .and_then(|node| node.text())
            .is_some_and(|text| text.paragraph)
    }

    pub(super) fn refresh_paragraphs(&mut self, from: NodeId) -> Result<(), Error> {
        let mut cursor = Some(from);
        while let Some(id) = cursor {
            cursor = self.parent(id)?;
            if self.is_paragraph(id) {
                self.rebuild_paragraph(id)?;
            }
        }
        Ok(())
    }

    fn rebuild_paragraph(&mut self, paragraph: NodeId) -> Result<(), Error> {
        let mut spans = Vec::new();
        let mut boxes = Vec::new();
        let mut offset = 0u32;
        let base = self.resolve_text_style(paragraph, style::TextStyle::default())?;
        let mut rich = false;
        let mut child = self.first_child(paragraph)?;
        while let Some(id) = child {
            child = self.next_sibling(id)?;
            let nested = self.is_paragraph(id);
            rich |= nested;
            let authored = if nested {
                self.resolve_text_style(id, base)?
            } else {
                base
            };
            let decoration = authored.decoration.unwrap_or_default();
            let utf8 = if let Some(text) = self.paragraph_contents(id) {
                text
            } else {
                let (align, alt) = self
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
            offset = offset
                .saturating_add(u32::try_from(utf8.encode_utf16().count()).unwrap_or(u32::MAX));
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
            self.set_text_spans(paragraph, spans)?;
        } else {
            let text: String = spans.iter().map(|span| span.utf8.as_str()).collect();
            self.set_text(paragraph, text)?;
        }
        self.set_text_inline_boxes(paragraph, boxes)
    }

    #[doc(hidden)]
    pub fn paragraph_contents(&self, id: NodeId) -> Option<String> {
        self.plain_text(id)
            .ok()
            .flatten()
            .map(str::to_owned)
            .or_else(|| self.text_plain_copy(id, 0, self.text_len(id).ok()?).ok())
    }

    pub(super) fn edit_selection(
        &mut self,
        id: NodeId,
        group: bool,
        action: SelectionAction,
    ) -> Result<Option<String>, Error> {
        let mut visit = vec![id];
        let mut selected = Vec::new();
        while let Some(id) = visit.pop() {
            if group && !self.is_text(id).unwrap_or(false) {
                let start = visit.len();
                let mut child = self.first_child(id).ok().flatten();
                while let Some(id) = child {
                    visit.push(id);
                    child = self.next_sibling(id)?;
                }
                visit[start..].reverse();
            }
            let Some(text) = self.paragraph_contents(id) else {
                continue;
            };
            let state = self.editor_snapshot(id);
            match action {
                SelectionAction::SelectAll => {
                    if state.is_none() {
                        self.text_edit(id, Edit::Load(text))?;
                    }
                    self.text_edit(id, Edit::SelectAll)?;
                }
                SelectionAction::Clear => {
                    if let Some((_, state)) = state {
                        self.text_edit(id, Edit::SetCaret(state.selection.extent))?;
                    }
                }
                SelectionAction::Copy => {
                    if let Some((_, state)) = state {
                        let start = state.selection.base.min(state.selection.extent);
                        let end = state.selection.base.max(state.selection.extent);
                        if start < end {
                            selected.push(self.text_plain_copy(id, start, end)?);
                        }
                    }
                }
            }
        }
        Ok((!selected.is_empty()).then(|| selected.join("\n")))
    }
}

fn transformed_offset(
    text: &TextPayload,
    transform: crate::scene::TextTransform,
    orig_utf16: u32,
) -> (u32, usize) {
    if text.spans.is_empty() {
        return transform.map_utf16_offset(text.display_text(), orig_utf16);
    }
    let mut seen_utf16 = 0u32;
    let mut out_utf16 = 0u32;
    let mut out_byte = 0usize;
    for span in text.spans.iter() {
        let span_u16 = crate::text::utf16_len(&span.utf8);
        if orig_utf16 <= seen_utf16.saturating_add(span_u16) {
            let (du, db) =
                transform.map_utf16_offset(&span.utf8, orig_utf16.saturating_sub(seen_utf16));
            return (out_utf16.saturating_add(du), out_byte + db);
        }
        let transformed = transform.apply(&span.utf8);
        seen_utf16 = seen_utf16.saturating_add(span_u16);
        out_utf16 = out_utf16.saturating_add(crate::text::utf16_len(&transformed));
        out_byte += transformed.len();
    }
    (out_utf16, out_byte)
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
        tree.edit_text(text, |payload| {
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
        let (mapped_start, mapped_end) = tree.display_utf16_range(text, link_start, link_end);
        assert_eq!((mapped_start, mapped_end), (link_start + 1, link_end + 1));
        let key = tree.text_key(text)?;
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
