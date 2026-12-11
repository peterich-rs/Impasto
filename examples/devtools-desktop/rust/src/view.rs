use super::{
    BinaryMsgType, Channel, Desktop, DesktopError, DetailField, Overlay, OverlayConfig, Row,
    RowSlice, fields, id, json, number, parse_id, store, string, views,
};

pub(super) async fn refresh_view_snapshot(
    desktop: &Desktop,
    max_nodes: u32,
) -> Result<(), DesktopError> {
    let (generation, payload) = desktop
        .rpc(
            "view.snapshot",
            json!({"max_nodes": max_nodes.clamp(1, 20_000)}),
        )
        .await?;
    let tree = desktop
        .io(move || {
            Ok(views::ViewIndex::new(
                payload.json(Some(BinaryMsgType::ViewSnapshot))?,
            ))
        })
        .await?;
    desktop.update(generation, |state| {
        state.data.view = tree;
        state.changed(Channel::Repaints);
    })
}

pub(super) fn query_view_tree(
    desktop: &Desktop,
    expanded: Vec<String>,
    query: String,
    path: String,
    offset: u32,
    limit: u32,
) -> RowSlice {
    let state = desktop.read();
    state
        .data
        .view
        .rows(&state.data, expanded, &query, &path, offset, limit)
}

pub(super) fn get_view_node_detail(desktop: &Desktop, node: String) -> Vec<DetailField> {
    let state = desktop.read();
    let mut value = state.data.view.detail(&node).unwrap_or_default();
    let mut history = Vec::new();
    let mut latest = None;
    for (frame, batch) in state.data.repaints.iter().rev() {
        if let Some(entry) = batch["entries"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|entry| entry["node_raw"] == node)
        {
            if latest.is_none() {
                latest = Some(entry);
            }
            history.push(frame.to_string());
            if history.len() >= 60 {
                break;
            }
        }
    }
    if let Some(latest) = latest {
        value["latest_repaint"] = latest.clone();
    }
    value["recent_repaint_frames"] = json!(history);
    fields(&value)
}

pub(super) fn node_source(desktop: &Desktop, node: String) -> Vec<DetailField> {
    let state = desktop.read();
    let source = state
        .data
        .view
        .detail(&node)
        .and_then(|value| value.get("source").cloned())
        .filter(|value| !value.is_null())
        .or_else(|| {
            state
                .data
                .repaints
                .values()
                .rev()
                .flat_map(|batch| batch["entries"].as_array().into_iter().flatten())
                .find(|entry| entry["node_raw"] == node)
                .map(|entry| entry["source"].clone())
        });
    source.map(|source| fields(&source)).unwrap_or_default()
}

pub(super) fn node_frames(desktop: &Desktop, node: String) -> Vec<String> {
    desktop
        .read()
        .data
        .repaints
        .iter()
        .rev()
        .filter(|(_, batch)| {
            batch["entries"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|entry| entry["node_raw"] == node)
        })
        .take(16)
        .map(|(frame, _)| frame.to_string())
        .collect()
}

pub(super) async fn load_frame_repaints(
    desktop: &Desktop,
    frame_id: String,
) -> Result<(), DesktopError> {
    let frame = parse_id(&frame_id)?;
    if desktop.read().data.repaints.contains_key(&frame) {
        return Ok(());
    }
    desktop
        .refresh(
            "frame.repaints",
            json!({"frame_id": frame}),
            Some(BinaryMsgType::FrameRepaints),
            Channel::Repaints,
            move |state, value| {
                state.data.repaints.insert(frame, value);
                store::trim_map(&mut state.data.repaints, 480);
            },
        )
        .await
}

pub(super) fn query_frame_repaints(
    desktop: &Desktop,
    frame_id: String,
    path: String,
    sort: String,
    offset: u32,
    limit: u32,
) -> Result<RowSlice, DesktopError> {
    Ok(views::repaints(
        &desktop.read().data,
        parse_id(&frame_id)?,
        &path,
        &sort,
        offset,
        limit,
    ))
}

pub(super) fn frame_repaint_summary(desktop: &Desktop, frame_id: String) -> Vec<DetailField> {
    let state = desktop.read();
    let Some(batch) = frame_id
        .parse::<u64>()
        .ok()
        .and_then(|id| state.data.repaints.get(&id))
    else {
        return Vec::new();
    };
    fields(&json!({
        "total_repainted_views": batch["total_repainted_views"], "overflow_count": batch["overflow_count"],
        "fast_patch": batch["fast_patch_views"], "picture_patch": batch["picture_patch_views"],
        "full_rebuild": batch["full_rebuild_views"], "canvas_redraw": batch["canvas_redraw_views"],
    }))
}

pub(super) async fn refresh_repaint_leaderboard(
    desktop: &Desktop,
    limit: u32,
) -> Result<(), DesktopError> {
    desktop
        .refresh(
            "view.repaint_leaderboard",
            json!({"limit": limit.min(256)}),
            None,
            Channel::Repaints,
            |state, value| state.data.leaderboard = value,
        )
        .await
}

pub(super) async fn refresh_layout_issues(
    desktop: &Desktop,
    inspect: bool,
) -> Result<(), DesktopError> {
    desktop
        .refresh(
            "view.layout_issues",
            json!({"inspect": inspect}),
            None,
            Channel::Repaints,
            |state, value| state.data.layouts = value,
        )
        .await
}

pub(super) async fn load_layer_tree(
    desktop: &Desktop,
    frame_id: Option<String>,
) -> Result<(), DesktopError> {
    let frame_id = frame_id.as_deref().map(parse_id).transpose()?;
    desktop
        .refresh(
            "frame.layer_tree",
            json!({"frame_id": frame_id}),
            Some(BinaryMsgType::ViewSnapshot),
            Channel::Repaints,
            |state, value| state.data.layers = value,
        )
        .await
}

pub(super) fn query_view_inspection(
    desktop: &Desktop,
    mode: String,
    offset: u32,
    limit: u32,
) -> RowSlice {
    let state = desktop.read();
    let value = match mode.as_str() {
        "leaderboard" => &state.data.leaderboard,
        "layout" => &state.data.layouts["issues"],
        "pictures" => &state.data.layers["pictures"],
        _ => &state.data.layers["layers"],
    };
    RowSlice::page(
        value.as_array().into_iter().flatten(),
        offset,
        limit,
        |entry| match mode.as_str() {
            "leaderboard" => Row {
                id: id(&entry["node_raw"]),
                name: format!("View {}", id(&entry["node_raw"])),
                count: number(entry, "total_repaints"),
                kind: string(entry, "last_path").to_owned(),
                detail: format!(
                    "{:.0} / 60 frames · {:.0} layouts",
                    number(entry, "recent_repaints"),
                    number(entry, "total_layouts")
                ),
                ..Row::default()
            },
            "layout" => Row {
                id: id(&entry["parent"]),
                name: format!("Container {}", id(&entry["parent"])),
                detail: format!(
                    "{:.2} used / {:.2} available · child {}",
                    number(entry, "used"),
                    number(entry, "parentSize"),
                    id(&entry["worstChild"])
                ),
                kind: string(entry, "axis").to_owned(),
                count: number(entry, "excess"),
                ..Row::default()
            },
            _ => Row {
                id: id(&entry["id"]),
                name: format!(
                    "{} {}",
                    entry["kind"].as_str().unwrap_or("Picture"),
                    id(&entry["id"])
                ),
                detail: if mode == "pictures" {
                    format!(
                        "{} commands · {} images",
                        entry["commands"], entry["images"]
                    )
                } else {
                    format!(
                        "Parent {} · picture {}",
                        id(&entry["parent"]),
                        id(&entry["picture"])
                    )
                },
                ..Row::default()
            },
        },
    )
}

pub(super) fn view_inspection_detail(
    desktop: &Desktop,
    mode: String,
    key: String,
) -> Vec<DetailField> {
    let state = desktop.read();
    let (value, field) = match mode.as_str() {
        "leaderboard" => (&state.data.leaderboard, "node_raw"),
        "layout" => (&state.data.layouts["issues"], "parent"),
        "pictures" => (&state.data.layers["pictures"], "id"),
        _ => (&state.data.layers["layers"], "id"),
    };
    value
        .as_array()
        .into_iter()
        .flatten()
        .find(|entry| id(&entry[field]) == key)
        .map(fields)
        .unwrap_or_default()
}

pub(super) async fn set_overlay(desktop: &Desktop, config: Overlay) -> Result<(), DesktopError> {
    let config = OverlayConfig {
        highlight_node: config.highlight_node,
        pick_mode: config.pick_mode,
        repaint_rainbow: config.repaint_rainbow,
        layout_scan: config.layout_scan,
    };
    let (generation, payload) = desktop
        .rpc("view.set_overlay", serde_json::to_value(&config)?)
        .await?;
    payload.json(None)?;
    desktop.client.track_layout(generation, config.layout_scan)
}
