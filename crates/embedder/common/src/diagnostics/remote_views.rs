use engine::scene::{LayerKind, LayerTree};
use engine::session::{FrameRepaintBatch, NodeRepaintStats, PickedViewEvent};
use serde::Serialize;
use serde_json::{Value, json};

pub(crate) fn leaderboard(entries: &[NodeRepaintStats]) -> Value {
    Value::Array(entries.iter().map(|entry| json!({
        "node_raw": entry.node.to_raw().to_string(), "generation": entry.node.to_raw() >> 32,
        "total_repaints": entry.total_repaints, "total_layouts": entry.total_layouts,
        "fast_patch_count": entry.path_counts[0], "picture_patch_count": entry.path_counts[1],
        "full_rebuild_count": entry.path_counts[2], "canvas_redraw_count": entry.path_counts[3],
        "last_frame": entry.last_frame, "last_path": entry.last_path.map(|path| path.name()),
        "last_reason": entry.last_reason.bits(), "recent_mask": format!("{:016x}", entry.recent_mask),
        "recent_repaints": entry.recent_mask.count_ones(),
    })).collect())
}

#[derive(Serialize)]
struct RepaintSourceView<'a> {
    component: &'a str,
    path: &'a str,
    line: u32,
    column: u32,
}

#[derive(Serialize)]
struct RepaintEntryView<'a> {
    node_raw: String,
    kind: &'static str,
    rect: [f32; 4],
    path: &'static str,
    reason: u16,
    caused_layout: bool,
    picture_id: Option<String>,
    command_count: usize,
    source: Option<RepaintSourceView<'a>>,
}

#[derive(Serialize)]
pub(super) struct RepaintBatchView<'a> {
    frame_number: u64,
    total_repainted_views: usize,
    overflow_count: usize,
    fast_patch_views: usize,
    picture_patch_views: usize,
    full_rebuild_views: usize,
    canvas_redraw_views: usize,
    entries: Vec<RepaintEntryView<'a>>,
}

pub(super) fn repaints_view(batch: &FrameRepaintBatch) -> RepaintBatchView<'_> {
    let entries = batch
        .entries
        .iter()
        .map(|entry| RepaintEntryView {
            node_raw: entry.node.to_raw().to_string(),
            kind: entry.kind,
            rect: [entry.rect.x, entry.rect.y, entry.rect.w, entry.rect.h],
            path: entry.path.name(),
            reason: entry.reason.bits(),
            caused_layout: entry
                .reason
                .contains(engine::session::RepaintReason::LAYOUT_GEOMETRY),
            picture_id: entry.picture_id.map(|id| id.0.to_string()),
            command_count: entry.command_count,
            source: entry
                .source
                .as_ref()
                .map(|(component, path, line, column)| RepaintSourceView {
                    component: component.as_str(),
                    path: path.as_str(),
                    line: *line,
                    column: *column,
                }),
        })
        .collect();
    RepaintBatchView {
        frame_number: batch.frame_number,
        total_repainted_views: batch.total_repainted_views,
        overflow_count: batch.overflow_count,
        fast_patch_views: batch.path_counts[0],
        picture_patch_views: batch.path_counts[1],
        full_rebuild_views: batch.path_counts[2],
        canvas_redraw_views: batch.path_counts[3],
        entries,
    }
}

pub(super) fn repaints(batch: &FrameRepaintBatch) -> Value {
    serde_json::to_value(repaints_view(batch)).unwrap_or(Value::Null)
}

#[derive(Serialize)]
pub(super) struct PickedView {
    node_id: Option<String>,
    chain: Vec<String>,
    x: f32,
    y: f32,
    #[serde(rename = "final")]
    final_pick: bool,
}

pub(super) fn picked_view(event: &PickedViewEvent) -> PickedView {
    PickedView {
        node_id: event.chain.last().map(|node| node.to_raw().to_string()),
        chain: event
            .chain
            .iter()
            .map(|node| node.to_raw().to_string())
            .collect(),
        x: event.x,
        y: event.y,
        final_pick: event.final_pick,
    }
}

pub(super) fn layer_tree(id: u64, tree: &LayerTree) -> Value {
    const LIMIT: usize = 20_000;
    let layers: Vec<_> = tree
        .layers
        .iter()
        .take(LIMIT)
        .enumerate()
        .map(|(id, layer)| {
            let (kind, picture) = match &layer.kind {
                LayerKind::Paint(_) => ("paint", None),
                LayerKind::Fill { .. } => ("fill", None),
                LayerKind::Offset { .. } => ("offset", None),
                LayerKind::Transform { .. } | LayerKind::TransformMatrix { .. } => {
                    ("transform", None)
                }
                LayerKind::Clip { .. }
                | LayerKind::CornerClip { .. }
                | LayerKind::ClipPath { .. }
                | LayerKind::PathClip { .. } => ("clip", None),
                LayerKind::Opacity { .. } => ("opacity", None),
                LayerKind::Blur { .. } => ("blur", None),
                LayerKind::ColorFilter { .. } => ("color_filter", None),
                LayerKind::DropShadow { .. } => ("drop_shadow", None),
                LayerKind::BackdropBlur { .. } | LayerKind::BackdropMaterial { .. } => {
                    ("backdrop", None)
                }
                LayerKind::Blend { .. } => ("blend", None),
                LayerKind::Mask { .. } => ("mask", None),
                LayerKind::Picture { picture } => ("picture", Some(picture.0.to_string())),
                LayerKind::PlatformView { .. } => ("platform_view", None),
            };
            json!({
                "id": id, "kind": kind, "picture": picture,
                "parent": layer.parent.map(|id| id.0),
                "first_child": layer.first_child.map(|id| id.0), "next": layer.next.map(|id| id.0),
            })
        })
        .collect();
    let pictures: Vec<_> = tree.pictures.iter().take(LIMIT).map(|picture| json!({
        "id": picture.id.0.to_string(), "generation": picture.generation,
        "origin": picture.origin, "commands": picture.commands().len(), "images": picture.images().len(),
    })).collect();
    json!({
        "frame_id": id, "epoch": tree.epoch, "root": tree.root.0, "layers": layers, "pictures": pictures,
        "truncated": tree.layers.len() > LIMIT || tree.pictures.len() > LIMIT,
    })
}
