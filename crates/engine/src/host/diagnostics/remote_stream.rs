use std::sync::{Arc, Mutex};

use crate::diagnostics::devtools_protocol::{Channel, ChannelCursors, ChannelUpdate, FrameRecord};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::store::{
    DiagError, LogEntry, NetEntry, NetState, RepaintUpdate, Ring, RuntimeUpdate, SeqField,
};
use super::{DiagnosticsStore, remote_frame, remote_views};

#[derive(Deserialize)]
pub(super) struct Subscribe {
    channels: Vec<Channel>,
    #[serde(default)]
    cursors: ChannelCursors,
}

pub(super) struct Subscription {
    hub: Arc<DiagnosticsStore>,
    repaint_requested: bool,
    repaint_active: bool,
    channels: Vec<Channel>,
    cursors: ChannelCursors,
    revision: Option<u64>,
}

#[derive(Serialize)]
struct StreamBatchNotification<'a> {
    jsonrpc: &'static str,
    method: &'static str,
    params: BatchParams<'a>,
}

#[derive(Default, Serialize)]
struct BatchParams<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    frames: Option<FramesBatch>,
    #[serde(skip_serializing_if = "Option::is_none")]
    network: Option<ChannelUpdate<NetEntryView<'a>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    logs: Option<ChannelUpdate<LogEntryView<'a>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    errors: Option<ChannelUpdate<ErrorEntryView<'a>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    repaints: Option<ChannelUpdate<RepaintUpdateView<'a>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    runtime: Option<ChannelUpdate<RuntimeUpdateView<'a>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    resources: Option<ChannelUpdate<RuntimeUpdateView<'a>>>,
}

impl BatchParams<'_> {
    fn is_empty(&self) -> bool {
        self.frames.is_none()
            && self.network.is_none()
            && self.logs.is_none()
            && self.errors.is_none()
            && self.repaints.is_none()
            && self.runtime.is_none()
            && self.resources.is_none()
    }
}

#[derive(Serialize)]
struct FramesBatch {
    revision: u64,
    reset: bool,
    entries: Vec<FrameRecord>,
    sampled_at_ms: f64,
}

#[derive(Serialize)]
struct NetEntryView<'a> {
    seq: u64,
    at_ms: f64,
    wall_time_ms: Option<f64>,
    kind: &'static str,
    token: u64,
    method: &'a str,
    url: &'a str,
    revision: u64,
    initiator: &'a str,
    state: NetState,
    final_url: Option<&'a str>,
    redirected: bool,
    head_elapsed_ms: Option<f64>,
    timing: Option<&'a embedder::plugin::network::NetworkTiming>,
    connection: Option<&'a embedder::plugin::network::ConnectionMeta>,
    redirects: &'a [embedder::plugin::network::RedirectHop],
    request_body_preview: Option<&'a [u8]>,
    response_preview: Option<&'a [u8]>,
    request_body_truncated: bool,
    request_body_evicted: bool,
    response_body_truncated: bool,
    response_body_evicted: bool,
    ws_sent: u64,
    ws_received: u64,
    ws_bytes_sent: u64,
    ws_bytes_received: u64,
    request_headers: &'a [(String, String)],
    response_headers: &'a [(String, String)],
    status: Option<u16>,
    response_bytes: Option<usize>,
    error: Option<&'a str>,
    done_ms: Option<f64>,
}

impl<'a> NetEntryView<'a> {
    fn from_entry(entry: &'a NetEntry) -> Self {
        Self {
            seq: entry.seq,
            at_ms: entry.at_ms,
            wall_time_ms: entry.wall_time_ms,
            kind: entry.kind.name(),
            token: entry.token,
            method: &entry.method,
            url: &entry.url,
            revision: entry.changed_at,
            initiator: &entry.initiator,
            state: entry.state,
            final_url: entry.final_url.as_deref(),
            redirected: entry.redirected,
            head_elapsed_ms: entry.head_elapsed_ms,
            timing: entry.timing.as_ref(),
            connection: entry.connection.as_ref(),
            redirects: &entry.redirects,
            request_body_preview: entry.request_body.as_deref(),
            response_preview: entry.response_preview.as_deref(),
            request_body_truncated: entry.request_body_truncated,
            request_body_evicted: entry.request_body_evicted,
            response_body_truncated: entry.response_body_truncated,
            response_body_evicted: entry.response_body_evicted,
            ws_sent: entry.ws_sent,
            ws_received: entry.ws_received,
            ws_bytes_sent: entry.ws_bytes_sent,
            ws_bytes_received: entry.ws_bytes_received,
            request_headers: &entry.request_headers,
            response_headers: &entry.response_headers,
            status: entry.status,
            response_bytes: entry.response_bytes,
            error: entry.error.as_deref(),
            done_ms: entry.done_ms,
        }
    }
}

#[derive(Serialize)]
struct LogEntryView<'a> {
    seq: u64,
    at_ms: f64,
    level: &'static str,
    source: &'static str,
    target: &'static str,
    message: &'a str,
    fields: &'a [(&'static str, String)],
    frame: Option<u64>,
}

impl<'a> LogEntryView<'a> {
    fn from_entry(entry: &'a LogEntry) -> Self {
        Self {
            seq: entry.seq,
            at_ms: entry.at_ms,
            level: entry.level.as_str(),
            source: entry.source.name(),
            target: entry.target,
            message: &entry.message,
            fields: &entry.fields,
            frame: entry.frame,
        }
    }
}

#[derive(Serialize)]
struct ErrorEntryView<'a> {
    seq: u64,
    at_ms: f64,
    source: &'static str,
    message: &'a str,
    stack: Option<&'a str>,
    frame: Option<u64>,
}

impl<'a> ErrorEntryView<'a> {
    fn from_entry(entry: &'a DiagError) -> Self {
        Self {
            seq: entry.seq,
            at_ms: entry.at_ms,
            source: entry.source,
            message: &entry.message,
            stack: entry.stack.as_deref(),
            frame: entry.frame,
        }
    }
}

#[derive(Serialize)]
struct RepaintUpdateView<'a> {
    seq: u64,
    repaints: Option<remote_views::RepaintBatchView<'a>>,
    #[serde(rename = "view.picked")]
    picked: Option<remote_views::PickedView>,
}

impl<'a> RepaintUpdateView<'a> {
    fn from_entry(entry: &'a RepaintUpdate) -> Self {
        Self {
            seq: entry.seq,
            repaints: entry.batch.as_deref().map(remote_views::repaints_view),
            picked: entry.picked.as_ref().map(remote_views::picked_view),
        }
    }
}

#[derive(Serialize)]
struct RuntimeUpdateView<'a> {
    seq: u64,
    at_ms: f64,
    value: &'a Value,
}

impl<'a> RuntimeUpdateView<'a> {
    fn from_entry(entry: &'a RuntimeUpdate) -> Self {
        Self {
            seq: entry.seq,
            at_ms: entry.at_ms,
            value: entry.observation.as_ref(),
        }
    }
}

#[derive(Default)]
struct RawBatch {
    frames: Option<FramesBatch>,
    network: Option<ChannelUpdate<NetEntry>>,
    logs: Option<ChannelUpdate<LogEntry>>,
    errors: Option<ChannelUpdate<DiagError>>,
    repaints: Option<ChannelUpdate<RepaintUpdate>>,
    runtime: Option<ChannelUpdate<RuntimeUpdate>>,
    resources: Option<ChannelUpdate<RuntimeUpdate>>,
}

impl RawBatch {
    fn as_params(&self) -> BatchParams<'_> {
        BatchParams {
            frames: self.frames.as_ref().map(|f| FramesBatch {
                revision: f.revision,
                reset: f.reset,
                entries: f.entries.clone(),
                sampled_at_ms: f.sampled_at_ms,
            }),
            network: self.network.as_ref().map(|u| ChannelUpdate {
                revision: u.revision,
                reset: u.reset,
                entries: u.entries.iter().map(NetEntryView::from_entry).collect(),
            }),
            logs: self.logs.as_ref().map(|u| ChannelUpdate {
                revision: u.revision,
                reset: u.reset,
                entries: u.entries.iter().map(LogEntryView::from_entry).collect(),
            }),
            errors: self.errors.as_ref().map(|u| ChannelUpdate {
                revision: u.revision,
                reset: u.reset,
                entries: u.entries.iter().map(ErrorEntryView::from_entry).collect(),
            }),
            repaints: self.repaints.as_ref().map(|u| ChannelUpdate {
                revision: u.revision,
                reset: u.reset,
                entries: u
                    .entries
                    .iter()
                    .map(RepaintUpdateView::from_entry)
                    .collect(),
            }),
            runtime: self.runtime.as_ref().map(|u| ChannelUpdate {
                revision: u.revision,
                reset: u.reset,
                entries: u
                    .entries
                    .iter()
                    .map(RuntimeUpdateView::from_entry)
                    .collect(),
            }),
            resources: self.resources.as_ref().map(|u| ChannelUpdate {
                revision: u.revision,
                reset: u.reset,
                entries: u
                    .entries
                    .iter()
                    .map(RuntimeUpdateView::from_entry)
                    .collect(),
            }),
        }
    }
}

impl Subscription {
    pub(super) fn new(hub: Arc<DiagnosticsStore>) -> Self {
        Self {
            hub,
            channels: Vec::new(),
            cursors: ChannelCursors::default(),
            revision: None,
            repaint_requested: false,
            repaint_active: false,
        }
    }

    pub(super) fn set_repaint_tracking(&mut self, enabled: bool) {
        self.repaint_requested = enabled;
        self.sync_repaints();
    }

    fn sync_repaints(&mut self) {
        let active = self.repaint_requested || self.channels.contains(&Channel::Repaints);
        if self.repaint_active != active {
            self.hub.repaint_reader(active);
            self.repaint_active = active;
        }
    }

    pub(super) fn subscribe(&mut self, request: Subscribe, hub: &DiagnosticsStore) -> Value {
        for channel in [Channel::Runtime, Channel::Resources, Channel::Network] {
            let previous = self.channels.contains(&channel);
            let next = request.channels.contains(&channel);
            if previous != next {
                self.hub.runtime_reader(channel, next);
            }
        }
        self.channels.clear();
        for channel in request.channels {
            if !self.channels.contains(&channel) {
                self.channels.push(channel);
            }
        }
        self.sync_repaints();
        self.cursors = request.cursors;
        self.revision = Some(hub.revision());
        let raw = self.collect_raw(hub, true);
        serde_json::to_value(raw.as_params()).unwrap_or_else(|_| Value::Object(Default::default()))
    }

    pub(super) fn update_text(&mut self, hub: &DiagnosticsStore) -> Option<String> {
        let revision = hub.revision();
        if self.channels.is_empty() || self.revision == Some(revision) {
            return None;
        }
        self.revision = Some(revision);
        let raw = self.collect_raw(hub, false);
        let params = raw.as_params();
        if params.is_empty() {
            return None;
        }
        serde_json::to_string(&StreamBatchNotification {
            jsonrpc: "2.0",
            method: "stream.batch",
            params,
        })
        .ok()
    }

    fn collect_raw(&mut self, hub: &DiagnosticsStore, initial: bool) -> RawBatch {
        let mut batch = RawBatch::default();
        for &channel in &self.channels {
            let cursor = self.cursors.cursor(channel);
            let since = *cursor;
            match channel {
                Channel::Frames => {
                    if let Some(update) = take_updates(&hub.frame.frames, since, initial) {
                        *cursor = Some(update.revision);
                        let entries = update
                            .entries
                            .iter()
                            .map(|frame| {
                                remote_frame::record(
                                    frame,
                                    hub.frame_repaints(frame.number).as_deref(),
                                )
                            })
                            .collect();
                        batch.frames = Some(FramesBatch {
                            revision: update.revision,
                            reset: update.reset,
                            entries,
                            sampled_at_ms: crate::host::timing::mono_ms(),
                        });
                    }
                }
                Channel::Network => {
                    if let Some(update) = take_updates(&hub.net.network, since, initial) {
                        *cursor = Some(update.revision);
                        batch.network = Some(update);
                    }
                }
                Channel::Logs => {
                    if let Some(update) = take_updates(&hub.log.logs, since, initial) {
                        *cursor = Some(update.revision);
                        batch.logs = Some(update);
                    }
                }
                Channel::Errors => {
                    if let Some(update) = take_updates(&hub.log.errors, since, initial) {
                        *cursor = Some(update.revision);
                        batch.errors = Some(update);
                    }
                }
                Channel::Repaints => {
                    if let Some(update) = take_updates(&hub.frame.repaints, since, initial) {
                        *cursor = Some(update.revision);
                        batch.repaints = Some(update);
                    }
                }
                Channel::Runtime => {
                    if let Some(update) = take_updates(&hub.rt.runtime, since, initial) {
                        *cursor = Some(update.revision);
                        batch.runtime = Some(update);
                    }
                }
                Channel::Resources => {
                    if let Some(update) = take_updates(&hub.rt.resources, since, initial) {
                        *cursor = Some(update.revision);
                        batch.resources = Some(update);
                    }
                }
            }
        }
        batch
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        for channel in [Channel::Runtime, Channel::Resources, Channel::Network] {
            if self.channels.contains(&channel) {
                self.hub.runtime_reader(channel, false);
            }
        }
        if self.repaint_active {
            self.hub.repaint_reader(false);
        }
    }
}

fn take_updates<T: Clone + SeqField>(
    ring: &Mutex<Ring<T>>,
    since: Option<u64>,
    initial: bool,
) -> Option<ChannelUpdate<T>> {
    let update = ring
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .updates(since);
    (initial || update.reset || Some(update.revision) != since).then_some(update)
}
