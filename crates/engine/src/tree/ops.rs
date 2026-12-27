//! Owned scene writes and terminal commands from the script host.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use crate::style::{StylePatch, Tokens};

use crate::Error;
use crate::input::{PointerMask, RecognizerSet};
use crate::motion::{AnimProp, ScrollAxis, Spring};
use crate::scene::{
    CanvasList, CompositorTrackId, ContentMode, ScrollThreshold, ShaderClock, ShaderEffect,
    ShaderProgramId,
};
use crate::semantics::SemanticsHint;
use crate::text::{Edit, InlineAlign, TextEditingValue};

use super::list::{
    DriverId, DriverSet, ListAlign, ListAnimationConfig, ListAxis, ListDiff, ListLayout, ListNodes,
    ListTypePatch, ListViewabilityConfig,
};
use super::platform_view::PlatformViewSpec;
use super::{
    Constraint, DragClaim, FocusOrientation, Gesture, InsetMode, NodeId, NodeState,
    ObservationMask, StateStyle, Tree,
};

pub enum CreateKind {
    View,
    ListCell(ListAxis),
    Stack,
    Scroll(ScrollAxis),
    Paragraph(Arc<str>),
    Literal(Arc<str>),
    Input,
    Image(Box<ImageCreation>),
}

pub struct ImageCreation {
    pub source: Arc<str>,
    pub intrinsic: [f32; 2],
    pub required: bool,
}

pub struct ImageUpdate {
    pub source: Arc<str>,
    pub intrinsic: Option<(f32, f32)>,
    pub required: Option<bool>,
}

pub struct InputPresentation {
    pub placeholder: Arc<str>,
    pub secure: bool,
}

pub struct ListConfiguration {
    pub estimate: f32,
    pub overscan: i32,
    pub blocked: bool,
    pub max_pool_per_type: u16,
}

pub enum FocusNotice {
    Dispatch,
    Silent,
}

pub enum Op {
    SweepDetached {
        released: Vec<NodeId>,
    },
    SetText {
        id: NodeId,
        text: Arc<str>,
    },
    SetSingleLiteralText {
        parent: NodeId,
        literal: NodeId,
        text: Arc<str>,
    },
    RefreshParagraphs {
        from: NodeId,
    },
    SetInlineObject {
        id: NodeId,
        align: InlineAlign,
        alt: Option<Arc<str>>,
    },
    SetInputValue {
        id: NodeId,
        text: String,
    },
    InitInputWatch {
        id: NodeId,
    },
    RefreshImeFor {
        id: NodeId,
    },
    SetSemantics {
        id: NodeId,
        hint: Box<SemanticsHint>,
    },
    SetSemanticsLabel {
        id: NodeId,
        label: Option<String>,
    },
    ObserveRect {
        id: NodeId,
        mask: ObservationMask,
    },
    SetImage {
        id: NodeId,
        image: Box<ImageUpdate>,
    },
    SetCanvas {
        id: NodeId,
        list: Option<CanvasList>,
    },
    Focusable {
        id: NodeId,
        enabled: bool,
        notice: FocusNotice,
    },
    EventListener(
        NodeId,
        crate::input::EventKind,
        crate::input::EventPhase,
        bool,
    ),
    ListCreate {
        id: DriverId,
        overscan: i32,
        estimate: f32,
    },
    ListBind {
        id: DriverId,
        nodes: Box<ListNodes>,
    },
    ListConfigureLayout {
        id: DriverId,
        layout: Box<ListLayout>,
    },
    SetListContent(NodeId),
    ListApplyDiff {
        id: DriverId,
        diff: Box<ListDiff>,
        shifts: Rc<RefCell<Vec<(u32, i32)>>>,
    },
    ListSetSticky(DriverId, Vec<u32>),
    ListSetPin(DriverId, NodeId),
    ListSetPull(NodeId, bool),
    ListConfigure {
        id: DriverId,
        config: Box<ListConfiguration>,
    },
    ListSetItemTypes(DriverId, Vec<u16>),
    ListPatchItemTypes(DriverId, Box<ListTypePatch>),
    ListSetSpans(DriverId, Vec<u16>),
    ListPatchSpans(DriverId, Box<ListTypePatch>),
    ListSetAnimation(DriverId, Box<ListAnimationConfig>),
    ListSetViewability(DriverId, Box<Option<ListViewabilityConfig>>),
    ListObserveRange(DriverId, bool),
    ListNoteCellBound {
        id: DriverId,
        slot: u32,
        node: NodeId,
        index: u32,
    },
    ListRelease(DriverId),
    StopAnimation(CompositorTrackId),
    SetClass {
        id: NodeId,
        class: Arc<str>,
    },
    SetInlineStyle {
        id: NodeId,
        patch: Option<StylePatch>,
    },
    SetStateStyle {
        id: NodeId,
        state: StateStyle,
        patch: Option<Box<StylePatch>>,
    },
    SetNodeState {
        id: NodeId,
        state: NodeState,
    },
    SetGroup {
        id: NodeId,
        group: Option<Arc<str>>,
    },
    SetStyleData {
        id: NodeId,
        name: Arc<str>,
        enabled: bool,
    },
    SetLayoutInset {
        id: NodeId,
        edges: [f32; 4],
        mode: InsetMode,
    },
    SetTheme {
        tokens: Arc<Tokens>,
    },
    SetDark {
        dark: bool,
    },
    SetTestId {
        id: NodeId,
        value: Option<String>,
    },
    SetSemanticsHidden {
        id: NodeId,
        hidden: bool,
    },
    SetInputPresentation {
        id: NodeId,
        presentation: Box<InputPresentation>,
    },
    SetFocusGroup {
        id: NodeId,
        config: Option<(FocusOrientation, bool)>,
    },
    SetRecognizers {
        id: NodeId,
        set: Box<RecognizerSet>,
    },
    SetHitSlop {
        id: NodeId,
        edges: [f32; 4],
    },
    SetFill {
        id: NodeId,
    },
    RepaintBoundary {
        id: NodeId,
        enabled: bool,
    },
    DragClaim {
        id: NodeId,
        claim: DragClaim,
        pointers: PointerMask,
    },
    ScrollAxis {
        id: NodeId,
        axis: ScrollAxis,
    },
    ScrollPhysics {
        id: NodeId,
        physics: Box<crate::motion::ScrollPhysics>,
        chain: bool,
    },
    StopScroll(NodeId),
    ZoomTarget {
        id: NodeId,
        enabled: bool,
    },
    SetPlatformView {
        id: NodeId,
        spec: Option<Box<PlatformViewSpec>>,
    },
    SetShaderEffect {
        id: NodeId,
        effect: Option<Box<ShaderEffect>>,
    },
    RemoveScrollThreshold {
        id: u32,
    },
    SetDebugOwned {
        id: NodeId,
        enabled: bool,
    },
    SetPointerTrace {
        enabled: bool,
        suppress: bool,
    },
}

pub enum SelectionAction {
    SelectAll,
    Clear,
    Copy,
}

#[cfg(test)]
#[test]
fn op_fits_in_forty_bytes() {
    assert!(size_of::<Op>() <= 40);
}

pub enum SyncOp {
    Focus(NodeId),
    Blur {
        only_if: Option<NodeId>,
    },
    ScrollTo {
        id: NodeId,
        target: [f32; 2],
        motion: crate::motion::ScrollMotion,
    },
    Fling {
        id: NodeId,
        velocity: [f32; 2],
    },
    Animate {
        id: NodeId,
        prop: AnimProp,
        from: f32,
        to: f32,
        stiffness: f32,
        damping: f32,
        retarget: bool,
    },
    EditText {
        id: NodeId,
        edit: Edit,
    },
    Selection {
        id: NodeId,
        group: bool,
        action: SelectionAction,
    },
    SetAnchor {
        id: NodeId,
        constraint: Option<Constraint>,
    },
    RegisterShader {
        source: String,
        clock: ShaderClock,
    },
    AddScrollThreshold {
        id: NodeId,
        rule: ScrollThreshold,
    },
    ListScrollToIndex {
        viewport: NodeId,
        index: u32,
        align: ListAlign,
        animated: bool,
    },
    ScrollPhase(NodeId),
}

pub enum Reply {
    Done,
    Gestures(Vec<Gesture>),
    Motion(CompositorTrackId),
    Edited(TextEditingValue),
    Clipboard(Option<String>),
    Shader(ShaderProgramId),
    Threshold(u32),
    ScrollPhase(crate::motion::ScrollPhase),
}

#[derive(Default)]
pub struct Batch {
    pub calls: u32,
    pub equal: u32,
    pub text_writes: u32,
    pub created: u32,
    pub sets: u32,
    pub structural: bool,
    pub gestures: Vec<Gesture>,
    pub retired: Vec<NodeId>,
    pub input_baselines: Vec<(NodeId, String)>,
    pub refresh_ime: bool,
    pub error: Option<Error>,
}

impl Tree {
    pub fn with_drivers<R>(&mut self, run: impl FnOnce(&mut DriverSet, &mut Self) -> R) -> R {
        let mut drivers = std::mem::take(&mut self.drivers);
        let result = run(&mut drivers, self);
        self.drivers = drivers;
        result
    }

    pub fn list_visible_range(&self, viewport: NodeId) -> Option<std::ops::Range<u32>> {
        let id = self.drivers.driver_for_viewport(viewport)?;
        self.drivers.list_visible_range(id, self)
    }

    pub fn layout_and_measure_lists(&mut self) -> Result<bool, Error> {
        self.with_drivers(|drivers, tree| drivers.layout_and_measure_lists(tree))
    }

    pub fn apply_ops(&mut self, ops: &mut Vec<Op>) -> Batch {
        let mut batch = Batch::default();
        for op in ops.drain(..) {
            if let Err(error) = self.apply_op(op, &mut batch) {
                batch.error = Some(error);
                break;
            }
        }
        batch
    }

    fn apply_op(&mut self, op: Op, batch: &mut Batch) -> Result<(), Error> {
        batch.calls += 1;
        match op {
            Op::SweepDetached { released } => {
                for id in released {
                    self.discard_if_unattached(id);
                }
                let discarded = self.discard_detached();
                batch.gestures.extend(discarded.gestures);
                batch.structural |= !discarded.ids.is_empty();
                batch.retired.extend(discarded.ids);
            }
            Op::SetText { id, text } => {
                if self.plain_text(id)? == Some(text.as_ref()) {
                    batch.equal += 1;
                } else {
                    self.set_shared_text(id, text)?;
                    batch.text_writes += 1;
                    batch.sets += 1;
                }
            }
            Op::SetSingleLiteralText {
                parent,
                literal,
                text,
            } => {
                let (changed, nested) = self
                    .set_single_literal_text(parent, literal, text)?
                    .ok_or(Error::NotAChild)?;
                if changed {
                    batch.sets += 1;
                    batch.text_writes += 1;
                    if nested && let Some(from) = self.parent(parent)? {
                        self.refresh_paragraphs(from)?;
                    }
                } else {
                    batch.equal += 1;
                }
            }
            Op::RefreshParagraphs { from } => self.refresh_paragraphs(from)?,
            Op::SetInlineObject { id, align, alt } => self.set_inline_object(id, align, alt)?,
            Op::SetInputValue { id, text } => {
                if self.editor_text(id).as_deref() != Some(&text) {
                    let mut node = self.node_mut(id)?;
                    let input = node.text_mut().ok_or(Error::NotText)?;
                    let edit = if input.input_value_set {
                        Edit::Replace {
                            text,
                            record_undo: false,
                        }
                    } else {
                        Edit::Load(text)
                    };
                    let edited = self.text_edit(id, edit)?;
                    self.node_mut(id)?
                        .text_mut()
                        .ok_or(Error::NotText)?
                        .input_value_set = true;
                    batch.input_baselines.push((id, edited.text));
                }
            }
            Op::InitInputWatch { id } => {
                batch
                    .input_baselines
                    .push((id, self.editor_text(id).unwrap_or_default()));
            }
            Op::RefreshImeFor { id } => batch.refresh_ime |= self.focused() == Some(id),
            Op::SetSemantics { id, mut hint } => {
                if let Some(autofill) = &mut hint.autofill {
                    autofill.value = self.editor_text(id).unwrap_or_default();
                }
                self.set_semantics(id, *hint)?;
            }
            Op::SetSemanticsLabel { id, label } => {
                self.update_semantics_label(id, label)?;
            }
            Op::ObserveRect { id, mask } => {
                self.set_rect_observation(id, mask)?;
            }
            Op::SetImage { id, image } => {
                self.set_shared_image(id, image.source, image.intrinsic)?;
                if let Some(required) = image.required {
                    self.set_image_mode(id, ContentMode::Fill, required)?;
                }
                batch.sets += 1;
            }
            Op::SetCanvas { id, list } => {
                let clearing = list.is_none();
                match self.set_canvas(id, list) {
                    Err(Error::UnknownNode) if clearing => {}
                    other => other?,
                }
            }
            Op::Focusable {
                id,
                enabled,
                notice,
            } => {
                let gestures = self.set_focusable(id, enabled)?;
                if matches!(notice, FocusNotice::Dispatch) {
                    batch.gestures.extend(gestures);
                }
                batch.sets += 1;
            }
            Op::EventListener(id, kind, phase, enabled) => {
                self.set_event_listener(id, kind, phase, enabled)?
            }
            Op::ListCreate {
                id,
                overscan,
                estimate,
            } => self.drivers.list_install(id, overscan, estimate),
            Op::ListBind { id, nodes } => {
                self.drivers.list_bind(id, *nodes);
            }
            Op::ListConfigureLayout { id, layout } => {
                self.drivers
                    .list_configure_layout(id, *layout)
                    .map_err(|_| Error::BadNumber)?;
            }
            Op::SetListContent(id) => super::scroll::set_list_container_extent(self, id, 0.0, 0.0),
            Op::ListApplyDiff { id, diff, shifts } => {
                *shifts.borrow_mut() =
                    self.with_drivers(|drivers, tree| drivers.apply_list_diff(tree, id, *diff));
            }
            Op::ListConfigure { id, config } => {
                self.drivers.list_configure(
                    id,
                    config.estimate,
                    config.overscan,
                    config.blocked,
                    config.max_pool_per_type,
                );
            }
            Op::ListSetItemTypes(id, types) => {
                let _ =
                    self.with_drivers(|drivers, tree| drivers.set_list_item_types(tree, id, types));
            }
            Op::ListPatchItemTypes(id, patch) => {
                let _ = self
                    .with_drivers(|drivers, tree| drivers.patch_list_item_types(tree, id, *patch));
            }
            Op::ListSetSpans(id, spans) => self.drivers.set_list_spans(id, spans),
            Op::ListPatchSpans(id, patch) => self.drivers.patch_list_spans(id, *patch),
            Op::ListSetAnimation(id, config) => {
                self.with_drivers(|drivers, tree| drivers.set_list_animation(tree, id, *config));
            }
            Op::ListSetViewability(id, config) => {
                self.drivers.set_list_viewability(id, *config);
            }
            Op::ListObserveRange(id, observe) => {
                self.drivers.set_list_observe_range(id, observe);
            }
            Op::ListSetPull(viewport, enabled) => {
                super::scroll::configure_list_pull(self, viewport, enabled)?;
            }
            Op::ListSetSticky(id, sticky) => self.drivers.set_list_sticky(id, sticky),
            Op::ListSetPin(id, pin) => self.drivers.set_list_pin(id, pin),
            Op::ListNoteCellBound {
                id,
                slot,
                node,
                index,
            } => self.drivers.note_cell_bound(id, slot, node, index),
            Op::ListRelease(id) => {
                self.drivers.list_release(id);
            }
            Op::StopAnimation(track) => self.cancel_motion(track),
            Op::SetClass { id, class } => self.set_class_str(id, &class)?,
            Op::SetInlineStyle { id, patch } => self.set_inline_style(id, patch)?,
            Op::SetStateStyle { id, state, patch } => {
                self.set_state_style(id, state, patch.map(|patch| *patch))?;
            }
            Op::SetNodeState { id, state } => self.set_node_state(id, state)?,
            Op::SetGroup { id, group } => self.set_group(id, group)?,
            Op::SetStyleData { id, name, enabled } => self.set_style_data(id, &name, enabled)?,
            Op::SetLayoutInset { id, edges, mode } => self.set_layout_inset(id, edges, mode)?,
            Op::SetTheme { tokens } => self.set_theme_tokens(&tokens),
            Op::SetDark { dark } => self.set_dark(dark),
            Op::SetTestId { id, value } => self.set_test_id(id, value)?,
            Op::SetSemanticsHidden { id, hidden } => self.set_semantics_hidden(id, hidden)?,
            Op::SetInputPresentation { id, presentation } => {
                self.set_input_presentation(id, presentation.placeholder, presentation.secure)?;
            }
            Op::SetFocusGroup { id, config } => self.set_focus_group(id, config)?,
            Op::SetRecognizers { id, set } => self.set_recognizers(id, *set)?,
            Op::SetHitSlop { id, edges } => self.set_hit_slop(id, edges)?,
            Op::SetFill { id } => self.set_fill(id)?,
            Op::RepaintBoundary { id, enabled } => self.set_repaint_boundary(id, enabled)?,
            Op::DragClaim {
                id,
                claim,
                pointers,
            } => self.set_drag_claim_for(id, claim, pointers)?,
            Op::ScrollAxis { id, axis } => self.set_scroll_axis(id, axis)?,
            Op::ScrollPhysics { id, physics, chain } => {
                self.set_scroll_physics(id, *physics)?;
                self.set_scroll_chain(id, chain)?;
            }
            Op::StopScroll(id) => self.stop_scroll(id)?,
            Op::ZoomTarget { id, enabled } => self.set_zoom_target(id, enabled)?,
            Op::SetPlatformView { id, spec } => {
                super::platform_view::install_platform_view(self, id, spec.map(|spec| *spec))?
            }
            Op::SetShaderEffect { id, effect } => {
                self.set_shader_effect(id, effect.map(|effect| *effect))?
            }
            Op::RemoveScrollThreshold { id } => self.remove_scroll_threshold(id),
            Op::SetDebugOwned { id, enabled } => self.set_debug_owned(id, enabled),
            Op::SetPointerTrace { enabled, suppress } => self.set_pointer_trace(enabled, suppress),
        }
        batch.gestures.extend(self.take_style_gestures());
        Ok(())
    }

    pub fn apply_sync(&mut self, op: SyncOp) -> Result<Reply, Error> {
        Ok(match op {
            SyncOp::Focus(id) => Reply::Gestures(self.focus(id)?),
            SyncOp::Blur { only_if } => {
                if only_if.is_none() || only_if == self.focused() {
                    Reply::Gestures(self.blur())
                } else {
                    Reply::Done
                }
            }
            SyncOp::ScrollTo {
                id,
                target: [x, y],
                motion,
            } => {
                self.scroll_to(id, x, y, motion)?;
                Reply::Done
            }
            SyncOp::Fling {
                id,
                velocity: [x, y],
            } => {
                self.arm_fling(id, x, y)?;
                Reply::Done
            }
            SyncOp::Animate {
                id,
                prop,
                from,
                to,
                stiffness,
                damping,
                retarget,
            } => {
                let threshold = crate::motion::RestThreshold::for_prop(prop);
                if !crate::motion::is_valid_spring_params(
                    from, to, stiffness, damping, 1.0, threshold,
                ) {
                    return Err(Error::BadNumber);
                }
                let (x0, v0) = if retarget {
                    self.motion_state(id, prop).unwrap_or((from, 0.0))
                } else {
                    (from, 0.0)
                };
                Reply::Motion(self.animate(
                    id,
                    prop,
                    Box::new(Spring {
                        x0,
                        v0,
                        target: to,
                        stiffness,
                        damping,
                        threshold,
                    }),
                ))
            }
            SyncOp::EditText { id, edit } => Reply::Edited(self.text_edit(id, edit)?),
            SyncOp::Selection { id, group, action } => {
                Reply::Clipboard(self.edit_selection(id, group, action)?)
            }
            SyncOp::SetAnchor { id, constraint } => {
                self.set_bounds_pager(id, None)?;
                self.set_constraint(id, constraint)?;
                Reply::Done
            }
            SyncOp::RegisterShader { source, clock } => {
                Reply::Shader(self.register_shader_program(&source, clock)?)
            }
            SyncOp::AddScrollThreshold { id, rule } => {
                Reply::Threshold(self.add_scroll_threshold(id, rule)?)
            }
            SyncOp::ListScrollToIndex {
                viewport,
                index,
                align,
                animated,
            } => {
                if let Some(id) = self.drivers.driver_for_viewport(viewport) {
                    let _ = self.with_drivers(|drivers, tree| {
                        drivers.list_scroll_to_index(id, tree, index as usize, align, animated)
                    });
                }
                Reply::Done
            }
            SyncOp::ScrollPhase(id) => Reply::ScrollPhase(self.scroll_phase(id)?),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::MonoShaper;

    #[test]
    fn retired_slots_reuse_with_incremented_generation_and_reject_stale_ops() {
        let mut tree = Tree::new(MonoShaper::default());
        let first = tree.view().unwrap();
        let id = tree.create_node(CreateKind::View).unwrap();
        assert_ne!(first.index, id.index);
        assert_eq!(NodeId::from_raw(id.to_raw()), id);
        assert!(tree.node(id).unwrap().has_layout());
        assert_eq!(tree.node(id).unwrap().id(), id);
        assert_eq!(tree.store.root, Some(first));

        let batch = tree.apply_ops(&mut vec![Op::SweepDetached { released: vec![id] }]);
        assert_eq!(batch.retired, [id]);
        let replacement = tree.view().unwrap();
        assert_eq!(replacement.index, id.index);
        assert_eq!(replacement.generation, id.generation + 1);
        let batch = tree.apply_ops(&mut vec![Op::SetClass {
            id,
            class: Arc::from("w-20"),
        }]);
        assert!(matches!(batch.error, Some(Error::UnknownNode)));
        let batch = tree.apply_ops(&mut vec![Op::SweepDetached { released: vec![id] }]);
        assert!(batch.retired.is_empty());
        assert!(tree.node(replacement).is_ok());
    }

    #[test]
    fn stack_child_pinning_survives_deferred_style_writes() -> Result<(), Error> {
        let mut tree = Tree::new(MonoShaper::default());
        let stack = tree.create_node(CreateKind::Stack)?;
        let child = tree.create_node(CreateKind::View)?;
        tree.insert(stack, child, None)?;
        let batch = tree.apply_ops(&mut vec![Op::SetClass {
            id: child,
            class: Arc::from("w-20"),
        }]);
        assert!(batch.error.is_none());
        let style = tree.node(child)?.style();
        assert_eq!(style.grid_row, taffy::prelude::line(1));
        assert_eq!(style.grid_column, taffy::prelude::line(1));
        Ok(())
    }
}
