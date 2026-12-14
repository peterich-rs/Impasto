use std::io::Write;

use super::{
    Channel, Desktop, DesktopError, DetailField, ProjectedCanvas, Row, RowSlice, Value, Viewport,
    fields, id, json, matches, number, parse_id, projection, store, string, types,
};

fn log_rows<'a>(
    entries: impl ExactSizeIterator<Item = &'a Value>,
    search: &str,
    level: &str,
    source: &str,
    frame: &str,
    offset: u32,
    limit: u32,
) -> RowSlice {
    let log_row = |entry: &Value| Row {
        id: id(&entry["seq"]),
        name: types::clip(string(entry, "message"), 320),
        kind: string(entry, "level").to_owned(),
        detail: string(entry, "source").to_owned(),
        meta: id(&entry["frame"]),
        at_ms: number(entry, "at_ms"),
        ..Row::default()
    };
    if level.is_empty() && source.is_empty() && frame.is_empty() && search.is_empty() {
        return RowSlice {
            total: u32::try_from(entries.len()).unwrap_or(u32::MAX),
            rows: entries
                .skip(offset as usize)
                .take(limit.min(256) as usize)
                .map(log_row)
                .collect(),
        };
    }
    let search = search.to_lowercase();
    let entries = entries.filter(|entry| {
        (level.is_empty()
            || level
                .split(',')
                .any(|level| string(entry, "level").eq_ignore_ascii_case(level)))
            && (source.is_empty() || entry["source"] == source)
            && (frame.is_empty() || id(&entry["frame"]) == frame)
            && (matches(string(entry, "message"), &search)
                || matches(string(entry, "target"), &search)
                || matches(string(entry, "stack"), &search))
    });
    RowSlice::page(entries, offset, limit, log_row)
}

fn gc_fields(value: &Value) -> Vec<DetailField> {
    let mut result =
        fields(&json!({"freed_bytes": value["freed_bytes"], "duration_ms": value["duration_ms"]}));
    if let Some(before) = value["before"].as_object() {
        result.extend(before.iter().filter_map(|(name, value_before)| {
            let before = value_before.as_f64()?;
            let after = value["after"][name].as_f64()?;
            Some(DetailField {
                name: name.replace('_', " "),
                value: format!("{before:.0} → {after:.0} ({:+.0})", after - before),
                depth: 0,
            })
        }));
    }
    result
}

pub(super) async fn refresh_js_runtime(desktop: &Desktop) -> Result<(), DesktopError> {
    let generation = desktop.read().generation;
    let memory = desktop
        .client
        .rpc(generation, "js.memory_detail", Value::Null);
    let resources = desktop.client.rpc(generation, "js.resources", Value::Null);
    let (memory, resources) = futures_util::try_join!(memory, resources)?;
    let memory = memory.json(None)?;
    let resources = resources.json(None)?;
    desktop.update(generation, |state| {
        state.data.memory = memory;
        state.data.async_resources = resources;
        state.changed(Channel::Runtime);
        state.changed(Channel::Resources);
    })
}

pub(super) async fn run_js_gc(desktop: &Desktop) -> Result<Vec<DetailField>, DesktopError> {
    let (generation, payload) = desktop.rpc("js.run_gc", Value::Null).await?;
    let value = payload.json(None)?;
    let summary = gc_fields(&value);
    desktop.update(generation, |state| {
        state.data.memory = value["after"].clone();
        state.data.gc.push_back(value);
        store::trim(&mut state.data.gc, 16);
        state.changed(Channel::Runtime);
    })?;
    Ok(summary)
}

pub(super) fn query_gc_history(desktop: &Desktop) -> Vec<Row> {
    desktop
        .read()
        .data
        .gc
        .iter()
        .rev()
        .enumerate()
        .map(|(i, gc)| Row {
            id: i.to_string(),
            name: format!("Collected {} bytes", gc["freed_bytes"]),
            detail: format!("{:.2} ms", number(gc, "duration_ms")),
            ..Row::default()
        })
        .collect()
}

pub(super) fn gc_detail(desktop: &Desktop, index: u32) -> Vec<DetailField> {
    desktop
        .read()
        .data
        .gc
        .iter()
        .rev()
        .nth(index as usize)
        .map(gc_fields)
        .unwrap_or_default()
}

pub(super) async fn set_js_sampler(
    desktop: &Desktop,
    enabled: bool,
    interval_us: u32,
    max_depth: u32,
    max_samples: u32,
) -> Result<(), DesktopError> {
    let (generation, payload) = desktop
        .rpc(
            "js.set_sampler_config",
            json!({"enabled": enabled, "interval_us": interval_us,
        "max_depth": max_depth, "max_samples": max_samples}),
        )
        .await?;
    payload.json(None)?;
    desktop.update(generation, |state| {
        state.sampler_enabled = enabled;
        state.capture_sampler = false;
    })
}

pub(super) fn js_resource_detail(desktop: &Desktop) -> Vec<DetailField> {
    let state = desktop.read();
    let value = &state.data.async_resources;
    if value.is_null() {
        return Vec::new();
    }
    fields(
        &json!({"counts": value["counts"], "pending_promises": value["pending_promises"],
        "pending_modules": value["pending_modules"], "job_limit_hits": value["job_limit_hits"],
        "budget_overruns": value["budget_overruns"], "timers_truncated": value["timers_truncated"]}),
    )
}

pub(super) fn query_timers(desktop: &Desktop, offset: u32, limit: u32) -> RowSlice {
    let state = desktop.read();
    RowSlice::page(
        state.data.async_resources["active_timers"]
            .as_array()
            .into_iter()
            .flatten(),
        offset,
        limit,
        |timer| Row {
            id: id(&timer["id"]),
            name: format!("Timer {}", id(&timer["id"])),
            kind: string(timer, "kind").to_owned(),
            detail: format!(
                "{:.1} ms until due · {} interval",
                number(timer, "due_in_ms"),
                timer["interval_ms"]
            ),
            ..Row::default()
        },
    )
}

pub(super) fn heap_sample(desktop: &Desktop, time: Option<f64>) -> Vec<f64> {
    let state = desktop.read();
    if let Some(time) = time {
        let nearby = state
            .data
            .runtime
            .iter()
            .filter(|row| row["value"]["detail"].is_object())
            .min_by(|a, b| {
                (number(a, "at_ms") - time)
                    .abs()
                    .total_cmp(&(number(b, "at_ms") - time).abs())
            });
        return nearby.map_or_else(Vec::new, |row| {
            projection::heap_values(&row["value"]["detail"]).into()
        });
    }
    let detail = &state.data.memory;
    if detail.is_object() {
        return projection::heap_values(detail).into();
    }
    state
        .data
        .runtime
        .iter()
        .rev()
        .find_map(|row| row["value"].get("detail"))
        .map_or_else(Vec::new, |detail| projection::heap_values(detail).into())
}

#[expect(
    clippy::too_many_arguments,
    reason = "the viewport projection export takes canvas coordinates and selected records"
)]
pub(super) async fn project_flamegraph(
    desktop: &Desktop,
    width: f64,
    height: f64,
    frame_id: Option<String>,
    zoom: u32,
    search: String,
    start: f64,
    end: f64,
) -> Result<ProjectedCanvas, DesktopError> {
    let tree = desktop
        .build_profile(frame_id.as_deref().map(parse_id).transpose()?)
        .await?;
    Ok(projection::flamegraph(
        &tree,
        Viewport {
            width,
            height,
            start,
            end,
        },
        zoom,
        &search,
        None,
    )
    .0)
}

pub(super) async fn stage_console_export(
    desktop: &Desktop,
    format: String,
    errors: bool,
) -> Result<String, DesktopError> {
    let entries = {
        let state = desktop.read();
        if errors {
            state.data.errors.clone()
        } else {
            state.data.logs.clone()
        }
    };
    match format.as_str() {
        "json" => {
            desktop
                .stage(".json", move |file| {
                    serde_json::to_writer_pretty(file, &entries)?;
                    Ok(())
                })
                .await
        }
        "log" => {
            desktop
                .stage(".log", move |mut file| {
                    for entry in entries {
                        writeln!(
                            file,
                            "{:.3}ms [{}] {} {}",
                            number(&entry, "at_ms"),
                            string(&entry, "level"),
                            string(&entry, "source"),
                            string(&entry, "message")
                        )?;
                        if let Some(stack) = entry["stack"].as_str() {
                            writeln!(file, "{stack}")?;
                        }
                    }
                    Ok(())
                })
                .await
        }
        _ => Err(DesktopError::new("Invalid console export format")),
    }
}

pub(super) fn console_entry_json(desktop: &Desktop, key: String, error: bool) -> Option<String> {
    let state = desktop.read();
    let entries = if error {
        &state.data.errors
    } else {
        &state.data.logs
    };
    entries
        .iter()
        .find(|entry| id(&entry["seq"]) == key)
        .and_then(|entry| serde_json::to_string_pretty(entry).ok())
}

pub(super) fn load_preferences(desktop: &Desktop) -> Result<String, DesktopError> {
    let path = desktop
        .paths
        .data_dir()
        .map_err(DesktopError::new)?
        .join("workbench.json");
    match std::fs::read_to_string(path) {
        Ok(text) if text.len() <= 65_536 => Ok(text),
        Ok(_) => Err(DesktopError::new("Workbench preferences exceed 64 KiB")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok("{}".to_owned()),
        Err(error) => Err(error.into()),
    }
}

pub(super) fn save_preferences(desktop: &Desktop, text: String) -> Result<(), DesktopError> {
    if text.len() > 65_536 {
        return Err(DesktopError::new("Workbench preferences exceed 64 KiB"));
    }
    let directory = desktop.paths.data_dir().map_err(DesktopError::new)?;
    std::fs::create_dir_all(directory)?;
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    file.write_all(text.as_bytes())?;
    file.persist(directory.join("workbench.json"))
        .map_err(DesktopError::new)?;
    Ok(())
}

pub(super) fn query_logs_slice(
    desktop: &Desktop,
    level: String,
    source: String,
    search: String,
    frame: String,
    offset: u32,
    limit: u32,
) -> RowSlice {
    log_rows(
        desktop.read().data.logs.iter(),
        &search,
        &level,
        &source,
        &frame,
        offset,
        limit,
    )
}

pub(super) fn query_errors_slice(
    desktop: &Desktop,
    search: String,
    source: String,
    frame: String,
    offset: u32,
    limit: u32,
) -> RowSlice {
    log_rows(
        desktop.read().data.errors.iter(),
        &search,
        "",
        &source,
        &frame,
        offset,
        limit,
    )
}

pub(super) fn console_detail(
    desktop: &Desktop,
    key: String,
    error: bool,
    raw: bool,
) -> Vec<DetailField> {
    let state = desktop.read();
    let source = if error {
        &state.data.errors
    } else {
        &state.data.logs
    };
    let Some(value) = source.iter().find(|entry| id(&entry["seq"]) == key) else {
        return Vec::new();
    };
    let mut result = value.clone();
    if error
        && !raw
        && let Some(stack) = state.data.resolved_errors.get(&key)
    {
        result["stack"] = json!(stack);
    }
    fields(&result)
}

pub(super) fn console_stack(desktop: &Desktop, key: String, raw: bool) -> Option<String> {
    let state = desktop.read();
    if !raw && let Some(stack) = state.data.resolved_errors.get(&key) {
        return Some(types::clip(stack, 32_768));
    }
    state
        .data
        .errors
        .iter()
        .find(|entry| id(&entry["seq"]) == key)
        .and_then(|entry| entry["stack"].as_str())
        .map(|stack| types::clip(stack, 32_768))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_pages_report_the_total_even_for_count_only_and_out_of_bounds_reads() {
        let entries = (0..600)
            .map(|seq| json!({"seq": seq, "level": if seq % 2 == 0 { "INFO" } else { "WARN" }}))
            .collect::<std::collections::VecDeque<_>>();
        let query =
            |level, offset, limit| log_rows(entries.iter(), "", level, "", "", offset, limit);
        let count = query("", 0, 0);
        assert_eq!(count.total, 600);
        assert!(count.rows.is_empty());
        assert_eq!(query("", 0, 600).rows.len(), 256);
        let tail = query("", 599, 20);
        assert_eq!(tail.rows.len(), 1);
        assert_eq!(tail.rows[0].id, "599");
        let filtered = query("WARN", 299, 10);
        assert_eq!(filtered.total, 300);
        assert_eq!(filtered.rows[0].id, "599");
        assert!(query("WARN", 599, 20).rows.is_empty());
    }
}
