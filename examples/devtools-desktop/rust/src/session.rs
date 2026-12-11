use super::{
    CancelToken, ConnectionState, Desktop, DesktopError, ProjectedCanvas, TargetSummary,
    TickSummary, TypedSink, client, discovery, json, projection, store,
};

fn cli_arg(flag: &str) -> Option<String> {
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == flag {
            return args.next();
        }
    }
    None
}

pub(super) fn preferred_appearance() -> String {
    match std::env::var("IMPASTO_DEVTOOLS_APPEARANCE").as_deref() {
        Ok("light") => "light",
        Ok("dark") => "dark",
        _ => "system",
    }
    .to_owned()
}

pub(super) fn preferred_target() -> Option<String> {
    cli_arg("--attach")
}

pub(super) async fn discover(desktop: &Desktop) -> Result<Vec<TargetSummary>, DesktopError> {
    desktop
        .io(|| {
            Ok(discovery::targets()
                .iter()
                .map(discovery::Target::summary)
                .take(128)
                .collect())
        })
        .await
}

pub(super) async fn watch_ticks(
    desktop: &Desktop,
    sink: TypedSink<TickSummary>,
    cancel: CancelToken,
) -> Result<(), DesktopError> {
    desktop.client.watch(sink, cancel.clone())?;
    cancel.cancelled().await;
    Ok(())
}

pub(super) fn clear_session(desktop: &Desktop, scope: String) -> Result<(), DesktopError> {
    if desktop.read().state == ConnectionState::Offline {
        return Err(DesktopError::new("This recording is read-only"));
    }
    if !matches!(
        scope.as_str(),
        "all" | "frames" | "network" | "logs" | "repaints"
    ) {
        return Err(DesktopError::new("Invalid clear scope"));
    }
    desktop.client.clear(scope)
}

pub(super) async fn set_active_channels(
    desktop: &Desktop,
    channels: Vec<String>,
) -> Result<(), DesktopError> {
    let mut active = client::DEFAULT_CHANNELS.to_vec();
    for name in channels {
        let channel = store::CHANNELS
            .iter()
            .find(|(_, label)| *label == name)
            .map(|(channel, _)| *channel)
            .ok_or_else(|| DesktopError::new("Unknown telemetry channel"))?;
        if !active.contains(&channel) {
            active.push(channel);
        }
    }
    desktop.client.channels(active).await
}

pub(super) async fn set_profile(
    desktop: &Desktop,
    profile: String,
    repaint_tracking: Option<bool>,
) -> Result<(), DesktopError> {
    let mut params = json!({"profile": profile});
    if let Some(repaint_tracking) = repaint_tracking {
        params["repaint_tracking"] = json!(repaint_tracking);
    }
    let (generation, payload) = desktop.rpc("telemetry.set_profile", params).await?;
    payload.json(None)?;
    desktop.update(generation, |state| {
        state.profile = profile;
        state.touch();
    })
}

#[expect(
    clippy::too_many_arguments,
    reason = "the viewport projection export takes canvas coordinates and selected records"
)]
pub(super) fn project_frame_strip(
    desktop: &Desktop,
    width: f64,
    height: f64,
    start_index: u32,
    visible_count: u32,
    selected: Option<String>,
    range_start: Option<String>,
    range_end: Option<String>,
    problem: Option<String>,
) -> ProjectedCanvas {
    projection::frame_strip(
        &desktop.read().data,
        width,
        height,
        start_index,
        visible_count,
        selected.and_then(|id| id.parse().ok()),
        range_start
            .and_then(|id| id.parse().ok())
            .zip(range_end.and_then(|id| id.parse().ok())),
        problem.as_deref(),
    )
}
