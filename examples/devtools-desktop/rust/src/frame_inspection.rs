use super::{
    Desktop, DesktopError, DetailField, FrameComparison, FrameSummary, Hit, ProjectedCanvas, Row,
    Value, Viewport, analyzer, fields, frame_fields, frames, id, parse_id, projection, string,
    types,
};

fn compositor_block_row(
    frame: u64,
    block: &impasto::diagnostics::devtools_protocol::CompositorBlock,
    metadata: Option<&Value>,
) -> Row {
    let source = metadata.and_then(|entry| entry.get("source"));
    let component = block
        .component
        .as_deref()
        .or_else(|| source.and_then(|source| source["component"].as_str()));
    let location = block.source.clone().or_else(|| {
        let source = source?;
        Some(format!(
            "{}:{}:{}",
            source["path"].as_str()?,
            source["line"],
            source["column"]
        ))
    });
    Row {
        id: format!("block:{frame}"),
        name: block.reason.clone(),
        kind: "block".to_owned(),
        node_id: block.node.clone(),
        secondary_node_id: block.secondary_node.clone(),
        detail: component
            .into_iter()
            .chain(location.as_deref())
            .collect::<Vec<_>>()
            .join(" · "),
        ..Row::default()
    }
}

pub(super) fn json_fields(value: impl serde::Serialize) -> Vec<DetailField> {
    fields(&serde_json::to_value(value).unwrap_or_default())
}

pub(super) fn get_frame_detail(desktop: &Desktop, frame_id: String) -> Vec<DetailField> {
    frame_id
        .parse()
        .ok()
        .and_then(|id| {
            desktop
                .read()
                .data
                .frame(id)
                .map(|frame| json_fields(frame.as_ref()))
        })
        .unwrap_or_default()
}

pub(super) fn get_frame_summary(
    desktop: &Desktop,
    frame_id: String,
    hide_zero: bool,
) -> Option<FrameSummary> {
    let id = frame_id.parse().ok()?;
    let state = desktop.read();
    let budget = state.data.frame_budget();
    state
        .data
        .frame(id)
        .map(|frame| frame_fields::summarize(frame.as_ref(), budget, hide_zero))
}

pub(super) fn get_frame_group_fields(
    desktop: &Desktop,
    frame_id: String,
    group: u32,
    search: String,
    hide_zero: bool,
) -> Vec<DetailField> {
    let Some(id) = frame_id.parse().ok() else {
        return Vec::new();
    };
    desktop
        .read()
        .data
        .frame(id)
        .map(|frame| frame_fields::group_fields(frame.as_ref(), group, &search, hide_zero))
        .unwrap_or_default()
}

pub(super) fn get_frame_js_fields(desktop: &Desktop, frame_id: String) -> Vec<DetailField> {
    let Some(id) = frame_id.parse().ok() else {
        return Vec::new();
    };
    desktop
        .read()
        .data
        .frame(id)
        .map(|frame| frame_fields::js_fields(frame.as_ref()))
        .unwrap_or_default()
}

pub(super) fn frame_phase_table(desktop: &Desktop, frame: String) -> Vec<DetailField> {
    let Some(id) = frame.parse().ok() else {
        return Vec::new();
    };
    let state = desktop.read();
    let Some(frame) = state.data.frame(id) else {
        return Vec::new();
    };
    analyzer::gantt::bars_with_options(&frame, None, false)
        .into_iter()
        .map(|stage| DetailField {
            name: stage.label,
            value: format!("{:.3} ms", stage.duration),
            depth: 0,
        })
        .collect()
}

pub(super) fn frame_span_json(desktop: &Desktop, frame: String, span: String) -> Option<String> {
    let frame = frame.parse().ok()?;
    let state = desktop.read();
    let record = state.data.frame(frame)?;
    let stages = analyzer::gantt::bars(&record, state.data.spans.get(&frame));
    serde_json::to_string_pretty(&stages.iter().find(|stage| stage.id == span)?.fields).ok()
}

pub(super) fn frame_json(desktop: &Desktop, id: String) -> String {
    desktop
        .read()
        .data
        .frame(id.parse().unwrap_or_default())
        .and_then(|frame| serde_json::to_string_pretty(frame.as_ref()).ok())
        .unwrap_or_default()
}

pub(super) fn diff_frames(
    desktop: &Desktop,
    baseline: String,
    current: String,
) -> Vec<DetailField> {
    let state = desktop.read();
    let Some((a, b)) = baseline
        .parse()
        .ok()
        .zip(current.parse().ok())
        .and_then(|(a, b)| state.data.frame(a).zip(state.data.frame(b)))
    else {
        return Vec::new();
    };
    [
        ("UI ms", a.timing.ui_ms, b.timing.ui_ms),
        ("Script ms", a.timing.script_ms, b.timing.script_ms),
        (
            "Layout ms",
            a.layout.laywork_ms.max(a.timing.layout_ms),
            b.layout.laywork_ms.max(b.timing.layout_ms),
        ),
        ("Record ms", a.timing.record_ms, b.timing.record_ms),
        ("Queue ms", a.timing.queue_ms, b.timing.queue_ms),
        ("Raster ms", a.timing.raster_ms, b.timing.raster_ms),
        ("GPU ms", frames::gpu_duration(&a), frames::gpu_duration(&b)),
        ("E2E ms", a.timing.e2e_ms, b.timing.e2e_ms),
        (
            "Nodes created",
            f64::from(a.layout.nodes_created),
            f64::from(b.layout.nodes_created),
        ),
        (
            "Style resolves",
            f64::from(a.layout.style_resolves),
            f64::from(b.layout.style_resolves),
        ),
        (
            "Text shaped",
            f64::from(a.layout.text_shaped),
            f64::from(b.layout.text_shaped),
        ),
        (
            "Pictures rebuilt",
            a.scene.picture_rebuilt as f64,
            b.scene.picture_rebuilt as f64,
        ),
    ]
    .into_iter()
    .map(|(name, a, b)| DetailField {
        name: name.to_owned(),
        value: format!("{a:.2} → {b:.2} ({:+.2})", b - a),
        depth: 0,
    })
    .collect()
}

pub(super) fn step_problem_frame(
    desktop: &Desktop,
    frame_id: Option<String>,
    direction: f64,
    kind: String,
) -> Option<String> {
    let state = desktop.read();
    let entries = state.data.frames.entries();
    let current = frame_id.and_then(|id| id.parse::<u64>().ok());
    let budget = state.data.frame_budget();
    let matches = |frame: &&impasto::diagnostics::devtools_protocol::FrameRecord| {
        analyzer::gantt::matches_problem(frame, budget, &kind)
    };
    let frame = if direction.is_sign_negative() {
        entries
            .iter()
            .rev()
            .filter(|frame| current.is_none_or(|id| frame.id < id))
            .find(matches)
    } else {
        entries
            .iter()
            .filter(|frame| current.is_none_or(|id| frame.id > id))
            .find(matches)
    };
    frame.map(|frame| frame.id.to_string())
}

pub(super) fn frame_revision(desktop: &Desktop, frame_id: String) -> Option<String> {
    let id = frame_id.parse().ok()?;
    let state = desktop.read();
    let data = &state.data;
    let revision = data.frame_revision(id)?;
    let capture = data.capture["id"].as_u64().unwrap_or_default();
    let has_spans = data.spans.contains_key(&id);
    Some(format!(
        "{}:{id}:{revision}:{capture}:{has_spans}",
        state.generation
    ))
}

pub(super) fn frame_context(desktop: &Desktop, frame_id: String) -> Vec<Row> {
    let state = desktop.read();
    let Ok(frame) = frame_id.parse::<u64>() else {
        return Vec::new();
    };
    let Some(record) = state.data.frame(frame) else {
        return Vec::new();
    };
    let mut result = Vec::new();
    if let Some(block) = &record.timing.compositor_block {
        let metadata = block
            .node
            .as_deref()
            .and_then(|node| state.data.view.detail(node));
        result.push(compositor_block_row(frame, block, metadata.as_ref()));
    }
    for sample in state
        .data
        .stacks_by_frame
        .get(&frame)
        .into_iter()
        .flat_map(|entries| entries.iter().rev())
        .take(4)
    {
        let raw = string(&sample["value"], "stack");
        let stack = state
            .symbols
            .as_ref()
            .map_or_else(|| raw.to_owned(), |symbols| symbols.resolver().remap(raw));
        result.push(Row {
            id: id(&sample["seq"]),
            name: string(&sample["value"], "entry").to_owned(),
            detail: types::clip(&stack, 512),
            kind: "stack".to_owned(),
            ..Row::default()
        });
    }
    result
}

pub(super) fn frame_near_time(desktop: &Desktop, time: f64) -> Option<String> {
    desktop
        .read()
        .data
        .frames
        .near_time(time)
        .map(|frame| frame.id.to_string())
}

pub(super) fn locate_frame(desktop: &Desktop, id: String) -> Option<u32> {
    let id = id.parse().ok()?;
    let state = desktop.read();
    let index = state
        .data
        .frames
        .entries()
        .binary_search_by_key(&id, |frame| frame.id)
        .ok()?;
    u32::try_from(index).ok()
}

pub(super) fn frame_at(desktop: &Desktop, index: u32) -> Option<String> {
    desktop
        .read()
        .data
        .frames
        .entries()
        .get(index as usize)
        .map(|frame| frame.id.to_string())
}

pub(super) fn step_frame(
    desktop: &Desktop,
    frame_id: Option<String>,
    direction: f64,
) -> Option<String> {
    let store = desktop.read();
    let frames = store.data.frames.entries();
    let current = frame_id
        .and_then(|id| id.parse::<u64>().ok())
        .and_then(|id| frames.binary_search_by_key(&id, |frame| frame.id).ok());
    match (current, direction.is_sign_negative()) {
        (Some(index), true) => frames.get(index.saturating_sub(1)),
        (Some(index), false) => frames.get(index + 1).or_else(|| frames.back()),
        (None, _) => frames.back(),
    }
    .map(|frame| frame.id.to_string())
}

pub(super) fn worst_frame(desktop: &Desktop) -> Option<String> {
    desktop
        .read()
        .data
        .frames
        .entries()
        .iter()
        .max_by(|a, b| frames::stage_duration(a).total_cmp(&frames::stage_duration(b)))
        .map(|frame| frame.id.to_string())
}

pub(super) fn compare_frame_range(
    desktop: &Desktop,
    start: String,
    end: String,
) -> Result<FrameComparison, DesktopError> {
    let (a, b) = (parse_id(&start)?, parse_id(&end)?);
    let state = desktop.read();
    let all = state.data.frames.entries();
    let selected = || {
        all.iter()
            .filter(|frame| (a.min(b)..=a.max(b)).contains(&frame.id))
    };
    let selected_stats = frames::stats(selected(), state.data.frame_budget());
    let all_stats = frames::stats(all.iter(), state.data.frame_budget());
    let average = |sum: f64, count: u32| sum / f64::from(count.max(1));
    Ok(FrameComparison {
        selected_ui_ms: average(
            selected().map(|frame| frame.timing.ui_ms).sum(),
            selected_stats.count,
        ),
        selected_raster_ms: average(
            selected().map(|frame| frame.timing.raster_ms).sum(),
            selected_stats.count,
        ),
        all_ui_ms: average(
            all.iter().map(|frame| frame.timing.ui_ms).sum(),
            all_stats.count,
        ),
        all_raster_ms: average(
            all.iter().map(|frame| frame.timing.raster_ms).sum(),
            all_stats.count,
        ),
        selected: selected_stats,
        all: all_stats,
    })
}

pub(super) fn project_frame_gantt(
    desktop: &Desktop,
    frame_id: String,
    width: f64,
    height: f64,
    start: f64,
    end: f64,
) -> ProjectedCanvas {
    frame_id
        .parse()
        .ok()
        .map(|id| {
            projection::gantt(
                &desktop.read().data,
                id,
                Viewport {
                    width,
                    height,
                    start,
                    end,
                },
                None,
            )
            .0
        })
        .unwrap_or_default()
}

#[expect(
    clippy::too_many_arguments,
    reason = "the viewport projection export takes canvas coordinates and selected records"
)]
pub(super) fn hit_test_frame_gantt(
    desktop: &Desktop,
    frame_id: String,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    start: f64,
    end: f64,
) -> Option<Hit> {
    projection::gantt(
        &desktop.read().data,
        frame_id.parse().ok()?,
        Viewport {
            width,
            height,
            start,
            end,
        },
        Some((x, y)),
    )
    .1
}

#[cfg(test)]
mod compositor_block_tests {
    use super::compositor_block_row;
    use impasto::diagnostics::devtools_protocol::CompositorBlock;

    #[test]
    fn frames_keep_navigation_and_source_for_unmounted_or_node_less_blockers() {
        let frame_hook = compositor_block_row(
            17,
            &CompositorBlock {
                reason: "global_frame_hook".to_owned(),
                ..CompositorBlock::default()
            },
            None,
        );
        assert_eq!(frame_hook.id, "block:17");
        assert_eq!(frame_hook.kind, "block");
        assert!(frame_hook.node_id.is_none());

        let detached = compositor_block_row(
            18,
            &CompositorBlock {
                reason: "platform_view_present".to_owned(),
                node: Some("4294967299".to_owned()),
                secondary_node: Some("4294967300".to_owned()),
                component: Some("Preview".to_owned()),
                source: Some("Preview.tsx:9:2".to_owned()),
            },
            None,
        );
        assert_eq!(detached.node_id.as_deref(), Some("4294967299"));
        assert_eq!(detached.secondary_node_id.as_deref(), Some("4294967300"));
        assert_eq!(detached.detail, "Preview · Preview.tsx:9:2");
    }
}
