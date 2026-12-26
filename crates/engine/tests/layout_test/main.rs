//! Layout, hit, and record tests for [`impasto_engine::tree::Tree`].
#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "integration test harness helpers"
)]

#[derive(Clone, Copy, Debug)]
pub(crate) struct Affine {
    a: f32,
    b: f32,
    c: f32,
    d: f32,
    e: f32,
    f: f32,
}

impl Affine {
    pub(crate) fn identity() -> Self {
        Self {
            a: 1.0,
            b: 0.0,
            c: 0.0,
            d: 0.0,
            e: 1.0,
            f: 0.0,
        }
    }
    pub(crate) fn translate(x: f32, y: f32) -> Self {
        Self::paint(x, y, 0.0, 1.0, 1.0)
    }
    pub(crate) fn paint(
        translate_x: f32,
        translate_y: f32,
        rotate_rad: f32,
        scale_x: f32,
        scale_y: f32,
    ) -> Self {
        let (sin, cos) = rotate_rad.sin_cos();
        Self {
            a: scale_x * cos,
            b: -scale_y * sin,
            c: translate_x,
            d: scale_x * sin,
            e: scale_y * cos,
            f: translate_y,
        }
    }
    pub(crate) fn apply(self, x: f32, y: f32) -> (f32, f32) {
        (
            self.a * x + self.b * y + self.c,
            self.d * x + self.e * y + self.f,
        )
    }
    pub(crate) fn around(self, inner: Self) -> Self {
        Self {
            a: self.a * inner.a + self.b * inner.d,
            b: self.a * inner.b + self.b * inner.e,
            c: self.a * inner.c + self.b * inner.f + self.c,
            d: self.d * inner.a + self.e * inner.d,
            e: self.d * inner.b + self.e * inner.e,
            f: self.d * inner.c + self.e * inner.f + self.f,
        }
    }
}

use impasto_engine::{
    input::{Button, DragAxis, Phase, PointerEvent, PointerId, RecognizerSet},
    text::{MonoShaper, Shaper},
    tree::{AxisSize, Edges, Gesture, SubtreeSpace, TrackSize, Tree},
};

mod constraints;
mod debug;
mod flex;
mod grid;
mod picture;
mod pointer;
mod scroll;
mod tree;

pub(crate) fn event(phase: Phase, x: f32, y: f32) -> PointerEvent {
    PointerEvent::new(phase, x, y, 0.0)
}

pub(crate) fn button_event(phase: Phase, x: f32, y: f32, button: Button) -> PointerEvent {
    let mut event = PointerEvent::new(phase, x, y, 0.0);
    event.button = button;
    event.buttons = impasto_engine::input::Buttons::from_button(button);
    event
}

pub(crate) fn timed(phase: Phase, x: f32, y: f32, time_ms: f64) -> PointerEvent {
    PointerEvent::new(phase, x, y, time_ms)
}

pub(crate) fn texts(tree: &mut Tree) -> Result<Vec<String>, impasto_engine::Error> {
    Ok(tree
        .record()?
        .commands
        .iter()
        .filter_map(|command| match command {
            impasto_engine::scene::Command::Text { shaped, .. } => shaped
                .as_deref()
                .map(impasto_engine::text::test_support::mono_text),
            _ => None,
        })
        .collect())
}

pub(crate) fn picture_generation(
    tree: &impasto_engine::scene::LayerTree,
    id: impasto_engine::tree::NodeId,
) -> u64 {
    tree.picture(impasto_engine::tree::picture_id::child_picture_id(id))
        .map(|picture| picture.generation)
        .expect("picture")
}

pub(crate) fn reachable(tree: &impasto_engine::scene::LayerTree) -> usize {
    fn walk(
        layers: &[impasto_engine::scene::Layer],
        id: impasto_engine::scene::LayerId,
        seen: &mut [bool],
    ) {
        let index = id.0 as usize;
        if index >= layers.len() || seen[index] {
            return;
        }
        seen[index] = true;
        if let Some(child) = layers[index].first_child {
            walk(layers, child, seen);
        }
        if let Some(next) = layers[index].next {
            walk(layers, next, seen);
        }
    }
    if tree.layers.is_empty() {
        return 0;
    }
    let mut seen = vec![false; tree.layers.len()];
    walk(&tree.layers, tree.root, &mut seen);
    seen.into_iter().filter(|hit| *hit).count()
}

pub(crate) fn agree(tree: &mut Tree) -> Result<(), impasto_engine::Error> {
    let list = tree.record()?;
    agree_list(tree, &list)
}

pub(crate) fn record_writes(tree: &mut Tree) -> Result<usize, impasto_engine::Error> {
    let _ = tree.record()?;
    Ok(tree.picture_writes())
}

pub(crate) fn agree_list(
    tree: &Tree,
    list: &impasto_engine::scene::DrawList,
) -> Result<(), impasto_engine::Error> {
    let layers = tree.layer_tree();
    let flat = scene_marks_in_commands(&list.commands, Affine::identity(), &[]);
    let layered = scene_marks_in_layers(&layers);
    assert_eq!(
        flat.len(),
        layered.len(),
        "flat {flat:?}\nlayers {layered:?}"
    );
    for (left, right) in flat.iter().zip(layered.iter()) {
        assert_eq!(left.label, right.label, "{flat:?} vs {layered:?}");
        assert!(
            (left.x - right.x).abs() < 0.05 && (left.y - right.y).abs() < 0.05,
            "{left:?} vs {right:?}"
        );
    }
    Ok(())
}

#[derive(Clone, Debug)]
pub(crate) struct Mark {
    label: String,
    x: f32,
    y: f32,
}

#[derive(Clone, Copy)]
pub(crate) struct SceneClip {
    ctm: Affine,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

pub(crate) fn inside_clips(point: (f32, f32), clips: &[SceneClip]) -> bool {
    clips.iter().all(|clip| {
        let (x0, y0) = clip.ctm.apply(clip.x, clip.y);
        let (x1, y1) = clip.ctm.apply(clip.x + clip.w, clip.y + clip.h);
        let (min_x, max_x) = (x0.min(x1), x0.max(x1));
        let (min_y, max_y) = (y0.min(y1), y0.max(y1));
        point.0 >= min_x - 0.01
            && point.0 <= max_x + 0.01
            && point.1 >= min_y - 0.01
            && point.1 <= max_y + 0.01
    })
}

pub(crate) fn push_mark(
    marks: &mut Vec<Mark>,
    label: String,
    x: f32,
    y: f32,
    ctm: Affine,
    clips: &[SceneClip],
) {
    let point = ctm.apply(x, y);
    if inside_clips(point, clips) {
        marks.push(Mark {
            label,
            x: point.0,
            y: point.1,
        });
    }
}

pub(crate) fn scene_marks_in_commands(
    commands: &[impasto_engine::scene::Command],
    ctm: Affine,
    clips: &[SceneClip],
) -> Vec<Mark> {
    let mut marks = Vec::new();
    let mut stack = vec![(ctm, clips.to_vec())];
    for command in commands {
        let (ctm, clips) = stack.last().expect("frame").clone();
        match command {
            impasto_engine::scene::Command::Text { shaped, x, y, .. } => {
                let text = shaped
                    .as_deref()
                    .map(impasto_engine::text::test_support::mono_text)
                    .unwrap_or_default();
                push_mark(&mut marks, text, *x, *y, ctm, &clips);
            }
            impasto_engine::scene::Command::Image { source, x, y, .. } => {
                push_mark(&mut marks, source.to_string(), *x, *y, ctm, &clips);
            }
            impasto_engine::scene::Command::Rect { x, y, color, .. } => {
                push_mark(&mut marks, format!("rect:{color:?}"), *x, *y, ctm, &clips);
            }
            impasto_engine::scene::Command::ShapedRect {
                bounds: [x, y, ..],
                paint,
                ..
            } => {
                push_mark(
                    &mut marks,
                    format!("rect:{:?}", paint.color),
                    *x,
                    *y,
                    ctm,
                    &clips,
                );
            }
            impasto_engine::scene::Command::PushClip { x, y, w, h, .. }
            | impasto_engine::scene::Command::PushCornerClip {
                bounds: [x, y, w, h],
                ..
            }
            | impasto_engine::scene::Command::PushClipPath {
                bounds: [x, y, w, h],
                ..
            } => {
                let mut clips = clips;
                clips.push(SceneClip {
                    ctm,
                    x: *x,
                    y: *y,
                    w: *w,
                    h: *h,
                });
                stack.push((ctm, clips));
            }
            impasto_engine::scene::Command::PushTransform {
                translate_x,
                translate_y,
                rotate_rad,
                scale_x,
                scale_y,
            } => {
                stack.push((
                    Affine::paint(*translate_x, *translate_y, *rotate_rad, *scale_x, *scale_y)
                        .around(ctm),
                    clips,
                ));
            }
            impasto_engine::scene::Command::PushOpacity { .. }
            | impasto_engine::scene::Command::PushBlur { .. }
            | impasto_engine::scene::Command::PushColorFilter { .. }
            | impasto_engine::scene::Command::PushDropShadow { .. }
            | impasto_engine::scene::Command::PushBackdropBlur { .. }
            | impasto_engine::scene::Command::PushBackdropMaterial { .. }
            | impasto_engine::scene::Command::PushMask { .. }
            | impasto_engine::scene::Command::PushPathClip { .. }
            | impasto_engine::scene::Command::PushTransformMatrix { .. }
            | impasto_engine::scene::Command::PushBlend { .. } => {
                stack.push((ctm, clips));
            }
            impasto_engine::scene::Command::Pop => {
                stack.pop();
            }
            impasto_engine::scene::Command::Fill { .. }
            | impasto_engine::scene::Command::BorderRect { .. }
            | impasto_engine::scene::Command::Canvas { .. }
            | impasto_engine::scene::Command::ShaderEffect { .. } => {}
        }
    }
    marks
}

pub(crate) fn scene_marks_in_layers(tree: &impasto_engine::scene::LayerTree) -> Vec<Mark> {
    fn walk(
        tree: &impasto_engine::scene::LayerTree,
        id: impasto_engine::scene::LayerId,
        ctm: Affine,
        clips: &[SceneClip],
        marks: &mut Vec<Mark>,
    ) {
        let mut current = Some(id);
        while let Some(layer_id) = current {
            let Some(layer) = tree.layers.get(layer_id.0 as usize) else {
                return;
            };
            let next = layer.next;
            let child = layer.first_child;
            match layer.kind {
                impasto_engine::scene::LayerKind::PlatformView { .. } => {}
                impasto_engine::scene::LayerKind::Paint(slot) => {
                    let [x, y, ..] = slot.bounds;
                    if slot.color[3] > 0 || slot.stroke_width > 0.0 {
                        push_mark(marks, format!("rect:{:?}", slot.color), x, y, ctm, clips);
                    }
                }
                impasto_engine::scene::LayerKind::Fill {
                    bounds: [x, y, ..],
                    color,
                    ..
                } => {
                    push_mark(
                        marks,
                        format!(
                            "rect:{:?}",
                            impasto_engine::scene::linear_color_bytes(color)
                        ),
                        x,
                        y,
                        ctm,
                        clips,
                    );
                }
                impasto_engine::scene::LayerKind::Offset { x, y } => {
                    if let Some(child) = child {
                        walk(
                            tree,
                            child,
                            Affine::translate(x, y).around(ctm),
                            clips,
                            marks,
                        );
                    }
                }
                impasto_engine::scene::LayerKind::Transform {
                    translate_x,
                    translate_y,
                    rotate_rad,
                    scale_x,
                    scale_y,
                } => {
                    if let Some(child) = child {
                        walk(
                            tree,
                            child,
                            Affine::paint(translate_x, translate_y, rotate_rad, scale_x, scale_y)
                                .around(ctm),
                            clips,
                            marks,
                        );
                    }
                }
                impasto_engine::scene::LayerKind::Clip { x, y, w, h, .. }
                | impasto_engine::scene::LayerKind::CornerClip {
                    bounds: [x, y, w, h],
                    ..
                }
                | impasto_engine::scene::LayerKind::ClipPath {
                    bounds: [x, y, w, h],
                    ..
                } => {
                    if let Some(child) = child {
                        let mut clips = clips.to_vec();
                        clips.push(SceneClip { ctm, x, y, w, h });
                        walk(tree, child, ctm, &clips, marks);
                    }
                }
                impasto_engine::scene::LayerKind::Opacity { .. }
                | impasto_engine::scene::LayerKind::Blur { .. }
                | impasto_engine::scene::LayerKind::ColorFilter { .. }
                | impasto_engine::scene::LayerKind::DropShadow { .. }
                | impasto_engine::scene::LayerKind::BackdropBlur { .. }
                | impasto_engine::scene::LayerKind::BackdropMaterial { .. }
                | impasto_engine::scene::LayerKind::Mask { .. }
                | impasto_engine::scene::LayerKind::PathClip { .. }
                | impasto_engine::scene::LayerKind::TransformMatrix { .. }
                | impasto_engine::scene::LayerKind::Blend { .. } => {
                    if let Some(child) = child {
                        walk(tree, child, ctm, clips, marks);
                    }
                }
                impasto_engine::scene::LayerKind::Picture { picture } => {
                    if let Some(picture) = tree.picture(picture) {
                        let local =
                            Affine::translate(picture.origin.0, picture.origin.1).around(ctm);
                        marks.extend(scene_marks_in_commands(
                            picture.commands().as_ref(),
                            local,
                            clips,
                        ));
                    }
                }
            }
            current = next;
        }
    }
    let mut marks = Vec::new();
    if !tree.layers.is_empty() {
        walk(tree, tree.root, Affine::identity(), &[], &mut marks);
    }
    marks
}
