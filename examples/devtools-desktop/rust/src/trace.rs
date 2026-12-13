use std::io::Write;

use super::{
    Channel, Desktop, DesktopError, DetailField, Row, RowSlice, Value, actions, analyzer, fields,
    id, json, number, parse_id,
};

pub(super) async fn trace_start(
    desktop: &Desktop,
    detail: String,
    gpu: bool,
    js_sampling: bool,
) -> Result<String, DesktopError> {
    let (generation, payload) = desktop
        .rpc(
            "trace.start",
            json!({"detail": detail, "gpu": gpu, "js_sampling": js_sampling}),
        )
        .await?;
    let id = payload.json(None)?["id"]
        .as_u64()
        .ok_or_else(|| DesktopError::new("Invalid capture identity"))?;
    let start_sampler = desktop.update(generation, |state| {
        state.capture_id = Some(id);
        state.touch();
        js_sampling && !state.sampler_enabled
    })?;
    if start_sampler
        && desktop
            .client
            .rpc(
                generation,
                "js.set_sampler_config",
                json!({"enabled": true, "interval_us": 1000, "max_depth": 32, "max_samples": 160}),
            )
            .await
            .is_ok()
    {
        desktop.update(generation, |state| {
            state.capture_sampler = state.capture_id == Some(id);
        })?;
    }
    Ok(id.to_string())
}

pub(super) async fn trace_stop(desktop: &Desktop) -> Result<(), DesktopError> {
    let (generation, payload) = desktop.rpc("trace.stop", Value::Null).await?;
    let capture = payload.json(None)?;
    let stop_sampler = desktop.update(generation, |state| {
        state.capture_id = None;
        state.data.capture = capture;
        state.data.clear_spans();
        state.trace = None;
        state.changed(Channel::Frames);
        std::mem::take(&mut state.capture_sampler)
    })?;
    if stop_sampler {
        desktop
            .client
            .rpc(
                generation,
                "js.set_sampler_config",
                json!({"enabled": false}),
            )
            .await?
            .json(None)?;
    }
    Ok(())
}

pub(super) fn capture_summary(desktop: &Desktop, offset: u32, limit: u32) -> RowSlice {
    let state = desktop.read();
    let mut rows: Vec<_> = state.data.capture["frames"]
        .as_array()
        .into_iter()
        .flatten()
        .collect();
    rows.sort_by(|a, b| number(b, "e2e_ms").total_cmp(&number(a, "e2e_ms")));
    RowSlice::page(rows, offset, limit, |frame| Row {
        id: id(&frame["id"]),
        name: format!("Frame #{}", id(&frame["id"])),
        count: number(frame, "e2e_ms"),
        detail: format!("{:.2} ms", number(frame, "e2e_ms")),
        ..Row::default()
    })
}

pub(super) fn capture_detail(desktop: &Desktop) -> Vec<DetailField> {
    let state = desktop.read();
    let capture = &state.data.capture;
    if capture.is_null() {
        return Vec::new();
    }
    let mut metadata = capture.clone();
    if let Some(map) = metadata.as_object_mut() {
        map.remove("frames");
        let count = map
            .remove("frame_ids")
            .and_then(|frames| frames.as_array().map(Vec::len))
            .unwrap_or(0);
        map.insert("frames".to_owned(), json!(count));
    }
    fields(&metadata)
}

pub(super) fn capture_contains(desktop: &Desktop, frame_id: String) -> bool {
    let Ok(id) = frame_id.parse::<u64>() else {
        return false;
    };
    desktop.read().data.capture["frame_ids"]
        .as_array()
        .is_some_and(|frames| frames.iter().any(|frame| frame.as_u64() == Some(id)))
}

pub(super) async fn load_frame_spans(
    desktop: &Desktop,
    capture_id: String,
    frame_id: String,
) -> Result<(), DesktopError> {
    let frame = parse_id(&frame_id)?;
    if desktop.read().data.spans.contains_key(&frame) {
        let mut state = desktop
            .state
            .write()
            .unwrap_or_else(|error| error.into_inner());
        state.data.touch_spans(frame);
        return Ok(());
    }
    desktop
        .refresh(
            "trace.get_frame_spans",
            json!({"capture_id": parse_id(&capture_id)?, "frame_id": frame}),
            None,
            Channel::Frames,
            move |state, value| {
                state.data.insert_spans(frame, value);
            },
        )
        .await
}

pub(super) fn frame_span_capture(desktop: &Desktop, frame_id: String) -> Option<String> {
    let state = desktop.read();
    let spans = state.data.spans.get(&frame_id.parse().ok()?)?;
    analyzer::gantt::capture_has_spans(Some(spans))
        .then(|| spans["capture_id"].as_u64().map(|id| id.to_string()))
        .flatten()
}

pub(super) fn omitted_spans(desktop: &Desktop, frame_id: String) -> f64 {
    frame_id
        .parse::<u64>()
        .ok()
        .and_then(|id| {
            desktop
                .read()
                .data
                .spans
                .get(&id)
                .map(|capture| number(capture, "omitted_spans"))
        })
        .unwrap_or_default()
}

pub(super) async fn stage_pftrace_export(
    desktop: &Desktop,
    capture_id: String,
) -> Result<String, DesktopError> {
    let bytes = desktop.trace_bytes(parse_id(&capture_id)?).await?;
    desktop
        .stage(".pftrace", move |mut file| {
            file.write_all(&bytes)?;
            Ok(())
        })
        .await
}

pub(super) async fn open_in_perfetto(
    desktop: &Desktop,
    capture_id: String,
) -> Result<(), DesktopError> {
    let relative = desktop.stage_pftrace_export(capture_id).await?;
    let file = desktop
        .paths
        .cache_dir()
        .map_err(DesktopError::new)?
        .join(relative);
    desktop
        .io(move || {
            actions::reveal(&file)?;
            actions::open("https://ui.perfetto.dev/")
        })
        .await
}
