use super::{
    Arc, Artifact, ArtifactSummary, BinaryMsgType, Channel, ConnectionState, Desktop, DesktopError,
    Path, Row, Value, actions, archive, frames, json, store,
};

pub(super) async fn compare_recordings(
    desktop: &Desktop,
    baseline: String,
    candidate: String,
) -> Result<Vec<Row>, DesktopError> {
    let paths = desktop.paths.clone();
    desktop
        .io(move || {
            let read = |path: &str| -> Result<_, DesktopError> {
                let (_, artifact) =
                    impasto_file_system::consume_import(&paths, path, archive::read)?;
                if let Artifact::Session(data, _) = artifact {
                    Ok(data)
                } else {
                    Err(DesktopError::new("Select two DevTools session recordings"))
                }
            };
            let a = read(&baseline)?;
            let b = read(&candidate)?;
            let stats = |data: &store::Recording| {
                frames::stats(data.frames.entries().iter(), data.frame_budget())
            };
            let a_stats = stats(&a);
            let b_stats = stats(&b);
            let mut rows = Vec::new();
            let mut add = |title: &str, a: f64, b: f64, unit: &str| {
                rows.push(Row {
                    id: title.to_owned(),
                    name: title.to_owned(),
                    detail: format!("{a:.2}{unit} → {b:.2}{unit}  ({:+.2}{unit})", b - a),
                    ..Row::default()
                });
            };
            add(
                "Frames",
                f64::from(a_stats.count),
                f64::from(b_stats.count),
                "",
            );
            add(
                "Hitch rate",
                a_stats.hitch_ms_per_sec,
                b_stats.hitch_ms_per_sec,
                " ms/s",
            );
            add("Frame P95", a_stats.p95_ms, b_stats.p95_ms, " ms");
            add(
                "End-to-end P95",
                a_stats.p95_e2e_ms,
                b_stats.p95_e2e_ms,
                " ms",
            );
            add(
                "Dropped frames",
                f64::from(a_stats.dropped_frames),
                f64::from(b_stats.dropped_frames),
                "",
            );
            type FrameSample = fn(&impasto::diagnostics::devtools_protocol::FrameRecord) -> Option<f64>;
            let distributions: [(&str, FrameSample); 3] = [
                ("UI", |frame| Some(frame.timing.ui_ms)),
                ("Raster", |frame| Some(frame.timing.raster_ms)),
                ("GPU", |frame| frame.gpu.frame_span_us.map(|us| us / 1000.)),
            ];
            for (name, sample) in distributions {
                let mut left: Vec<_> = a.frames.entries().iter().filter_map(sample).collect();
                let mut right: Vec<_> = b.frames.entries().iter().filter_map(sample).collect();
                left.sort_by(f64::total_cmp);
                right.sort_by(f64::total_cmp);
                if left.is_empty() || right.is_empty() {
                    continue;
                }
                for (p, label) in [(50, "P50"), (95, "P95"), (100, "Max")] {
                    let quantile = |series: &[f64]| series[(series.len() * p).div_ceil(100) - 1];
                    add(
                        &format!("{name} {label}"),
                        quantile(&left),
                        quantile(&right),
                        " ms",
                    );
                }
            }
            Ok(rows)
        })
        .await
}

pub(super) async fn import_artifact(
    desktop: &Desktop,
    relative_path: String,
) -> Result<ArtifactSummary, DesktopError> {
    let paths = desktop.paths.clone();
    let generation = desktop.read().generation;
    let (summary, artifact) = desktop
        .io(move || impasto_file_system::consume_import(&paths, &relative_path, archive::read))
        .await?;
    match artifact {
        Artifact::Session(data, trace) => desktop.client.offline(*data, trace).await?,
        Artifact::Bundle(bundle) => desktop.update(generation, |state| {
            state.data.bundle = Some(bundle);
            state.changed(Channel::Resources);
        })?,
        Artifact::Symbols(symbols) => {
            desktop.update(generation, |state| state.install_symbols(Arc::new(symbols)))?
        }
        Artifact::Trace(trace) => desktop.update(generation, |state| {
            state.imported_trace = Some(trace.into());
            state.touch();
        })?,
    }
    Ok(summary)
}

pub(super) async fn stage_session_export(
    desktop: &Desktop,
    format: Option<String>,
) -> Result<String, DesktopError> {
    let format = format.unwrap_or_else(|| "zip".to_owned());
    if !matches!(format.as_str(), "zip" | "gzip") {
        return Err(DesktopError::new("Invalid archive format"));
    }
    let state = Arc::clone(&desktop.state);
    let (mut data, mut trace, symbols, generation, live) = desktop
        .io(move || {
            let state = state.read().unwrap_or_else(|error| error.into_inner());
            let trace = state
                .trace
                .as_ref()
                .filter(|(id, _)| state.data.capture["id"].as_u64() == Some(*id));
            Ok((
                state.data.clone(),
                trace.map(|(_, trace)| Arc::clone(trace)),
                state.symbols.clone(),
                state.generation,
                state.state == ConnectionState::Connected,
            ))
        })
        .await?;
    if let Some(capture) = data.capture["id"].as_u64().filter(|_| live) {
        if format == "zip"
            && trace.is_none()
            && let Ok(payload) = desktop
                .client
                .rpc(
                    generation,
                    "trace.export_pftrace",
                    json!({"capture_id": capture}),
                )
                .await
            && let Ok(bytes) = payload.binary(BinaryMsgType::TraceExport)
        {
            trace = Some(bytes.into());
        }
        use futures_util::StreamExt as _;
        let pending: Vec<_> = data.capture["frame_ids"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_u64)
            .rev()
            .filter(|id| !data.spans.contains_key(id))
            .take(96usize.saturating_sub(data.spans.len()))
            .collect();
        let results = futures_util::stream::iter(pending)
            .map(|frame_id| async move {
                let payload = desktop
                    .client
                    .rpc(
                        generation,
                        "trace.get_frame_spans",
                        json!({"capture_id": capture, "frame_id": frame_id}),
                    )
                    .await
                    .ok()?;
                Some((frame_id, payload.json(None).ok()?))
            })
            .buffer_unordered(8);
        futures_util::pin_mut!(results);
        while let Some(result) = results.next().await {
            if let Some((id, spans)) = result {
                data.spans.insert(id, spans);
            }
        }
    }
    if !data.capture.is_null() {
        data.capture["exported_frame_spans"] = json!(data.spans.len());
        data.capture["archive_has_pftrace"] = json!(format == "zip" && trace.is_some());
    }
    let suffix = if format == "zip" {
        ".impasto-devtools.zip"
    } else {
        ".impasto-session"
    };
    desktop
        .stage(suffix, move |file| {
            if let Some(symbols) = symbols {
                let resolver = symbols.resolver();
                for sample in &mut data.stacks {
                    if let Some(raw) = sample["value"]["stack"].as_str().map(str::to_owned) {
                        Arc::make_mut(sample)["value"]["stack"] = json!(resolver.remap(&raw));
                    }
                }
            }
            archive::write_session(file, &data, trace.as_deref(), &format)
        })
        .await
}

pub(super) async fn remove_staged(desktop: &Desktop, relative: String) -> Result<(), DesktopError> {
    let base = desktop
        .paths
        .cache_dir()
        .map_err(DesktopError::new)?
        .to_owned();
    let staging = Arc::clone(&desktop.staging);
    desktop
        .io(move || {
            let path = base.join(relative);
            if path.parent() != Some(staging.path()) {
                return Err(DesktopError::new("Invalid staged artifact path"));
            }
            std::fs::remove_file(path)?;
            Ok(())
        })
        .await
}

pub(super) async fn open_source_in_editor(
    desktop: &Desktop,
    path: String,
    line: u32,
    column: u32,
    editor: String,
) -> Result<(), DesktopError> {
    let roots: Vec<_> = {
        let state = desktop.read();
        [&state.project_root, &state.framework_root]
            .into_iter()
            .filter_map(Clone::clone)
            .collect()
    };
    desktop
        .io(move || {
            let uri = actions::source_url(Path::new(&path), &roots, line, column, &editor)?;
            actions::open(uri.as_str())
        })
        .await
}
