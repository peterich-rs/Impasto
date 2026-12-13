//! One-shot `frame.json` for `IMPASTO_INSPECT`. Written on the render thread
//! after a successful present, next to the dump PNG when both are set.

use std::path::Path;

use engine::scene::{LayerId, LayerKind, LayerTree};

use crate::timing::FrameTiming;

/// Writes `<dir>/frame.json`. Creates the directory. The caller exits the
/// process after the first successful write, the same way a dump does.
pub fn write_frame(
    dir: &Path,
    tree: &LayerTree,
    timing: &FrameTiming,
    phases: Option<&engine::session::FramePhases>,
    issues_json: &str,
) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let mut out = String::new();
    out.push('{');
    push_key(&mut out, "frame");
    push_u64(&mut out, timing.number);
    out.push(',');
    push_key(&mut out, "timing");
    timing_json(&mut out, timing);
    out.push(',');
    push_key(&mut out, "phases");
    match phases {
        Some(phases) => phases_json(&mut out, phases),
        None => out.push_str("null"),
    }
    out.push(',');
    push_key(&mut out, "layers");
    out.push('[');
    let mut first = true;
    write_layer(tree, tree.root, &mut out, &mut first);
    out.push(']');
    out.push(',');
    push_key(&mut out, "issues");
    if issues_json.starts_with('[') || issues_json.starts_with('{') {
        out.push_str(issues_json);
    } else {
        out.push_str("[]");
    }
    out.push('}');
    out.push('\n');
    std::fs::write(dir.join("frame.json"), out)
}

fn write_layer(tree: &LayerTree, id: LayerId, out: &mut String, first: &mut bool) {
    let Some(layer) = tree.layers.get(id.0 as usize) else {
        return;
    };
    if !*first {
        out.push(',');
    }
    *first = false;
    out.push('{');
    push_key(out, "id");
    push_u64(out, u64::from(id.0));
    out.push(',');
    push_key(out, "kind");
    out.push('"');
    out.push_str(kind_name(&layer.kind));
    out.push('"');
    if let LayerKind::Picture { picture } = layer.kind {
        out.push(',');
        push_key(out, "picture");
        push_u64(out, picture.0);
        out.push(',');
        push_key(out, "commands");
        let count = tree
            .picture(picture)
            .map(|picture| picture.commands().len())
            .unwrap_or(0);
        push_u64(out, count as u64);
        if let Some(picture) = tree.picture(picture) {
            out.push(',');
            push_key(out, "origin");
            out.push('[');
            push_f32(out, picture.origin.0);
            out.push(',');
            push_f32(out, picture.origin.1);
            out.push(']');
        }
    }
    out.push(',');
    push_key(out, "children");
    out.push('[');
    let mut child_first = true;
    let mut child = layer.first_child;
    while let Some(id) = child {
        write_layer(tree, id, out, &mut child_first);
        child = tree.layers.get(id.0 as usize).and_then(|layer| layer.next);
    }
    out.push_str("]}");
}

fn kind_name(kind: &LayerKind) -> &'static str {
    match kind {
        LayerKind::Fill { .. } => "fill",
        LayerKind::Paint(_) => "paint",
        LayerKind::Offset { .. } => "offset",
        LayerKind::Transform { .. } | LayerKind::TransformMatrix { .. } => "transform",
        LayerKind::Clip { .. }
        | LayerKind::CornerClip { .. }
        | LayerKind::ClipPath { .. }
        | LayerKind::PathClip { .. } => "clip",
        LayerKind::Opacity { .. } => "opacity",
        LayerKind::Blur { .. } => "blur",
        LayerKind::ColorFilter { .. } => "colorFilter",
        LayerKind::DropShadow { .. } => "dropShadow",
        LayerKind::BackdropBlur { .. } => "backdropBlur",
        LayerKind::BackdropMaterial { .. } => "backdropMaterial",
        LayerKind::Blend { .. } => "blend",
        LayerKind::Mask { .. } => "mask",
        LayerKind::Picture { .. } => "picture",
        LayerKind::PlatformView { .. } => "platformView",
    }
}

fn timing_json(out: &mut String, timing: &FrameTiming) {
    out.push('{');
    field_f64(out, "sessionMs", timing.session_ms, true);
    field_f64(out, "workMs", timing.work_ms, false);
    field_f64(out, "uiMs", timing.schedule.ui_ms(), false);
    field_f64(out, "rasterMs", timing.schedule.raster_ms(), false);
    field_f64(out, "queueMs", timing.schedule.queue_ms(), false);
    field_f64(out, "e2eMs", timing.schedule.e2e_ms(), false);
    let raster = timing.raster;
    field_f64(
        out,
        "encodeMs",
        raster.encode.as_secs_f64() * 1_000.0,
        false,
    );
    field_f64(out, "flushMs", raster.flush.as_secs_f64() * 1_000.0, false);
    field_f64(
        out,
        "acquireMs",
        raster.acquire.as_secs_f64() * 1_000.0,
        false,
    );
    field_u64(out, "draws", u64::from(raster.render.draws), false);
    field_u64(out, "passes", u64::from(raster.render.passes), false);
    field_u64(out, "vertexBytes", raster.render.vertex_bytes, false);
    field_u64(out, "uniformBytes", raster.render.uniform_bytes, false);
    field_u64(out, "stopBytes", raster.render.stop_bytes, false);
    field_u64(out, "extraBytes", raster.render.extra_bytes, false);
    field_u64(
        out,
        "meshUploadBytes",
        raster.render.mesh_upload_bytes,
        false,
    );
    field_u64(
        out,
        "atlasUploadBytes",
        raster.render.atlas_upload_bytes,
        false,
    );
    field_f64(out, "budgetMs", timing.interval_ms, false);
    field_f64(out, "gestureMs", timing.gesture_ms, false);
    field_f64(out, "scriptMs", timing.script_ms, false);
    field_f64(out, "layoutMs", timing.layout_ms, false);
    field_f64(out, "layoutCbMs", timing.layout_cb_ms, false);
    field_f64(out, "syncMs", timing.sync_ms, false);
    field_f64(out, "recordMs", timing.record_ms, false);
    field_f64(out, "semanticsMs", timing.semantics_ms, false);
    field_f64(out, "platformViewsMs", timing.platform_views_ms, false);
    field_f64(out, "accessibilityMs", timing.accessibility_ms, false);
    field_f64(out, "submitMs", timing.submit_ms, false);
    field_f64(out, "presentMs", timing.present_ms, false);
    field_u64(out, "layers", u64::from(timing.layer_count), false);
    field_u64(out, "atlasEntries", u64::from(timing.atlas_entries), false);
    field_u64(out, "pictures", u64::from(timing.pictures), false);
    field_u64(out, "textures", u64::from(timing.textures), false);
    out.push('}');
}

fn phases_json(out: &mut String, phases: &engine::session::FramePhases) {
    out.push('{');
    field_f64(out, "motionMs", phases.script.motion_ms, true);
    field_f64(out, "dispatchMs", phases.script.dispatch_ms, false);
    field_f64(out, "timerMs", phases.script.timer_ms, false);
    field_f64(out, "rafMs", phases.script.raf_ms, false);
    field_f64(out, "callbackMs", phases.script.callback_ms, false);
    field_f64(out, "flushMs", phases.script.flush_ms, false);
    field_f64(out, "layoutCbMs", phases.layout_cb_ms, false);
    field_f64(out, "syncMs", phases.sync_ms, false);
    field_f64(out, "layworkMs", phases.trace.laywork_ms, false);
    field_u64(out, "passes", u64::from(phases.trace.layout_passes), false);
    field_u64(out, "reuse", u64::from(phases.trace.text_reused), false);
    field_u64(out, "shaped", u64::from(phases.trace.text_shaped), false);
    field_u64(out, "pointers", u64::from(phases.trace.pointers), false);
    field_u64(out, "keys", u64::from(phases.trace.keys), false);
    field_f64(out, "canvasRecordMs", phases.trace.canvas_record_ms, false);
    field_f64(
        out,
        "canvasPrepareMs",
        phases.trace.canvas_prepare_ms,
        false,
    );
    field_u64(out, "canvasOps", u64::from(phases.trace.canvas_ops), false);
    field_u64(
        out,
        "canvasSegments",
        u64::from(phases.trace.canvas_segments),
        false,
    );
    field_u64(
        out,
        "canvasRedraws",
        u64::from(phases.trace.canvas_redraws),
        false,
    );
    field_u64(
        out,
        "canvasReused",
        u64::from(phases.trace.canvas_reused),
        false,
    );
    out.push('}');
}

fn field_f64(out: &mut String, key: &str, value: f64, first: bool) {
    if !first {
        out.push(',');
    }
    push_key(out, key);
    push_f64(out, value);
}

fn field_u64(out: &mut String, key: &str, value: u64, first: bool) {
    if !first {
        out.push(',');
    }
    push_key(out, key);
    push_u64(out, value);
}

fn push_key(out: &mut String, key: &str) {
    out.push('"');
    out.push_str(key);
    out.push_str("\":");
}

fn push_u64(out: &mut String, value: u64) {
    out.push_str(&value.to_string());
}

fn push_f32(out: &mut String, value: f32) {
    push_f64(out, f64::from(value));
}

fn push_f64(out: &mut String, value: f64) {
    if value.is_finite() {
        out.push_str(&format!("{value:.3}"));
    } else {
        out.push('0');
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use engine::scene::{Picture, PictureId};

    use super::*;

    fn picture(id: u64, commands: usize) -> Arc<Picture> {
        Arc::new(Picture::new(
            PictureId(id),
            1,
            (1.5, 2.5),
            Arc::from(vec![
                engine::scene::Command::Fill {
                    color: [0, 0, 0, 0],
                };
                commands
            ]),
        ))
    }

    fn timing(number: u64) -> FrameTiming {
        FrameTiming {
            number,
            vsync_ms: 0.0,
            target_ms: 0.0,
            work_ms: 1.55,
            session_ms: 1.25,
            gesture_ms: 0.0,
            script_ms: 0.5,
            layout_ms: 0.4,
            layout_cb_ms: 0.0,
            sync_ms: 0.0,
            record_ms: 0.0,
            semantics_ms: 0.0,
            submit_ms: 0.2,
            present_ms: 0.1,
            shapes_built: 0,
            shapes_measure_hit: 0,
            shapes_measure_miss: 0,
            shapes_paint_hit: 0,
            shapes_paint_miss: 0,
            atlas_hits: 0,
            picture_rebuilt: 0,
            picture_reused: 0,
            layer_count: 3,
            atlas_entries: 1,
            pictures: 1,
            textures: 0,
            interval_ms: 0.0,
            ..FrameTiming::default()
        }
    }

    #[test]
    fn a_nested_tree_writes_layers_and_timing() {
        let tree = LayerTree {
            layers: vec![
                engine::scene::Layer {
                    kind: LayerKind::Offset { x: 0.0, y: 0.0 },
                    parent: None,
                    first_child: Some(LayerId(1)),
                    next: None,
                },
                engine::scene::Layer {
                    kind: LayerKind::Clip {
                        x: 0.0,
                        y: 0.0,
                        w: 10.0,
                        h: 10.0,
                        corner_radius: 0.0,
                    },
                    parent: Some(LayerId(0)),
                    first_child: Some(LayerId(2)),
                    next: None,
                },
                engine::scene::Layer {
                    kind: LayerKind::Picture {
                        picture: PictureId(7),
                    },
                    parent: Some(LayerId(1)),
                    first_child: None,
                    next: None,
                },
            ],
            pictures: vec![picture(7, 3)],
            root: LayerId(0),
            epoch: 1,
            ..LayerTree::empty()
        };
        let dir =
            std::env::temp_dir().join(format!("impasto-inspect-layers-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let phases = engine::session::FramePhases {
            script_ms: 0.5,
            layout_ms: 0.4,
            ..engine::session::FramePhases::default()
        };
        write_frame(&dir, &tree, &timing(4), Some(&phases), "[]").unwrap();
        let text = std::fs::read_to_string(dir.join("frame.json")).unwrap();
        assert!(text.contains("\"frame\":4"), "{text}");
        assert!(text.contains("\"kind\":\"offset\""), "{text}");
        assert!(text.contains("\"kind\":\"clip\""), "{text}");
        assert!(text.contains("\"kind\":\"picture\""), "{text}");
        assert!(text.contains("\"commands\":3"), "{text}");
        assert!(text.contains("\"issues\":[]"), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
