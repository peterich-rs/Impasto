//! [`impasto::session::Session`] implementation for [`JsSession`].

use super::*;

impl Session for JsSession {
    fn prepare_platform_handoff(&mut self) -> bool {
        self.vm.host.runtime.prepare_migration();
        true
    }

    fn finish_platform_handoff(&mut self) {
        self.vm.host.runtime.finish_migration(&execution_limits(
            impasto::session::ScriptExecution::PlatformUi,
            self.development,
        ));
    }

    fn register_shader_program(
        &mut self,
        source: &str,
        clock: impasto::ui::scene::ShaderClock,
    ) -> Result<impasto::ui::scene::ShaderProgramId, impasto::ui::scene::ShaderError> {
        self.inner
            .tree
            .borrow_mut()
            .register_shader_program(source, clock)
    }
    fn set_counters(&mut self, enabled: bool) {
        self.inner.counters.set(enabled);
    }

    fn runtime_sample(&self) -> Option<impasto::session::RuntimeSample> {
        let mut sample = self.runtime_counters()?;
        sample.heap_bytes = self.vm.host.runtime.heap_bytes();
        Some(sample)
    }

    fn runtime_counters(&self) -> Option<impasto::session::RuntimeSample> {
        let counts = self.vm.host.runtime.counts();
        Some(impasto::session::RuntimeSample {
            promises: counts.promises,
            timers: counts.timers,
            requests: counts.requests,
            queued_events: counts.queued_events,
            queued_bytes: counts.queued_bytes,
            heap_bytes: None,
        })
    }

    #[cfg(debug_assertions)]
    fn devtools_eval(&mut self, source: &str) -> Result<String, String> {
        self.vm.host.devtools_eval(source)
    }

    fn js_memory_detail(&self) -> Option<impasto::session::JsMemoryDetail> {
        self.vm.host.runtime.memory_detail()
    }

    fn js_resources_snapshot(&self) -> Option<impasto::session::JsResourcesSnapshot> {
        Some(self.vm.host.resources_snapshot())
    }

    fn run_js_gc(&mut self) -> Option<impasto::session::JsGcResult> {
        self.vm.host.commit_pending().ok()?;
        let result = self.vm.host.runtime.run_gc();
        if result.is_some() {
            self.inner.nodes_changed_since_gc.set(false);
            sweep_detached(&self.vm.host);
            let _ = self.vm.host.settle_timelines();
            let _ = self.vm.host.drain_jobs();
        }
        result
    }

    fn set_js_sampler_config(&mut self, config: impasto::session::SamplerConfig) -> bool {
        self.vm.set_sampler(config)
    }

    fn take_js_stack_samples(&mut self) -> Vec<impasto::session::StackSample> {
        self.vm.take_live_samples()
    }

    fn set_trace(&mut self, enabled: bool) {
        self.inner.trace.set(enabled);
    }

    fn take_script_error(&mut self) -> Option<String> {
        JsSession::take_script_error(self)
    }

    fn image_observations(&self) -> Vec<impasto::session::ImageObservation> {
        self.vm.host.image_observations()
    }

    fn image_status(
        &mut self,
        observation: impasto::session::ImageObservation,
        status: impasto::session::ImageLoadStatus,
    ) {
        if let Err(message) = self.vm.host.image_status(observation, status) {
            self.note_script_error(message);
        }
    }

    fn take_image_prefetches(&mut self) -> Vec<String> {
        std::mem::take(&mut *self.inner.prefetches.borrow_mut())
    }

    fn take_image_cache_clears(&mut self) -> Vec<impasto::session::ImageCacheScope> {
        std::mem::take(&mut *self.inner.cache_clears.borrow_mut())
    }

    fn image_prefetch_done(
        &mut self,
        source: Arc<str>,
        status: Result<(), (impasto::session::ImageErrorCode, String)>,
    ) {
        if let Err(message) = self.vm.host.image_prefetch_done(&source, status) {
            self.note_script_error(message);
        }
    }

    fn image_cache_cleared(&mut self, scope: impasto::session::ImageCacheScope) {
        if let Err(message) = self.vm.host.image_cache_cleared(scope) {
            self.note_script_error(message);
        }
    }

    fn take_faults(&mut self) -> Vec<impasto::session::ScriptFault> {
        JsSession::take_faults(self)
    }

    fn metrics(&mut self, metrics: &Metrics) {
        let inner = &self.inner;
        let previous = inner.window_metrics.replace(*metrics);
        if previous.width != metrics.width || previous.height != metrics.height {
            inner.apply_viewport(*metrics);
        }
        let mut tree = inner.tree.borrow_mut();
        let _ = tree.set_safe_area(
            metrics.width,
            metrics.height,
            metrics.padding.left,
            metrics.padding.top,
            metrics.padding.right,
            metrics.padding.bottom,
        );
        let _ = tree.set_titlebar_area(metrics.titlebar_area);
        let keyboard_height = metrics
            .keyboard_occlusion
            .map_or(metrics.view_insets.bottom, |rect| rect.h);
        let _ = tree.set_style_keyboard_height(keyboard_height.max(0.0));
        if metrics.device_pixel_ratio.is_finite() && metrics.device_pixel_ratio > 0.0 {
            let _ = tree.set_pixel_scale(metrics.device_pixel_ratio);
        }
        drop(tree);
        if previous != *metrics
            && let Err(message) = self.vm.host.apply_window_metrics()
        {
            self.note_script_error(message);
        }
    }

    fn window_display(&mut self, display: impasto::session::WindowDisplay) {
        let inner = &self.inner;
        {
            let mut current = inner.window_display.borrow_mut();
            if *current == display {
                return;
            }
            *current = display;
        }
        if let Err(message) = self.vm.host.apply_window_metrics() {
            self.note_script_error(message);
        }
    }

    fn prepare_frame_input(&mut self, time: impasto::session::FrameTime) {
        self.vm.host.sync_clock_only_f64(time.mono_ms);
        self.inner
            .tree
            .borrow_mut()
            .set_motion_clock(time.target_ms);
    }

    fn pointer(&mut self, event: impasto::ui::input::PointerEvent) {
        self.pointer_moves(event, &[]);
    }

    fn pointer_moves(
        &mut self,
        event: impasto::ui::input::PointerEvent,
        history: &[impasto::ui::input::PointerSample],
    ) {
        if self.script_halted() {
            return;
        }
        use impasto::ui::input::Phase;
        if event.phase == Phase::Move {
            for sample in history
                .iter()
                .filter(|sample| sample.time_ms <= event.time_ms)
            {
                let intermediate = impasto::ui::input::PointerEvent {
                    x: sample.x,
                    y: sample.y,
                    time_ms: sample.time_ms,
                    ..event
                };
                if let Err(message) = self.vm.host.raw_pointer(intermediate) {
                    self.note_script_error(message);
                }
            }
        }
        let prevented = match self.vm.host.raw_pointer(event) {
            Ok(value) => value,
            Err(message) => {
                self.note_script_error(message);
                false
            }
        };
        if self.script_halted() {
            return;
        }
        let inner = &self.inner;
        inner.last_pointer.set(Some(event));
        {
            let mut active = inner.active_pointers.borrow_mut();
            match event.phase {
                Phase::Down => {
                    active.insert(event.pointer, event);
                }
                Phase::Move => {
                    if let Some(sample) = active.get_mut(&event.pointer) {
                        *sample = event;
                    }
                }
                Phase::Up | Phase::Cancel => {
                    active.remove(&event.pointer);
                }
                _ => {}
            }
        }
        let gestures = if prevented && event.phase == Phase::Up {
            inner
                .tree
                .borrow_mut()
                .pointer(impasto::ui::input::PointerEvent {
                    phase: Phase::Cancel,
                    ..event
                })
        } else if prevented && event.phase == Phase::Wheel {
            inner.tree.borrow_mut().cancel_wheel_scroll();
            Vec::new()
        } else if prevented && matches!(event.phase, Phase::Down | Phase::Move) {
            Vec::new()
        } else {
            inner.tree.borrow_mut().pointer_with_history(event, history)
        };
        bump(&inner.marks.pointers);
        if let Err(message) = dispatch_pointer(&self.vm.host, gestures) {
            self.note_script_error(message);
        }
    }

    fn take_back_enabled(&mut self) -> Option<bool> {
        self.vm.host.take_back_enabled()
    }

    fn frame_rate_policy(&self) -> impasto::session::FrameRatePolicy {
        self.vm
            .host
            .effective_frame_rate_policy()
            .unwrap_or(impasto::session::FrameRatePolicy::High)
    }

    fn explicit_frame_rate_policy(&self) -> Option<impasto::session::FrameRatePolicy> {
        self.vm.host.effective_frame_rate_policy()
    }

    fn back_gesture(&mut self, event: impasto::session::BackGesture) -> bool {
        use impasto::session::BackGesture;
        let progress = if let BackGesture::Progress(value) = event {
            value
        } else {
            0.0
        };
        self.inner.tree.borrow_mut().set_back_progress(progress);
        match self.vm.host.back_gesture(event) {
            Ok(handled) => handled,
            Err(message) => {
                self.note_script_error(message);
                true
            }
        }
    }

    fn input(&mut self, event: InputEvent) {
        self.handle_input(event);
    }

    fn take_ime(&mut self) -> Option<impasto::session::ImeUpdate> {
        let inner = &self.inner;
        inner.ime.borrow_mut().take()
    }

    fn settings(&mut self, settings: &PlatformSettings) {
        let inner = &self.inner;
        let previous = inner.platform.borrow().clone();
        let changed = previous != *settings;
        let scale_changed = (previous.text_scale - settings.text_scale).abs() > f32::EPSILON;
        inner.text_scale.set(settings.text_scale);
        inner.reduce_motion.set(settings.reduce_motion);
        *inner.platform.borrow_mut() = settings.clone();
        {
            let mut tree = inner.tree.borrow_mut();
            tree.set_class_environment(class_environment(settings, self.vm.host.effective_dark()));
            if scale_changed {
                let _ = tree.set_text_scale(settings.text_scale);
            }
        }
        if !changed {
            return;
        }
        inner.settings_frame.set(true);
        if let Err(message) = self.vm.host.apply_settings() {
            self.note_script_error(message);
        }
    }

    fn semantics_action(&mut self, action: impasto::ui::semantics::SemanticsAction) {
        let inner = &self.inner;
        let wrapper_edit = match &action {
            impasto::ui::semantics::SemanticsAction::SetText { id, text }
            | impasto::ui::semantics::SemanticsAction::Autofill { id, text } => {
                let tree = inner.tree.borrow();
                let autofill = matches!(
                    action,
                    impasto::ui::semantics::SemanticsAction::Autofill { .. }
                );
                tree.semantics_edit_target(*id, autofill)
                    .filter(|node| tree.is_text(*node).is_ok_and(|is_text| !is_text))
                    .map(|node| (node, text))
            }
            _ => None,
        };
        let result = if let Some((node, text)) = wrapper_edit {
            dispatch_text(&self.vm.host, node, text)
        } else {
            let gestures = inner.tree.borrow_mut().semantics_action(action);
            dispatch_gestures(&self.vm.host, gestures)
        };
        if let Err(message) = result {
            self.note_script_error(message);
        }
    }

    #[cfg(debug_assertions)]
    fn set_dev_error(&mut self, overlay: Option<impasto::ui::tree::DevErrorOverlay>) -> bool {
        self.inner.tree.borrow_mut().set_dev_error(overlay)
    }

    #[cfg(debug_assertions)]
    fn reload_dev_font(&mut self, relative: &str, bytes: Option<Arc<[u8]>>) -> Result<(), String> {
        let families = self.inner.dev_fonts.borrow();
        let Some(family) = families.get(relative) else {
            return Ok(());
        };
        let mut tree = self.inner.tree.borrow_mut();
        let updated = match bytes {
            Some(bytes) => tree.register_shared_font(family, bytes),
            None => {
                tree.unregister_dev_font(family);
                true
            }
        };
        if !updated {
            return Err(format!("Could not register updated font {family}"));
        }
        Ok(())
    }

    fn apply_source_patch(&mut self, source: &str) -> Result<bool, String> {
        self.vm.apply_source_patch(source)
    }

    fn update_source(
        &mut self,
        source: &str,
        shaper: Box<dyn Shaper>,
        time: impasto::session::FrameTime,
    ) -> Result<(), String> {
        let prior = &self.inner;
        let log = Rc::clone(&prior.log);
        let mut candidate = Self::open_source(
            source.as_bytes(),
            "app.js",
            shaper,
            Box::new(move |level, line| log(level, line)),
            prior.config.clone(),
        )
        .map_err(|error| error.to_string())?;
        candidate.metrics(&prior.window_metrics.get());
        candidate.settings(&prior.platform.borrow());
        candidate.window_display(prior.window_display.borrow().clone());
        candidate.set_semantics_enabled(prior.tree.borrow().semantics_enabled());
        candidate
            .set_window_drag_regions_enabled(prior.tree.borrow().window_drag_regions_enabled());
        candidate.set_autofill_enabled(prior.tree.borrow().autofill_enabled());
        candidate.set_trace(prior.trace.get());
        let mut output = candidate.frame(time);
        if let Some(fault) = candidate.take_faults().into_iter().next() {
            return Err(fault.message);
        }
        if output
            .layers
            .as_ref()
            .is_none_or(|tree| tree.layers.is_empty())
            || output.exit
        {
            return Err("updated script did not produce a scene".to_owned());
        }
        if output.platform_views.is_none() {
            // The previous runtime may have placed views with overlapping node IDs.
            output.platform_views = Some(Arc::default());
        }
        if output.window_drag_regions.is_none()
            && candidate.inner.tree.borrow().window_drag_regions_enabled()
        {
            let regions: Arc<[impasto::ui::tree::WindowDragRegion]> =
                candidate.inner.tree.borrow().window_drag_regions().into();
            candidate.window_drag_regions = Arc::clone(&regions);
            output.window_drag_regions = Some(regions);
        }
        if prior.paused.get() {
            candidate.inner.paused.set(true);
            candidate.last_frame_mono_ms = None;
            output.again = candidate.wants_frame();
        }
        candidate.reload_frame = Some(output);
        *self = candidate;
        Ok(())
    }

    fn set_semantics_enabled(&mut self, enabled: bool) {
        let inner = &self.inner;
        inner.tree.borrow_mut().set_semantics_enabled(enabled);
    }

    fn set_window_drag_regions_enabled(&mut self, enabled: bool) {
        let inner = &self.inner;
        inner
            .tree
            .borrow_mut()
            .set_window_drag_regions_enabled(enabled);
    }

    fn set_autofill_enabled(&mut self, enabled: bool) {
        let inner = &self.inner;
        inner.tree.borrow_mut().set_autofill_enabled(enabled);
    }

    fn take_exit(&mut self) -> bool {
        self.exit.replace(false)
    }

    fn take_clipboard(&mut self) -> Option<String> {
        let inner = &self.inner;
        inner.clipboard.borrow_mut().take()
    }

    fn ime_dismissed(&mut self) {
        let inner = &self.inner;
        bump(&inner.marks.ime);
        {
            let mut ime = inner.ime.borrow_mut();
            ime.shown = false;
            ime.dirty = true;
        }
        let gestures = inner.tree.borrow_mut().blur();
        if let Err(message) = dispatch_gestures(&self.vm.host, gestures) {
            self.note_script_error(message);
        }
    }

    fn frame(&mut self, time: impasto::session::FrameTime) -> impasto::session::FrameOutput {
        if self.script_halted() {
            return impasto::session::FrameOutput::unchanged();
        }
        let offset = time.vsync_ms - time.mono_ms;
        if offset.is_finite() {
            self.gesture_clock_offset_ms = offset;
        }
        if let Some(mut output) = self.reload_frame.take() {
            output.again |= self.wants_frame();
            return output;
        }
        self.vm.record_stack_samples();
        let vm_host = Rc::clone(&self.vm.host);
        let host = &*vm_host;
        let inner = host.inner();
        inner.settings_frame.set(false);
        let script = match self.run_script_stage(host, inner, time) {
            Ok(timing) => timing,
            Err(hold) => return hold.into_output(self),
        };
        let settled = match self.settle_frame_layout(host, inner, script.paused) {
            Ok(outcome) => outcome,
            Err(hold) => return hold.into_output(self),
        };
        let snapshot = self.record_and_snapshot(inner);
        self.assemble_frame_output(host, inner, script, settled, snapshot)
    }

    fn advance_script_deadline(&mut self, mono_ms: i64) -> impasto::session::ScriptInvalidation {
        use impasto::session::ScriptInvalidation;

        let host = Rc::clone(&self.vm.host);
        if self.script_halted() || self.inner.paused.get() {
            return ScriptInvalidation::Unchanged;
        }
        host.set_clock(mono_ms);
        self.vm.drain_local_io();
        let result = (if host.jobs_pending() {
            host.drain_jobs()
        } else {
            Ok(())
        })
        .and_then(|()| host.fire_timers())
        .and_then(|()| host.drain_jobs())
        .and_then(|()| self.run_reactive());
        if let Err(error) = result {
            self.note_script_error(error);
            return ScriptInvalidation::Ui;
        }
        let inner = &self.inner;
        let tree = inner.tree.borrow();
        if tree.needs_layout()
            || tree.has_pending_styles()
            || tree.semantics_pending()
            || tree
                .next_gesture_deadline_ms()
                .is_some_and(|deadline| deadline - self.gesture_clock_offset_ms <= mono_ms as f64)
            || tree
                .drivers
                .next_wake_ms()
                .is_some_and(|deadline| deadline - self.gesture_clock_offset_ms <= mono_ms as f64)
            || inner.driver_frame.get()
            || inner.settings_frame.get()
            || host.jobs_pending()
            || host.needs_frame()
            || host.has_frame_request()
        {
            ScriptInvalidation::Ui
        } else if tree.needs_paint() || self.vm.host.has_paints() {
            ScriptInvalidation::Content
        } else {
            ScriptInvalidation::Unchanged
        }
    }

    fn next_motion_deadline_ms(&self) -> Option<f64> {
        if self.script_halted() || self.inner.paused.get() {
            return None;
        }
        self.inner.tree.borrow().next_motion_deadline_ms()
    }

    fn advance_motion_deadline(
        &mut self,
        time: impasto::session::FrameTime,
    ) -> impasto::session::MotionInvalidation {
        use impasto::session::MotionInvalidation;
        if self.script_halted() || self.inner.paused.get() {
            return MotionInvalidation::Unchanged;
        }
        let inner = &self.inner;
        let had_active = inner.tree.borrow().motion_active();
        if !had_active {
            return MotionInvalidation::Unchanged;
        }
        {
            let mut tree = inner.tree.borrow_mut();
            if inner.reduce_motion.get() {
                tree.finish_motions_with(impasto::ui::motion::MotionEndReason::ReducedMotion);
            } else {
                tree.tick_motions(time.target_ms);
            }
            drop(tree.take_motion_end_events());
        }
        let settled = inner.tree.borrow().has_timeline_end_events();
        if settled {
            let host = Rc::clone(&self.vm.host);
            if let Err(message) = host.settle_timelines() {
                self.note_script_error(message);
            }
            let _ = host.drain_jobs();
            MotionInvalidation::Settled
        } else {
            MotionInvalidation::Unchanged
        }
    }

    fn prefetch_compositor_window(
        &mut self,
        time: impasto::session::FrameTime,
    ) -> impasto::session::FrameOutput {
        self.prefetching_list = true;
        let output = self.frame(time);
        self.prefetching_list = false;
        output
    }

    fn wants_frame(&mut self) -> bool {
        if self.script_halted() {
            self.ui_work_pending = false;
            return false;
        }
        let inner = &self.inner;
        if self.suppress_demand.replace(false) {
            self.ui_work_pending = true;
            inner.settings_frame.set(false);
            self.vm.host.take_wants_frame();
            return false;
        }
        let (visual, motion) = {
            let tree = inner.tree.borrow();
            (
                tree.needs_layout()
                    || tree.needs_paint()
                    || tree.has_pending_styles()
                    || tree.semantics_pending()
                    || tree.overlay_animating(),
                tree.motion_active(),
            )
        };
        let jobs = self.vm.host.jobs_pending();
        let soon = self.vm.host.needs_frame();
        let explicit = inner.settings_frame.take() || self.vm.host.take_wants_frame();
        let driver = inner.driver_frame.get();
        let paints = !inner.paused.get() && self.vm.host.has_paints();
        self.ui_work_pending =
            explicit || visual || jobs || soon || (!self.prefetching_list && driver) || paints;
        self.ui_work_pending || driver || motion
    }

    fn compositor_eligibility(
        &self,
        tracks: &[impasto::ui::scene::CompositorTrack],
    ) -> impasto::ui::scene::CompositorEligibility {
        use impasto::ui::scene::CompositorBlockReason;

        let inner = &self.inner;
        let host = &self.vm.host;
        if inner.tree.borrow().overlay_visible() {
            return Err(CompositorBlockReason::PendingUiWork);
        }
        if host.observes_frame() {
            return Err(CompositorBlockReason::GlobalFrameHook);
        }
        let tree = inner.tree.borrow();
        if let Some(node) = canvas::compositor_observer(inner, &tree) {
            return Err(CompositorBlockReason::CanvasVisibilityObserver {
                node: node.to_raw(),
            });
        }
        tree.compositor_eligibility(tracks, |node| host.observes_scroll(node.to_raw()))?;
        if self.ui_work_pending || host.has_deferred() || inner.paused.get() {
            return Err(CompositorBlockReason::PendingUiWork);
        }
        Ok(())
    }

    fn commit_compositor_state(&mut self, snapshot: &impasto::ui::scene::CompositorSnapshot) {
        self.inner
            .tree
            .borrow_mut()
            .commit_compositor_state(snapshot);
    }

    fn memory_pressure(&mut self) {
        if self.script_halted() {
            return;
        }
        if let Err(error) = self.vm.host.memory_pressure() {
            self.note_script_error(error);
        }
        if let Err(error) = self.run_reactive() {
            self.note_script_error(error);
        }
        if !self.script_halted() {
            let _ = self.run_js_gc();
        }
    }

    fn idle_gc_needed(&self) -> bool {
        !self.script_halted() && self.inner.nodes_changed_since_gc.get()
    }

    fn run_idle_gc(&mut self) {
        if self.script_halted() || !self.inner.nodes_changed_since_gc.get() {
            return;
        }
        if let Err(error) = self.vm.host.commit_pending() {
            self.note_script_error(error.to_string());
            return;
        }
        self.inner.nodes_changed_since_gc.set(false);
        if let Err(error) = self.vm.host.run_idle_gc() {
            self.note_script_error(error);
        } else {
            sweep_detached(&self.vm.host);
            let _ = self.vm.host.settle_timelines();
            if self.vm.host.jobs_pending() {
                if let Err(error) = self.vm.host.drain_jobs() {
                    self.note_script_error(error);
                } else if let Err(error) = self.run_reactive() {
                    self.note_script_error(error);
                }
            }
        }
    }

    fn lifecycle(&mut self, event: impasto::session::Lifecycle) {
        let inner = &self.inner;
        let paused = matches!(
            event,
            impasto::session::Lifecycle::Hidden | impasto::session::Lifecycle::Paused
        );
        inner.paused.set(paused);
        if paused {
            self.last_frame_mono_ms = None;
            self.window_focus(false);
        }
    }

    fn pointer_exit(&mut self, event: impasto::ui::input::PointerEvent) {
        let locked = self.inner.tree.borrow().pointer_locked(event.pointer);
        if !locked
            && self
                .inner
                .active_pointers
                .borrow()
                .contains_key(&event.pointer)
        {
            self.pointer(impasto::ui::input::PointerEvent {
                phase: impasto::ui::input::Phase::Cancel,
                ..event
            });
        }
        let leave = self.inner.tree.borrow_mut().clear_hover();
        if let Err(message) = dispatch_pointer(&self.vm.host, leave) {
            self.note_script_error(message);
        }
    }

    fn window_focus(&mut self, focused: bool) {
        if !focused {
            let active = std::mem::take(&mut *self.inner.active_pointers.borrow_mut());
            for (_, sample) in active {
                let event = impasto::ui::input::PointerEvent {
                    phase: impasto::ui::input::Phase::Cancel,
                    buttons: impasto::ui::input::Buttons::empty(),
                    ..sample
                };
                if let Err(message) = self.vm.host.raw_pointer(event) {
                    self.note_script_error(message);
                }
            }
            let gestures = self.inner.tree.borrow_mut().cancel_all_pointers();
            if let Err(message) = dispatch_pointer(&self.vm.host, gestures) {
                self.note_script_error(message);
            }
        }
    }

    fn io_event(&mut self, event: impasto::session::IoEvent) {
        self.vm.deliver_event(event);
        self.script_halted();
    }

    fn io_delivery(&mut self, delivery: impasto::session::Delivery) {
        self.vm.deliver_routed(delivery);
        self.script_halted();
    }

    fn next_script_deadline_ms(&mut self) -> Option<f64> {
        if self.script_halted() || self.inner.paused.get() {
            return None;
        }
        self.vm.host.next_deadline().map(|deadline| deadline as f64)
    }

    fn next_gesture_deadline_ms(&self) -> Option<f64> {
        if self.script_halted() || self.inner.paused.get() {
            return None;
        }
        self.inner
            .tree
            .borrow()
            .next_gesture_deadline_ms()
            .map(|deadline| (deadline - self.gesture_clock_offset_ms).ceil())
    }

    fn next_list_wake_ms(&self) -> Option<f64> {
        if self.script_halted() || self.inner.paused.get() {
            return None;
        }
        self.inner
            .tree
            .borrow()
            .drivers
            .next_wake_ms()
            .map(|deadline| (deadline - self.gesture_clock_offset_ms).ceil())
    }

    fn take_cursor(&mut self) -> Option<impasto::style::Cursor> {
        self.inner.tree.borrow_mut().take_cursor()
    }

    fn begin_repaint_frame(&mut self, enabled: bool, frame_number: u64) {
        self.inner
            .tree
            .borrow_mut()
            .begin_repaint_frame(enabled, frame_number);
    }

    fn set_remote_overlay(&mut self, config: impasto::ui::tree::RemoteOverlayConfig) {
        self.inner.settings_frame.set(true);
        self.inner.tree.borrow_mut().set_remote_overlay(config);
    }

    fn repaint_leaderboard(&self, limit: usize) -> Vec<impasto::ui::tree::NodeRepaintStats> {
        self.inner.tree.borrow().repaint_leaderboard(limit)
    }

    fn take_picked_view(&mut self) -> Option<impasto::ui::tree::PickedViewEvent> {
        self.inner.tree.borrow_mut().take_picked_view()
    }

    fn inspector_snapshot(&self) -> Option<String> {
        Some(self.inner.tree.borrow().debug_snapshot_limited(512))
    }

    fn inspector_snapshot_limited(&self, max_nodes: usize) -> Option<String> {
        Some(self.inner.tree.borrow().debug_inspector_snapshot(max_nodes))
    }

    fn inspect_layout_issues(&mut self) -> Option<String> {
        Some(self.inner.tree.borrow_mut().inspect_layout_issues())
    }

    fn inspector_probe(&self, x: f32, y: f32) -> Option<String> {
        Some(self.inner.tree.borrow().debug_probe(x, y))
    }
}

pub(super) fn display_fault(message: &str, stack: &str) -> String {
    if stack.is_empty() {
        message.to_owned()
    } else {
        format!("{message}\n{stack}")
    }
}
