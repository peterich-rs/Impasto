use super::{
    Arc, BinaryMsgType, Body, BodySummary, ChannelUpdate, ConnectionState, Desktop, DesktopError,
    DetailField, Hit, NetworkSlice, ProjectedCanvas, Row, RowSlice, Side, Value, actions, fields,
    id, json, network, parse_id, projection, store, string, types,
};

fn parse_side(side: &str) -> Result<Side, DesktopError> {
    Side::parse(side).ok_or_else(|| DesktopError::new("Invalid request body side"))
}

pub(super) fn query_network_slice(
    desktop: &Desktop,
    query: String,
    kind: String,
    status: String,
    sort: String,
    offset: u32,
    limit: u32,
) -> NetworkSlice {
    let state = desktop.read();
    network::slice(
        state.data.network.values(),
        network::Filter {
            query: &query,
            kind: &kind,
            status: &status,
            sort: &sort,
        },
        offset,
        limit,
        state.now_ms(),
    )
}

pub(super) fn get_network_detail(
    desktop: &Desktop,
    token: String,
    section: String,
) -> Vec<DetailField> {
    let state = desktop.read();
    let Some(record) = token
        .parse::<u64>()
        .ok()
        .and_then(|id| state.data.network.get(&id))
    else {
        return Vec::new();
    };
    match section.as_str() {
        "connection" => fields(&record["connection"]),
        "request_headers" | "response_headers" => record[&section]
            .as_array()
            .into_iter()
            .flatten()
            .take(256)
            .map(|header| DetailField {
                name: header[0].as_str().unwrap_or_default().to_owned(),
                value: types::clip(header[1].as_str().unwrap_or_default(), 1024),
                depth: 0,
            })
            .collect(),
        "ws" => fields(
            &json!({"sent": record["ws_sent"], "received": record["ws_received"],
            "bytes_sent": record["ws_bytes_sent"], "bytes_received": record["ws_bytes_received"]}),
        ),
        _ => fields(
            &json!({"url": record["url"], "final_url": record["final_url"], "method": record["method"],
            "status": record["status"], "state": record["state"], "initiator": record["initiator"],
            "kind": record["kind"], "error": record["error"]}),
        ),
    }
}

pub(super) fn query_redirects(
    desktop: &Desktop,
    token: String,
    offset: u32,
    limit: u32,
) -> RowSlice {
    let state = desktop.read();
    let record = token
        .parse::<u64>()
        .ok()
        .and_then(|id| state.data.network.get(&id));
    let hops = record.and_then(|record| record["redirects"].as_array());
    RowSlice::page(
        hops.into_iter().flatten().enumerate(),
        offset,
        limit,
        |(ordinal, hop)| Row {
            id: ordinal.to_string(),
            name: string(hop, "url").to_owned(),
            kind: id(&hop["status"]),
            detail: string(hop, "location").to_owned(),
            ..Row::default()
        },
    )
}

pub(super) fn project_network_waterfall(
    desktop: &Desktop,
    token: String,
    hop: Option<u32>,
    width: f64,
    height: f64,
) -> ProjectedCanvas {
    let state = desktop.read();
    let Some(record) = token
        .parse::<u64>()
        .ok()
        .and_then(|id| state.data.network.get(&id))
    else {
        return ProjectedCanvas::default();
    };
    let record = hop
        .and_then(|hop| record["redirects"].get(hop as usize))
        .unwrap_or(record);
    projection::waterfall(&record["timing"], width, height)
}

pub(super) fn hit_test_network_waterfall(
    desktop: &Desktop,
    token: String,
    hop: Option<u32>,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
) -> Option<Hit> {
    let state = desktop.read();
    let record = token
        .parse::<u64>()
        .ok()
        .and_then(|id| state.data.network.get(&id))?;
    let record = hop
        .and_then(|hop| record["redirects"].get(hop as usize))
        .unwrap_or(record);
    projection::waterfall_with_hit(&record["timing"], width, height, Some((x, y))).1
}

pub(super) async fn fetch_network_body(
    desktop: &Desktop,
    token: String,
    side: String,
) -> Result<BodySummary, DesktopError> {
    let token = parse_id(&token)?;
    let side = parse_side(&side)?;
    let (generation, live, cached, metadata) = {
        let mut state = desktop
            .state
            .write()
            .unwrap_or_else(|error| error.into_inner());
        let cached = state.bodies.touch((token, side));
        let empty = Value::Null;
        let record = state.data.network.get(&token).unwrap_or(&empty);
        let (preview, truncated, evicted) = match side {
            Side::Request => (
                network::preview(&record["request_body_preview"]),
                record["request_body_truncated"] == true,
                record["request_body_evicted"] == true,
            ),
            Side::Response => (
                network::preview(&record["response_preview"]),
                record["response_body_truncated"] == true,
                record["response_body_evicted"] == true,
            ),
            Side::Socket(seq) => (
                state
                    .data
                    .ws
                    .get(&token)
                    .into_iter()
                    .flatten()
                    .find(|entry| entry["seq"].as_u64() == Some(seq))
                    .map(|frame| network::preview(&frame["preview"]))
                    .unwrap_or_default(),
                false,
                false,
            ),
        };
        (
            state.generation,
            state.state == ConnectionState::Connected,
            cached,
            (
                network::content_type(record, side),
                preview,
                truncated,
                evicted,
            ),
        )
    };
    let body = if let Some(body) = cached.filter(|body| !live || !body.preview_only) {
        body
    } else {
        let (mime, preview, truncated, evicted) = metadata;
        let params = match side {
            Side::Request => json!({"token": token, "side": "request"}),
            Side::Response => json!({"token": token, "side": "response"}),
            Side::Socket(seq) => json!({"token": token, "frame_seq": seq}),
        };
        let response = if live {
            match desktop.client.rpc(generation, "net.get_body", params).await {
                Ok(payload) => Some(payload.binary(BinaryMsgType::NetBody)?),
                Err(error) if preview.is_empty() && !evicted => return Err(error),
                Err(_) => None,
            }
        } else {
            None
        };
        let limited = response.is_none();
        let bytes = response.unwrap_or(preview);
        if bytes.is_empty() && limited {
            return Ok(BodySummary {
                mode: "text".to_owned(),
                bytes: 0.,
                truncated,
                evicted,
                available: false,
                image_source: None,
                image_width: None,
                image_height: None,
            });
        }
        let body = desktop
            .io(move || {
                Ok(Arc::new(Body::new(
                    bytes,
                    mime,
                    truncated || limited,
                    evicted,
                    limited,
                )))
            })
            .await?;
        desktop.update(generation, |state| {
            state.bodies.insert((token, side), Arc::clone(&body))
        })?;
        body
    };
    let mut summary = body.summary();
    if body.image_extension().is_some() {
        if let Ok((frame, (width, height))) = desktop.io(move || body.decode_image()).await {
            if desktop.read().generation != generation {
                return Err(DesktopError::disconnected());
            }
            let texture = desktop.textures.allocate().map_err(DesktopError::new)?;
            texture.publish_rgba(frame).map_err(DesktopError::new)?;
            summary.image_source = Some(texture.name().to_owned());
            summary.image_width = Some(width);
            summary.image_height = Some(height);
            let mut previews = desktop
                .previews
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            previews.push_back(texture);
            if previews.len() > 8 {
                previews.pop_front();
            }
        } else {
            summary.mode = "hex".to_owned();
        }
    }
    Ok(summary)
}

pub(super) fn release_body_image(desktop: &Desktop, source: String) {
    let mut previews = desktop
        .previews
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    if let Some(index) = previews.iter().position(|image| image.name() == source) {
        previews.remove(index);
    }
}

pub(super) fn query_body_rows(
    desktop: &Desktop,
    token: String,
    side: String,
    hex: bool,
    offset: u32,
    limit: u32,
) -> Result<RowSlice, DesktopError> {
    let key = (parse_id(&token)?, parse_side(&side)?);
    Ok(desktop
        .read()
        .bodies
        .get(key)
        .map_or_else(RowSlice::default, |body| body.rows(hex, offset, limit)))
}

pub(super) async fn copy_json_node(
    desktop: &Desktop,
    token: String,
    side: String,
    index: u32,
    path: bool,
) -> Result<String, DesktopError> {
    let key = (parse_id(&token)?, parse_side(&side)?);
    let body = desktop
        .read()
        .bodies
        .get(key)
        .cloned()
        .ok_or_else(|| DesktopError::new("Load a body before copying it"))?;
    desktop
        .io(move || {
            body.json
                .as_ref()
                .and_then(|json| json.copy(index as usize, &body.bytes, path))
                .ok_or_else(|| DesktopError::new("JSON node no longer available"))
        })
        .await
}

pub(super) fn read_body_chunk(
    desktop: &Desktop,
    token: String,
    side: String,
    offset: u32,
    limit: u32,
    hex: bool,
) -> Result<String, DesktopError> {
    let key = (parse_id(&token)?, parse_side(&side)?);
    Ok(desktop
        .read()
        .bodies
        .get(key)
        .map(|body| body.chunk(offset, limit, hex))
        .unwrap_or_default())
}

pub(super) async fn copy_body_text(
    desktop: &Desktop,
    token: String,
    side: String,
) -> Result<String, DesktopError> {
    let key = (parse_id(&token)?, parse_side(&side)?);
    let body = desktop
        .read()
        .bodies
        .get(key)
        .cloned()
        .ok_or_else(|| DesktopError::new("Load a body before copying it"))?;
    desktop
        .io(move || Ok(String::from_utf8_lossy(&body.bytes).into_owned()))
        .await
}

#[expect(
    clippy::too_many_arguments,
    reason = "the exported query passes the body identity, search and page bounds"
)]
pub(super) fn query_json_rows(
    desktop: &Desktop,
    token: String,
    side: String,
    expanded: Vec<u32>,
    all: bool,
    search: String,
    offset: u32,
    limit: u32,
) -> Result<RowSlice, DesktopError> {
    let key = (parse_id(&token)?, parse_side(&side)?);
    let body = desktop.read().bodies.get(key).cloned();
    Ok(body.as_ref().and_then(|body| body.json.as_ref()).map_or(
        RowSlice {
            total: 0,
            rows: Vec::new(),
        },
        |index| index.slice(expanded, all, &search, offset, limit),
    ))
}

pub(super) async fn refresh_ws_frames(
    desktop: &Desktop,
    token: String,
) -> Result<(), DesktopError> {
    let token = parse_id(&token)?;
    let since = desktop
        .read()
        .data
        .ws
        .get(&token)
        .and_then(|frames| frames.back())
        .and_then(|frame| frame["seq"].as_u64());
    let (generation, payload) = desktop
        .rpc("net.get_ws_frames", json!({"token": token, "since": since}))
        .await?;
    let update: ChannelUpdate<Value> = serde_json::from_value(payload.json(None)?)?;
    desktop.update(generation, |state| {
        let frames = state.data.ws.entry(token).or_default();
        if update.reset {
            frames.clear();
        }
        let previous = frames
            .back()
            .and_then(|entry| entry["seq"].as_u64())
            .unwrap_or(0);
        frames.extend(
            update
                .entries
                .into_iter()
                .filter(|entry| entry["seq"].as_u64().is_some_and(|seq| seq > previous)),
        );
        store::trim(frames, 2000);
        store::trim_map(&mut state.data.ws, 32);
        state.touch();
    })
}

pub(super) fn query_ws_frames(
    desktop: &Desktop,
    token: String,
    direction: String,
    search: String,
    offset: u32,
    limit: u32,
) -> Result<RowSlice, DesktopError> {
    let token = parse_id(&token)?;
    Ok(network::ws_rows(
        desktop.read().data.ws.get(&token).into_iter().flatten(),
        &direction,
        &search,
        offset,
        limit,
    ))
}

pub(super) fn format_fetch(desktop: &Desktop, token: String) -> Result<String, DesktopError> {
    let token = parse_id(&token)?;
    let state = desktop.read();
    let record = state
        .data
        .network
        .get(&token)
        .ok_or_else(|| DesktopError::new("Request unavailable"))?;
    let mut options = json!({"method": record["method"], "headers": record["request_headers"]});
    if let Some(body) = state
        .bodies
        .get((token, Side::Request))
        .filter(|body| !body.truncated && !body.preview_only)
        && let Ok(text) = std::str::from_utf8(&body.bytes)
        && !text.is_empty()
    {
        options["body"] = json!(text);
    }
    Ok(format!(
        "fetch({}, {})",
        record["url"],
        serde_json::to_string_pretty(&options)?
    ))
}

pub(super) async fn stage_har_export(
    desktop: &Desktop,
    origin: f64,
) -> Result<String, DesktopError> {
    let (data, origin) = {
        let state = desktop.read();
        (state.data.network.clone(), origin - state.now_ms())
    };
    desktop.stage(".har", move |file| {
        let entries: Vec<_> = data.values().filter(|record| record["kind"] != "socket")
            .map(|record| network::har_entry(record, origin)).collect();
        serde_json::to_writer_pretty(file, &json!({"log": {
            "version": "1.2", "creator": {"name": "Impasto DevTools", "version": env!("CARGO_PKG_VERSION")},
            "pages": [], "entries": entries,
            "comment": "Requests without recorded wall-clock timestamps use an export-time anchor."
        }}))?;
        Ok(())
    }).await
}

pub(super) fn format_curl(desktop: &Desktop, token: String) -> Result<String, DesktopError> {
    let state = desktop.read();
    let record = state
        .data
        .network
        .get(&parse_id(&token)?)
        .ok_or_else(|| DesktopError::new("Request is outside the retained window"))?;
    Ok(actions::format_curl(record))
}
