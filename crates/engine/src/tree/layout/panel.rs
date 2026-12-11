use super::{
    AvailableSpace, Error, FxHashMap, Instant, LayoutFlags, MeasureEnv, NodeId, Rect, Shaper, Size,
    SubtreeSpace, Tree, leaf_output, measure_leaf,
};

impl Tree {
    /// The pointer region wins a drag on the claimed axis before scrolling does.
    pub fn set_drag_claim(
        &mut self,
        id: NodeId,
        claim: super::super::DragClaim,
    ) -> Result<(), Error> {
        self.set_drag_claim_for(id, claim, crate::input::PointerMask::ALL)
    }

    /// Limits a drag claim to the given pointer sources.
    pub fn set_drag_claim_for(
        &mut self,
        id: NodeId,
        claim: super::super::DragClaim,
        pointers: crate::input::PointerMask,
    ) -> Result<(), Error> {
        let mut node = self.node_mut(id)?;
        let behavior = node.behavior_mut();
        behavior.drag_claim = claim;
        behavior.recognizers.drag_pointers = pointers;
        Ok(())
    }

    /// Mark `id` as a relayout boundary so its subtree lays out independently.
    /// Popovers and dropdowns declare this before [`Tree::measure_panel`] so
    /// the measurement does not dirty the rest of the tree.
    pub fn set_panel(&mut self, id: NodeId) -> Result<(), Error> {
        let mut style = self.node(id)?.style().as_ref().clone();
        // A boundary needs definite inputs on the panel itself; pin its own
        // size so the subtree resolves against a stable box.
        style.overflow = taffy::Point {
            x: taffy::Overflow::Visible,
            y: taffy::Overflow::Visible,
        };
        self.write_style(id, style)?;
        if let Ok(mut node) = self.node_mut(id) {
            node.layout_flags_mut()
                .insert(LayoutFlags::RELAYOUT_BOUNDARY);
        }
        Ok(())
    }

    pub(in crate::tree) fn open_measure(&mut self) {
        if self.measure_open {
            return;
        }
        self.shaper.begin_frame();
        self.measure_open = true;
    }

    pub(in crate::tree) fn finish_measure(&mut self) {
        if !self.measure_open {
            return;
        }
        self.shaper.end_frame();
        self.measure_open = false;
    }

    fn measure_subtree(
        &mut self,
        idx: super::super::node::SlotIdx,
        definite: Size<Option<f32>>,
        available: Size<AvailableSpace>,
        measured: &mut Vec<NodeId>,
    ) -> Result<Size<f32>, Error> {
        let _trace = tracing::trace_span!(target: "impasto::layout", "measure_subtree").entered();
        let saved = self
            .layout_arena
            .begin_panel(&mut self.nodes, idx, definite, available);
        let mut env = MeasureEnv {
            topo: &self.nodes.topo,
            contents: &self.nodes.contents,
            shaper: &mut *self.shaper,
            text_scale: self.text_scale,
            text_reused: &self.text_reused,
            text_shaped: &self.text_shaped,
            provisional: FxHashMap::default(),
        };
        self.layout_arena.compute_layout_with_measure(
            &self.nodes,
            idx,
            available,
            |inputs, context, style, needs_baseline, inline| {
                leaf_output(inputs, style, |known, available| {
                    measure_leaf(
                        &mut env,
                        known,
                        available,
                        context,
                        measured,
                        needs_baseline,
                        inline,
                    )
                })
            },
        );
        self.layout_arena.end_panel(&mut self.nodes, idx, saved);
        Ok(self.layout_arena.layout(idx)?.size)
    }

    /// Lay out `id`'s subtree under `space` and return the content size.
    ///
    /// The caller then pins the panel with [`Tree::set_axis_size`] so the
    /// recorded frame uses the measured box. `MaxContent` measures naturally,
    /// `CappedMax` re-lays out with the cap when the natural size exceeds it,
    /// and `Definite` lays out with the given width.
    pub fn measure_panel(&mut self, id: NodeId, space: SubtreeSpace) -> Result<(f32, f32), Error> {
        let idx = self
            .nodes
            .opt_idx(id)
            .filter(|idx| self.nodes.topo[idx.slot()].is_layout_active())
            .ok_or(Error::NoRoot)?;
        let definite = match space {
            SubtreeSpace::Definite { width, height } => Size {
                width: Some(width),
                height,
            },
            SubtreeSpace::MaxContent | SubtreeSpace::CappedMax(_) => Size::NONE,
        };
        let started = Instant::now();
        let mut measured = Vec::new();
        self.open_measure();
        let available =
            definite.map(|size| size.map_or(AvailableSpace::MaxContent, AvailableSpace::Definite));
        let mut size = self.measure_subtree(idx, definite, available, &mut measured)?;
        if let SubtreeSpace::CappedMax(cap) = space
            && size.width > cap
        {
            size = self.measure_subtree(
                idx,
                Size::NONE,
                Size {
                    width: AvailableSpace::Definite(cap),
                    height: AvailableSpace::MaxContent,
                },
                &mut measured,
            )?;
        }
        for id in measured {
            self.note_text(id);
        }
        if let Ok(mut node) = self.node_mut(id) {
            node.layout_flags_mut().insert(LayoutFlags::BOUNDARY_DIRTY);
        }
        self.place_boundary(id)?;
        self.canvas_geometry_changed();
        self.layout_work_ms += started.elapsed().as_secs_f64() * 1000.0;
        Ok((size.width, size.height))
    }

    pub fn rect(&self, id: NodeId) -> Result<Rect, Error> {
        let (x, y) = self.layout_point(id)?;
        let node = self.node(id)?;
        Ok(Rect {
            x,
            y,
            w: node.w(),
            h: node.h(),
        })
    }

    /// Measures `panel` and writes only its transform so it sits outside `anchor`.
    ///
    /// The anchor is read with [`Tree::scene_rect`]. Width is capped to the window
    /// minus the always-on safe area. A panel that does not fit below flips above.
    pub fn place_panel(
        &mut self,
        panel: NodeId,
        anchor: NodeId,
        align: super::super::PanelAlign,
    ) -> Result<(), Error> {
        let (safe_l, safe_t, safe_r, safe_b) = self.safe;
        let (win_w, win_h) = if self.window.0 > 0.0 && self.window.1 > 0.0 {
            self.window
        } else {
            let (vw, vh) = self.viewport.unwrap_or((0.0, 0.0));
            (self.origin.0 + vw, self.origin.1 + vh)
        };
        let cap = (win_w - safe_l - safe_r).max(1.0);
        let (_, ph) = self.measure_panel(panel, SubtreeSpace::CappedMax(cap))?;
        let pw = self.node(panel)?.w();
        let anchor_box = self.scene_rect(anchor)?;
        let (mut x, mut y) = match align {
            super::super::PanelAlign::BelowStart => (anchor_box.x, anchor_box.y + anchor_box.h),
            super::super::PanelAlign::BelowEnd => (
                anchor_box.x + anchor_box.w - pw,
                anchor_box.y + anchor_box.h,
            ),
            super::super::PanelAlign::BelowCenter => (
                anchor_box.x + (anchor_box.w - pw) * 0.5,
                anchor_box.y + anchor_box.h,
            ),
            super::super::PanelAlign::AboveStart => (anchor_box.x, anchor_box.y - ph),
        };
        let right = win_w - safe_r;
        let bottom = win_h - safe_b;
        if y + ph > bottom && anchor_box.y - ph >= safe_t {
            y = anchor_box.y - ph;
        }
        let max_x = (right - pw).max(safe_l);
        let max_y = (bottom - ph).max(safe_t);
        x = x.clamp(safe_l, max_x);
        y = y.clamp(safe_t, max_y);
        self.set_transform(panel, x, y, 0.0, 1.0)
    }

    /// Scene position of the border box. Scroll and transform stay out of this sum.
    pub(in crate::tree) fn layout_point(&self, id: NodeId) -> Result<(f32, f32), Error> {
        let mut x = 0.0;
        let mut y = 0.0;
        let mut current = Some(id);
        while let Some(cid) = current {
            let node = self.node(cid)?;
            x += node.x();
            y += node.y();
            current = node.parent();
        }
        Ok((x + self.origin.0, y + self.origin.1))
    }
}
