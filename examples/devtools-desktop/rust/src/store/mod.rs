pub(crate) mod frames;
pub(crate) mod network;
pub(crate) mod resources;
pub(crate) mod views;

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::Instant;

use impasto::diagnostics::devtools_protocol::{Channel, ChannelCursors, ChannelUpdate, FrameRecord, SessionInfo};
use impasto::diagnostics::devtools_symbols::SymbolTable;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::DesktopError;
use crate::analyzer::{audits, treemap::Bundle};
use crate::discovery::TargetSummary;
use crate::types::{TickSummary, id, string};

pub(crate) const CHANNELS: [(Channel, &str); 7] = [
    (Channel::Frames, "frames"),
    (Channel::Repaints, "repaints"),
    (Channel::Network, "network"),
    (Channel::Logs, "logs"),
    (Channel::Errors, "errors"),
    (Channel::Runtime, "runtime"),
    (Channel::Resources, "resources"),
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ConnectionState {
    #[default]
    Idle,
    Connecting,
    Connected,
    Reconnecting,
    Offline,
}

impl ConnectionState {
    fn name(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Connecting => "connecting",
            Self::Connected => "connected",
            Self::Reconnecting => "reconnecting",
            Self::Offline => "offline_snapshot",
        }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Recording {
    pub info: Option<SessionInfo>,
    pub frames: frames::Frames,
    pub repaints: BTreeMap<u64, Value>,
    pub network: BTreeMap<u64, Value>,
    pub logs: VecDeque<Value>,
    pub errors: VecDeque<Value>,
    pub runtime: VecDeque<Value>,
    pub resources: VecDeque<Value>,
    pub resource_samples: VecDeque<resources::Sample>,
    #[serde(with = "serde_arc_deque")]
    pub stacks: VecDeque<Arc<Value>>,
    #[serde(skip)]
    pub stacks_by_frame: HashMap<u64, VecDeque<Arc<Value>>>,
    pub spans: BTreeMap<u64, Value>,
    #[serde(skip)]
    pub spans_order: VecDeque<u64>,
    pub view: views::ViewIndex,
    pub layouts: Value,
    pub leaderboard: Value,
    pub layers: Value,
    pub memory: Value,
    pub async_resources: Value,
    pub gc: VecDeque<Value>,
    pub ws: BTreeMap<u64, VecDeque<Value>>,
    pub bundle: Option<Bundle>,
    pub capture: Value,
    pub resolved_errors: BTreeMap<String, String>,
}

impl Recording {
    pub(crate) fn frame(&self, id: u64) -> Option<std::borrow::Cow<'_, FrameRecord>> {
        if let Some(frame) = self.frames.get(id) {
            return Some(std::borrow::Cow::Borrowed(frame));
        }
        let item = self.captured_frame(id)?;
        let record = serde_json::from_value(item.clone()).ok()?;
        Some(std::borrow::Cow::Owned(record))
    }

    fn captured_frame(&self, id: u64) -> Option<&Value> {
        self.spans
            .get(&id)
            .and_then(|span| span.get("frame"))
            .or_else(|| {
                self.capture["frames"]
                    .as_array()?
                    .iter()
                    .find(|frame| frame["id"].as_u64() == Some(id))
            })
    }

    pub(crate) fn frame_revision(&self, id: u64) -> Option<u64> {
        self.frames.get(id).map(|frame| frame.revision).or_else(|| {
            Some(
                self.captured_frame(id)?["revision"]
                    .as_u64()
                    .unwrap_or_default(),
            )
        })
    }

    pub(crate) fn frame_budget(&self) -> f64 {
        frames::refresh_budget(self.info.as_ref().and_then(|info| info.refresh_rate))
    }

    pub(crate) fn clip(&mut self) {
        self.frames.restore();
        if self.resource_samples.is_empty() {
            let (first, second) = self.frames.entries().as_slices();
            resources::note(&mut self.resource_samples, first);
            resources::note(&mut self.resource_samples, second);
        }
        trim_map(&mut self.repaints, 480);
        trim_map(&mut self.network, 2000);
        trim_map(&mut self.spans, 96);
        self.spans_order = self.spans.keys().copied().collect();
        trim_map(&mut self.ws, 32);
        for frames in self.ws.values_mut() {
            trim(frames, 2000);
        }
        trim(&mut self.logs, 4000);
        trim(&mut self.errors, 500);
        trim(&mut self.runtime, 300);
        trim(&mut self.resources, 300);
        trim(&mut self.resource_samples, 300);
        trim(&mut self.stacks, 8192);
        self.rebuild_stack_index();
        trim(&mut self.gc, 16);
        self.view.reindex();
    }

    pub(crate) fn insert_spans(&mut self, frame_id: u64, value: Value) {
        self.spans.insert(frame_id, value);
        self.spans_order.retain(|&id| id != frame_id);
        self.spans_order.push_back(frame_id);
        while self.spans.len() > 96 {
            if let Some(oldest) = self.spans_order.pop_front() {
                self.spans.remove(&oldest);
            } else {
                self.spans.pop_first();
            }
        }
    }

    pub(crate) fn touch_spans(&mut self, frame_id: u64) {
        if self.spans.contains_key(&frame_id) {
            self.spans_order.retain(|&id| id != frame_id);
            self.spans_order.push_back(frame_id);
        }
    }

    pub(crate) fn clear_spans(&mut self) {
        self.spans.clear();
        self.spans_order.clear();
    }

    pub(crate) fn clear_stacks(&mut self) {
        self.stacks.clear();
        self.stacks_by_frame.clear();
    }

    pub(crate) fn push_stack(&mut self, entry: Value) {
        let entry = Arc::new(entry);
        if let Some(fid) = entry["value"]["frame_id"].as_u64() {
            let bucket = self.stacks_by_frame.entry(fid).or_default();
            if bucket.len() >= 4 {
                bucket.pop_front();
            }
            bucket.push_back(Arc::clone(&entry));
        }
        self.stacks.push_back(entry);
        while self.stacks.len() > 8192 {
            if let Some(evicted) = self.stacks.pop_front()
                && let Some(fid) = evicted["value"]["frame_id"].as_u64()
                && let Some(bucket) = self.stacks_by_frame.get_mut(&fid)
            {
                if bucket
                    .front()
                    .is_some_and(|head| Arc::ptr_eq(head, &evicted))
                {
                    bucket.pop_front();
                }
                if bucket.is_empty() {
                    self.stacks_by_frame.remove(&fid);
                }
            }
        }
    }

    pub(crate) fn rebuild_stack_index(&mut self) {
        self.stacks_by_frame.clear();
        for entry in &self.stacks {
            if let Some(fid) = entry["value"]["frame_id"].as_u64() {
                let bucket = self.stacks_by_frame.entry(fid).or_default();
                if bucket.len() >= 4 {
                    bucket.pop_front();
                }
                bucket.push_back(Arc::clone(entry));
            }
        }
    }
}

mod serde_arc_deque {
    use std::collections::VecDeque;
    use std::sync::Arc;

    use serde::Serializer;
    use serde::de::{Deserializer, SeqAccess, Visitor};
    use serde::ser::SerializeSeq;
    use serde_json::Value;

    pub(super) fn serialize<S: Serializer>(
        values: &VecDeque<Arc<Value>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(values.len()))?;
        for value in values {
            seq.serialize_element(value.as_ref())?;
        }
        seq.end()
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<VecDeque<Arc<Value>>, D::Error> {
        struct ArcDequeVisitor;
        impl<'de> Visitor<'de> for ArcDequeVisitor {
            type Value = VecDeque<Arc<Value>>;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a sequence of stack entries")
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let mut out = seq
                    .size_hint()
                    .map_or_else(VecDeque::new, VecDeque::with_capacity);
                while let Some(value) = seq.next_element::<Value>()? {
                    out.push_back(Arc::new(value));
                }
                Ok(out)
            }
        }
        deserializer.deserialize_seq(ArcDequeVisitor)
    }
}

pub(crate) enum Incoming {
    Frames {
        update: ChannelUpdate<FrameRecord>,
        sampled_at_ms: f64,
    },
    Channel(Channel, ChannelUpdate<Value>),
}

pub(crate) fn decode_batch(batch: Value) -> Vec<Incoming> {
    let Value::Object(updates) = batch else {
        return Vec::new();
    };
    updates
        .into_iter()
        .filter_map(|(name, update)| {
            let &(channel, _) = CHANNELS.iter().find(|(_, key)| *key == name)?;
            if channel == Channel::Frames {
                let sampled_at_ms = update["sampled_at_ms"].as_f64()?;
                let update = serde_json::from_value(update).ok()?;
                Some(Incoming::Frames {
                    update,
                    sampled_at_ms,
                })
            } else {
                serde_json::from_value(update)
                    .ok()
                    .map(|update| Incoming::Channel(channel, update))
            }
        })
        .collect()
}

#[derive(Deserialize)]
struct FramesBatchWire {
    sampled_at_ms: f64,
    revision: u64,
    reset: bool,
    entries: Vec<FrameRecord>,
}

#[derive(Deserialize)]
struct StreamBatchParamsWire {
    frames: Option<FramesBatchWire>,
    repaints: Option<ChannelUpdate<Value>>,
    network: Option<ChannelUpdate<Value>>,
    logs: Option<ChannelUpdate<Value>>,
    errors: Option<ChannelUpdate<Value>>,
    runtime: Option<ChannelUpdate<Value>>,
    resources: Option<ChannelUpdate<Value>>,
}

#[derive(Deserialize)]
struct StreamBatchNotificationWire<'a> {
    method: &'a str,
    params: StreamBatchParamsWire,
}

/// Fast-path single-pass deserializer for `stream.batch` notifications that
/// decodes `FrameRecord`s directly from the JSON text without constructing an
/// intermediate `serde_json::Value` tree.
pub(crate) fn decode_stream_batch_str(raw: &str) -> Option<Vec<Incoming>> {
    let envelope: StreamBatchNotificationWire<'_> = serde_json::from_str(raw).ok()?;
    if envelope.method != "stream.batch" {
        return None;
    }
    let p = envelope.params;
    let mut out = Vec::with_capacity(7);
    if let Some(frames) = p.frames {
        out.push(Incoming::Frames {
            update: ChannelUpdate {
                revision: frames.revision,
                reset: frames.reset,
                entries: frames.entries,
            },
            sampled_at_ms: frames.sampled_at_ms,
        });
    }
    if let Some(update) = p.repaints {
        out.push(Incoming::Channel(Channel::Repaints, update));
    }
    if let Some(update) = p.network {
        out.push(Incoming::Channel(Channel::Network, update));
    }
    if let Some(update) = p.logs {
        out.push(Incoming::Channel(Channel::Logs, update));
    }
    if let Some(update) = p.errors {
        out.push(Incoming::Channel(Channel::Errors, update));
    }
    if let Some(update) = p.runtime {
        out.push(Incoming::Channel(Channel::Runtime, update));
    }
    if let Some(update) = p.resources {
        out.push(Incoming::Channel(Channel::Resources, update));
    }
    Some(out)
}

fn advance<T>(cursor: &mut Option<u64>, update: &ChannelUpdate<T>) -> Option<Option<u64>> {
    if cursor.is_some_and(|previous| {
        update.revision < previous || update.revision == previous && !update.reset
    }) {
        return None;
    }
    Some(cursor.replace(update.revision))
}

pub(crate) type Shared = Arc<RwLock<Store>>;

pub(crate) enum ClearedPayload {
    Frames(frames::Frames),
    Network {
        network: BTreeMap<u64, Value>,
        ws: BTreeMap<u64, VecDeque<Value>>,
        bodies: network::Bodies,
    },
    Logs {
        logs: VecDeque<Value>,
        errors: VecDeque<Value>,
        resolved_errors: BTreeMap<String, String>,
    },
    Repaints(BTreeMap<u64, Value>),
}

pub(crate) struct ClearedSnapshot {
    pub generation: u64,
    pub payload: ClearedPayload,
}

#[derive(Default)]
pub(crate) struct Store {
    pub generation: u64,
    clock: Option<(f64, Instant)>,
    frame_clock: Option<(f64, Instant)>,
    pub sequence: u64,
    pub state: ConnectionState,
    pub paused: bool,
    pub target_id: Option<String>,
    pub targets: Vec<TargetSummary>,
    pub capabilities: Vec<String>,
    pub message: Option<String>,
    pub reconnect_attempt: u32,
    pub reconnected_new_pid: bool,
    pub rtt_ms: Option<f64>,
    pub profile: String,
    pub capture_id: Option<u64>,
    pub capture_sampler: bool,
    pub sampler_enabled: bool,
    pub picked: Option<(String, String)>,
    pub project_root: Option<PathBuf>,
    pub framework_root: Option<PathBuf>,
    pub symbols: Option<Arc<SymbolTable>>,
    pub data: Recording,
    pub findings: Vec<audits::Finding>,
    pub bodies: network::Bodies,
    pub last_clear: Option<ClearedSnapshot>,
    pub trace: Option<(u64, Arc<[u8]>)>,
    pub imported_trace: Option<Arc<[u8]>>,
    pub audits_rev: u32,
    session_rev: u32,
    pub targets_rev: u32,
    pub inspecting_self: bool,
    user_frames_rev: u32,
    user_logs_rev: u32,
    total_frames: u64,
    network_records_rev: u32,
    revisions: [u32; 7],
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct FrameWindowKey {
    idle: bool,
    count: usize,
    window_step: u64,
}

impl Store {
    fn observe_time(&mut self, time: f64) {
        if time.is_finite() && self.clock.is_none_or(|(current, _)| time > current) {
            self.clock = Some((time, Instant::now()));
        }
    }

    pub(crate) fn now_ms(&self) -> f64 {
        self.clock.map_or_else(
            || {
                self.data
                    .frames
                    .entries()
                    .back()
                    .map_or(0., |record| record.at_ms)
                    .max(
                        self.data
                            .network
                            .values()
                            .map(|record| crate::types::number(record, "at_ms"))
                            .fold(0., f64::max),
                    )
            },
            |(time, since)| {
                time + if self.state == ConnectionState::Connected && !self.paused {
                    since.elapsed().as_secs_f64() * 1000.
                } else {
                    0.
                }
            },
        )
    }

    pub(crate) fn profile_revision(&self) -> (u32, u32) {
        (self.revisions[0], self.revisions[6])
    }

    fn live_frame_now(&self) -> Option<f64> {
        (self.state == ConnectionState::Connected && !self.paused).then(|| {
            self.frame_clock.map_or(0., |(at_ms, received)| {
                at_ms + received.elapsed().as_secs_f64() * 1_000.
            })
        })
    }

    fn frames_idle_at(&self, now: f64) -> bool {
        frames::is_idle(now, self.data.frames.last_presented_ms())
    }

    pub(crate) fn frame_window_key(&self) -> Option<FrameWindowKey> {
        let now = self.live_frame_now()?;
        let cutoff = now - frames::LIVE_WINDOW_MS;
        let frames = &self.data.frames;
        let count = match frames.start_index_since(cutoff) {
            Some(start) => frames.entries().len().saturating_sub(start),
            None => frames
                .entries()
                .iter()
                .filter(|frame| frame.at_ms >= cutoff)
                .count(),
        };
        let window_step = (self.live_window_ms(now) / 250.) as u64;
        Some(FrameWindowKey {
            idle: self.frames_idle_at(now),
            count,
            window_step,
        })
    }

    fn live_window_ms(&self, now: f64) -> f64 {
        let first = self.data.frames.earliest_at_ms().unwrap_or(now);
        (now - first).clamp(250., frames::LIVE_WINDOW_MS)
    }

    pub(crate) fn set_session_info(&mut self, info: SessionInfo) {
        if self.data.info.as_ref() != Some(&info) {
            self.data.info = Some(info);
            self.session_rev = self.session_rev.wrapping_add(1);
            self.touch();
        }
    }

    pub(crate) fn set_capabilities(&mut self, capabilities: Vec<String>) {
        if self.capabilities != capabilities {
            self.capabilities = capabilities;
            self.session_rev = self.session_rev.wrapping_add(1);
            self.touch();
        }
    }

    pub(crate) fn clear_frame_clock(&mut self) {
        self.frame_clock = None;
    }

    pub(crate) fn touch(&mut self) {
        self.sequence = self.sequence.wrapping_add(1);
    }

    pub(crate) fn clear_scope(&mut self, scope: &str) {
        let generation = self.generation;
        match scope {
            "frames" => {
                let prev = std::mem::take(&mut self.data.frames);
                self.last_clear = Some(ClearedSnapshot {
                    generation,
                    payload: ClearedPayload::Frames(prev),
                });
                self.clear_frame_clock();
                self.changed(Channel::Frames);
            }
            "network" => {
                let network = std::mem::take(&mut self.data.network);
                let ws = std::mem::take(&mut self.data.ws);
                let bodies = std::mem::take(&mut self.bodies);
                self.last_clear = Some(ClearedSnapshot {
                    generation,
                    payload: ClearedPayload::Network {
                        network,
                        ws,
                        bodies,
                    },
                });
                self.changed(Channel::Network);
            }
            "logs" => {
                let logs = std::mem::take(&mut self.data.logs);
                let errors = std::mem::take(&mut self.data.errors);
                let resolved_errors = std::mem::take(&mut self.data.resolved_errors);
                self.last_clear = Some(ClearedSnapshot {
                    generation,
                    payload: ClearedPayload::Logs {
                        logs,
                        errors,
                        resolved_errors,
                    },
                });
                self.changed(Channel::Logs);
                self.changed(Channel::Errors);
            }
            "repaints" => {
                let repaints = std::mem::take(&mut self.data.repaints);
                self.last_clear = Some(ClearedSnapshot {
                    generation,
                    payload: ClearedPayload::Repaints(repaints),
                });
                self.changed(Channel::Repaints);
            }
            "all" => {
                let mut data = Recording::default();
                data.info = self.data.info.take();
                self.data = data;
                self.clear_frame_clock();
                self.bodies = Default::default();
                self.last_clear = None;
                self.trace = None;
                for (channel, _) in CHANNELS {
                    self.changed(channel);
                }
            }
            _ => {}
        }
    }

    pub(crate) fn undo_clear(&mut self) -> Result<&'static str, DesktopError> {
        if self.state == ConnectionState::Offline {
            return Err(DesktopError::new("This recording is read-only"));
        }
        let Some(snapshot) = self
            .last_clear
            .take()
            .filter(|snap| snap.generation == self.generation)
        else {
            return Err(DesktopError::new("Nothing to undo"));
        };
        match snapshot.payload {
            ClearedPayload::Frames(older) => {
                self.data.frames.merge_older(older);
                self.changed(Channel::Frames);
                Ok("frames")
            }
            ClearedPayload::Network {
                network: older_net,
                ws: older_ws,
                bodies: older_bodies,
            } => {
                for (key, value) in older_net {
                    self.data.network.entry(key).or_insert(value);
                }
                trim_map(&mut self.data.network, 2000);
                for (token, mut older_frames) in older_ws {
                    let entry = self.data.ws.entry(token).or_default();
                    older_frames.append(entry);
                    *entry = older_frames;
                    trim(entry, 2000);
                }
                trim_map(&mut self.data.ws, 32);
                self.bodies.merge_older(older_bodies);
                self.changed(Channel::Network);
                Ok("network")
            }
            ClearedPayload::Logs {
                logs: mut older_logs,
                errors: mut older_errors,
                resolved_errors,
            } => {
                older_logs.append(&mut self.data.logs);
                trim(&mut older_logs, 4000);
                self.data.logs = older_logs;

                older_errors.append(&mut self.data.errors);
                trim(&mut older_errors, 500);
                self.data.errors = older_errors;

                for (seq, stack) in resolved_errors {
                    self.data.resolved_errors.entry(seq).or_insert(stack);
                }
                self.changed(Channel::Logs);
                self.changed(Channel::Errors);
                Ok("logs")
            }
            ClearedPayload::Repaints(older) => {
                for (frame, value) in older {
                    self.data.repaints.entry(frame).or_insert(value);
                }
                trim_map(&mut self.data.repaints, 480);
                self.changed(Channel::Repaints);
                Ok("repaints")
            }
        }
    }

    pub(crate) fn changed(&mut self, channel: Channel) {
        if channel == Channel::Network {
            self.network_records_rev = self.network_records_rev.wrapping_add(1);
        }
        if channel == Channel::Logs {
            self.user_logs_rev = self.user_logs_rev.wrapping_add(1);
        }
        self.invalidate_channel(channel);
    }

    pub(crate) fn refresh_network_ages(&mut self) {
        self.invalidate_channel(Channel::Network);
    }

    fn invalidate_channel(&mut self, channel: Channel) {
        if let Some(index) = CHANNELS.iter().position(|(key, _)| *key == channel) {
            self.revisions[index] = self.revisions[index].wrapping_add(1);
        }
        self.touch();
    }

    pub(crate) fn replace(&mut self, data: Recording) {
        *self = Self {
            generation: self.generation.wrapping_add(1),
            sequence: self.sequence.wrapping_add(1),
            audits_rev: self.audits_rev.wrapping_add(1),
            session_rev: self.session_rev.wrapping_add(1),
            targets_rev: self.targets_rev,
            targets: std::mem::take(&mut self.targets),
            data,
            ..Default::default()
        };
    }

    pub(crate) fn ingest(
        &mut self,
        batch: Vec<Incoming>,
        cursors: &mut ChannelCursors,
        mut resolved: BTreeMap<String, String>,
    ) {
        if self.paused {
            return;
        }
        for update in batch {
            match update {
                Incoming::Frames {
                    update,
                    sampled_at_ms,
                } => {
                    if advance(cursors.cursor(Channel::Frames), &update).is_some() {
                        self.observe_time(sampled_at_ms);
                        if update.reset
                            || self
                                .frame_clock
                                .is_none_or(|(at_ms, _)| sampled_at_ms > at_ms)
                        {
                            self.frame_clock = Some((sampled_at_ms, Instant::now()));
                        }
                        resources::note(&mut self.data.resource_samples, &update.entries);
                        if update.entries.iter().any(|frame| {
                            frame.timing.input_events > 0 || frame.timing.compositor_only
                        }) {
                            self.user_frames_rev = self.user_frames_rev.wrapping_add(1);
                        }
                        let inserted = self.data.frames.update(update.reset, update.entries);
                        self.total_frames = self.total_frames.saturating_add(inserted as u64);
                        self.changed(Channel::Frames);
                    }
                }
                Incoming::Channel(channel, mut update) => {
                    let Some(previous) = advance(cursors.cursor(channel), &update) else {
                        continue;
                    };
                    if !update.reset
                        && let Some(previous) = previous
                    {
                        // A subscribe reply may overlap notifications already read from the old subscription.
                        let sequence = if channel == Channel::Network {
                            "revision"
                        } else {
                            "seq"
                        };
                        update.entries.retain(|entry| {
                            entry[sequence].as_u64().is_none_or(|seq| seq > previous)
                        });
                    }
                    if let Some(time) = update
                        .entries
                        .iter()
                        .filter_map(|entry| entry["at_ms"].as_f64())
                        .max_by(f64::total_cmp)
                    {
                        self.observe_time(time);
                    }
                    let has_user_logs = channel == Channel::Logs
                        && (update.reset
                            || update
                                .entries
                                .iter()
                                .any(|entry| !is_engine_frame_diagnostic_log(entry)));
                    self.update(channel, update, &mut resolved);
                    if channel == Channel::Logs {
                        if has_user_logs {
                            self.user_logs_rev = self.user_logs_rev.wrapping_add(1);
                        }
                        self.invalidate_channel(Channel::Logs);
                    } else {
                        self.changed(channel);
                    }
                }
            }
        }
    }

    fn update(
        &mut self,
        channel: Channel,
        update: ChannelUpdate<Value>,
        resolved: &mut BTreeMap<String, String>,
    ) {
        let data = &mut self.data;
        if update.reset {
            match channel {
                Channel::Repaints => data.repaints.clear(),
                Channel::Network => data.network.clear(),
                Channel::Logs => data.logs.clear(),
                Channel::Errors => {
                    data.errors.clear();
                    data.resolved_errors.clear();
                }
                Channel::Runtime => data.runtime.clear(),
                Channel::Resources => {
                    data.resources.clear();
                    data.clear_stacks();
                }
                Channel::Frames => {}
            }
        }
        for entry in update.entries {
            match channel {
                Channel::Repaints => {
                    if let Some(pick) = entry.get("view.picked")
                        && pick["final"] == true
                        && let Some(node) = pick["node_id"].as_str()
                    {
                        self.picked = Some((id(&entry["seq"]), node.to_owned()));
                    }
                    if let Some(frame) = entry["repaints"]["frame_number"].as_u64() {
                        data.repaints.insert(frame, entry["repaints"].clone());
                    }
                }
                Channel::Network => {
                    if let Some(token) = entry["token"].as_u64() {
                        data.network.insert(token, entry);
                    }
                }
                Channel::Logs => data.logs.push_back(entry),
                Channel::Errors => {
                    let seq = id(&entry["seq"]);
                    if let Some(stack) = resolved.remove(&seq) {
                        data.resolved_errors.insert(seq, stack);
                    }
                    data.errors.push_back(entry);
                }
                Channel::Runtime => {
                    if let Some(detail) = entry["value"].get("detail") {
                        data.memory = detail.clone();
                    }
                    data.runtime.push_back(entry);
                }
                Channel::Resources => match string(&entry["value"], "kind") {
                    "async" => {
                        data.async_resources = entry["value"]["detail"].clone();
                        data.resources.push_back(entry);
                    }
                    "stack" | "js_stack_samples" => data.push_stack(entry),
                    _ => data.resources.push_back(entry),
                },
                Channel::Frames => {}
            }
        }
        trim_map(&mut data.repaints, 480);
        trim_map(&mut data.network, 2000);
        trim(&mut data.logs, 4000);
        while data.errors.len() > 500 {
            if let Some(error) = data.errors.pop_front() {
                data.resolved_errors.remove(&id(&error["seq"]));
            }
        }
        trim(&mut data.runtime, 300);
        trim(&mut data.resources, 300);
    }

    pub(crate) fn install_symbols(&mut self, symbols: Arc<SymbolTable>) {
        let resolver = symbols.resolver();
        self.data.resolved_errors = self
            .data
            .errors
            .iter()
            .map(|entry| (id(&entry["seq"]), resolver.remap(string(entry, "stack"))))
            .collect();
        self.symbols = Some(symbols);
        self.changed(Channel::Errors);
        self.changed(Channel::Resources);
    }

    pub(crate) fn tick(&self) -> TickSummary {
        let data = &self.data;
        let [
            frames_rev,
            repaints_rev,
            network_rev,
            logs_rev,
            errors_rev,
            runtime_rev,
            resources_rev,
        ] = self.revisions.map(f64::from);
        let frames = data.frames.entries();
        let stats = if let Some(now) = self.live_frame_now() {
            let cutoff = now - frames::LIVE_WINDOW_MS;
            if let Some(start) = data.frames.start_index_since(cutoff) {
                frames::live_stats(
                    (start..frames.len()).filter_map(|index| frames.get(index)),
                    self.frames_idle_at(now),
                    self.live_window_ms(now),
                    data.frame_budget(),
                )
            } else {
                frames::live_stats(
                    frames.iter().filter(|frame| frame.at_ms >= cutoff),
                    self.frames_idle_at(now),
                    self.live_window_ms(now),
                    data.frame_budget(),
                )
            }
        } else {
            let end = frames.iter().map(|frame| frame.at_ms).fold(0., f64::max);
            let cutoff = end - frames::LIVE_WINDOW_MS;
            if let Some(start) = data.frames.start_index_since(cutoff) {
                frames::stats(
                    (start..frames.len()).filter_map(|index| frames.get(index)),
                    data.frame_budget(),
                )
            } else {
                frames::stats(
                    frames.iter().filter(|frame| frame.at_ms >= cutoff),
                    data.frame_budget(),
                )
            }
        };
        let count = |len| u32::try_from(len).unwrap_or(u32::MAX);
        TickSummary {
            generation: self.generation.to_string(),
            state: self.state.name().to_owned(),
            target_id: self.target_id.clone(),
            message: self.message.clone(),
            reconnect_attempt: self.reconnect_attempt,
            reconnected_new_pid: self.reconnected_new_pid,
            paused: self.paused,
            rtt_ms: self.rtt_ms,
            profile: self.profile.clone(),
            frames_rev,
            user_frames_rev: f64::from(self.user_frames_rev),
            total_frames: self.total_frames as f64,
            repaints_rev,
            network_rev,
            network_records_rev: f64::from(self.network_records_rev),
            logs_rev,
            user_logs_rev: f64::from(self.user_logs_rev),
            errors_rev,
            runtime_rev,
            resources_rev,
            audits_rev: f64::from(self.audits_rev),
            session_rev: f64::from(self.session_rev),
            targets_rev: f64::from(self.targets_rev),
            inspecting_self: self.inspecting_self,
            frame_count: count(frames.len()),
            latest_frame: frames.back().map(|frame| frame.id.to_string()),
            network_count: count(data.network.len()),
            log_count: count(data.logs.len()),
            error_count: count(data.errors.len()),
            latest_error_seq: data.errors.back().map(|entry| id(&entry["seq"])),
            active_net_count: count(
                data.network
                    .values()
                    .filter(|record| network::active(record))
                    .count(),
            ),
            js_heap_bytes: data.memory["memory_used_size"].as_f64().unwrap_or_default(),
            stats,
            audit_count: count(self.findings.len()),
            picked_node_id: self.picked.as_ref().map(|(_, node)| node.clone()),
            picked_seq: self.picked.as_ref().map(|(seq, _)| seq.clone()),
            active_capture: self.capture_id.map(|id| id.to_string()),
            latest_capture: data.capture["id"].as_u64().map(|id| id.to_string()),
            bundle_loaded: data.bundle.is_some(),
            symbols_loaded: self.symbols.is_some(),
            can_undo_clear: self
                .last_clear
                .as_ref()
                .is_some_and(|snap| snap.generation == self.generation),
            has_perfetto_trace: self.trace.is_some()
                || (self.state == ConnectionState::Connected
                    && data.capture["id"].as_u64().is_some()),
        }
    }
}

pub(crate) fn trim<T>(entries: &mut VecDeque<T>, capacity: usize) {
    entries.drain(..entries.len().saturating_sub(capacity));
}

/// Routine engine `DEBUG`/`TRACE` frame-pipeline diagnostics (`impasto::frame`,
/// `impasto::render`, `impasto::layout`, `impasto::canvas`, `impasto::script`,
/// etc.) are still collected and stored in `Recording.logs`, but do not count
/// as user/application log activity that should wake frozen self-inspection UI.
pub(crate) fn is_engine_frame_diagnostic_log(entry: &Value) -> bool {
    let level = string(entry, "level");
    if !matches!(level, "DEBUG" | "TRACE") {
        return false;
    }
    let target = string(entry, "target");
    if target.is_empty()
        || target.starts_with("impasto::script::console")
        || target.starts_with("impasto::script::promise")
    {
        return false;
    }
    target == "impasto" || target.starts_with("impasto::")
}

pub(crate) fn trim_map<K: Ord, T>(entries: &mut BTreeMap<K, T>, capacity: usize) {
    while entries.len() > capacity {
        entries.pop_first();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn cross_channel_timestamps_do_not_age_the_live_frame_window() {
        let mut store = Store {
            state: ConnectionState::Connected,
            ..Store::default()
        };
        let frame = |id, at_ms| FrameRecord {
            id,
            at_ms,
            timing: impasto::diagnostics::devtools_protocol::FrameTimingRecord {
                presented: true,
                ..Default::default()
            },
            ..FrameRecord::default()
        };
        let mut cursors = ChannelCursors::default();
        store.ingest(
            vec![Incoming::Frames {
                update: ChannelUpdate {
                    revision: 1,
                    reset: true,
                    entries: vec![frame(1, 1_000.), frame(2, 1_010.)],
                },
                sampled_at_ms: 1_010.,
            }],
            &mut cursors,
            BTreeMap::new(),
        );
        store.observe_time(80_000.);
        assert!(store.now_ms() >= 80_000.);
        let stats = store.tick().stats;
        assert!(!stats.idle);
        assert_eq!(stats.present_rate_hz, 8.);
    }

    #[test]
    fn attaching_to_an_idle_target_does_not_treat_old_frames_as_live() {
        let mut store = Store {
            state: ConnectionState::Connected,
            ..Store::default()
        };
        let mut cursors = ChannelCursors::default();
        store.ingest(
            vec![Incoming::Frames {
                update: ChannelUpdate {
                    revision: 1,
                    reset: true,
                    entries: vec![FrameRecord {
                        id: 1,
                        at_ms: 500.,
                        timing: impasto::diagnostics::devtools_protocol::FrameTimingRecord {
                            presented: true,
                            ..Default::default()
                        },
                        ..FrameRecord::default()
                    }],
                },
                sampled_at_ms: 10_000.,
            }],
            &mut cursors,
            BTreeMap::new(),
        );
        let stats = store.tick().stats;
        assert!(stats.idle);
        assert_eq!(stats.count, 0);
        assert_eq!(store.data.frames.entries().len(), 1);
    }

    #[test]
    fn refreshing_network_ages_does_not_invalidate_overview_network_records() {
        let mut store = Store::default();
        store.changed(Channel::Network);
        let before = store.tick();
        store.refresh_network_ages();
        let after = store.tick();
        assert_ne!(before.network_rev, after.network_rev);
        assert_eq!(before.network_records_rev, after.network_records_rev);
    }

    #[test]
    fn overlapping_subscription_replies_do_not_repeat_or_rewind_streams() {
        let mut store = Store::default();
        let mut cursors = ChannelCursors::default();
        for update in [
            json!({"logs":{"revision":2,"reset":true,"entries":[{"seq":1},{"seq":2}]} }),
            json!({"logs":{"revision":3,"reset":false,"entries":[{"seq":2},{"seq":3}]} }),
            json!({"logs":{"revision":2,"reset":false,"entries":[{"seq":2}]} }),
        ] {
            store.ingest(decode_batch(update), &mut cursors, BTreeMap::new());
        }
        assert_eq!(cursors.logs, Some(3));
        let sequences = store
            .data
            .logs
            .iter()
            .filter_map(|entry| entry["seq"].as_u64())
            .collect::<Vec<_>>();
        assert_eq!(sequences, [1, 2, 3]);
    }

    #[test]
    fn stack_index_tracks_cap_and_eviction_in_reverse_order() {
        let mut rec = Recording::default();
        for seq in 1_u64..=6 {
            rec.push_stack(
                json!({"seq": seq, "value": {"frame_id": 10, "stack": format!("f{seq}")}}),
            );
        }
        let indexed: Vec<_> = rec
            .stacks_by_frame
            .get(&10)
            .into_iter()
            .flat_map(|q| q.iter().rev())
            .map(|v| v["seq"].as_u64().unwrap())
            .collect();
        assert_eq!(indexed, [6, 5, 4, 3]);
        rec.clip();
        assert_eq!(rec.stacks_by_frame.get(&10).map(VecDeque::len), Some(4));
        for seq in 7_u64..=8200 {
            rec.push_stack(json!({"seq": seq, "value": {"frame_id": 99, "stack": "other"}}));
        }
        assert!(!rec.stacks_by_frame.contains_key(&10));
    }

    #[test]
    fn clear_scope_and_undo_clear_preserve_new_telemetry_and_scope_to_generation() {
        let mut store = Store {
            state: ConnectionState::Connected,
            generation: 4,
            ..Store::default()
        };
        let mut cursors = ChannelCursors::default();
        store.ingest(
            vec![Incoming::Frames {
                update: ChannelUpdate {
                    revision: 1,
                    reset: true,
                    entries: vec![FrameRecord {
                        id: 1,
                        at_ms: 100.,
                        timing: impasto::diagnostics::devtools_protocol::FrameTimingRecord {
                            presented: true,
                            ..Default::default()
                        },
                        ..FrameRecord::default()
                    }],
                },
                sampled_at_ms: 100.,
            }],
            &mut cursors,
            BTreeMap::new(),
        );
        store.clear_scope("frames");
        assert!(store.data.frames.entries().is_empty());

        store.ingest(
            vec![Incoming::Frames {
                update: ChannelUpdate {
                    revision: 2,
                    reset: false,
                    entries: vec![FrameRecord {
                        id: 2,
                        at_ms: 116.,
                        timing: impasto::diagnostics::devtools_protocol::FrameTimingRecord {
                            presented: true,
                            ..Default::default()
                        },
                        ..FrameRecord::default()
                    }],
                },
                sampled_at_ms: 116.,
            }],
            &mut cursors,
            BTreeMap::new(),
        );
        assert_eq!(store.undo_clear().unwrap(), "frames");
        let frame_ids: Vec<_> = store.data.frames.entries().iter().map(|f| f.id).collect();
        assert_eq!(frame_ids, [1, 2]);
        assert!(store.undo_clear().is_err());

        store.ingest(
            decode_batch(json!({
                "network": {"revision": 1, "reset": true, "entries": [{"token": 10, "revision": 1, "url": "https://a.test"}]},
                "logs": {"revision": 1, "reset": true, "entries": [{"seq": 1, "message": "old log"}]},
            })),
            &mut cursors,
            BTreeMap::new(),
        );
        store.clear_scope("network");
        store.ingest(
            decode_batch(json!({
                "network": {"revision": 2, "reset": false, "entries": [{"token": 11, "revision": 2, "url": "https://b.test"}]},
            })),
            &mut cursors,
            BTreeMap::new(),
        );
        assert_eq!(store.undo_clear().unwrap(), "network");
        assert!(store.data.network.contains_key(&10));
        assert!(store.data.network.contains_key(&11));

        store.clear_scope("logs");
        store.ingest(
            decode_batch(json!({
                "logs": {"revision": 2, "reset": false, "entries": [{"seq": 2, "message": "new log"}]},
            })),
            &mut cursors,
            BTreeMap::new(),
        );
        assert_eq!(store.undo_clear().unwrap(), "logs");
        let seqs: Vec<_> = store
            .data
            .logs
            .iter()
            .filter_map(|e| e["seq"].as_u64())
            .collect();
        assert_eq!(seqs, [1, 2]);

        store.clear_scope("logs");
        store.generation = 5;
        assert!(store.undo_clear().is_err());
    }

    #[test]
    #[ignore]
    fn bench_devtools_core_hotpaths() {
        let mut store = Store {
            state: ConnectionState::Connected,
            ..Store::default()
        };
        let mut cursors = ChannelCursors::default();
        let entries: Vec<_> = (1_u64..=2400)
            .map(|id| FrameRecord {
                id,
                revision: 1,
                at_ms: id as f64 * 8.33,
                timing: impasto::diagnostics::devtools_protocol::FrameTimingRecord {
                    budget_ms: 8.33,
                    ui_ms: 2.1,
                    script_ms: 0.8,
                    layout_ms: 0.45,
                    record_ms: 0.35,
                    raster_ms: 1.4,
                    e2e_ms: 4.1,
                    presented: true,
                    trigger: "vsync".to_owned(),
                    ..Default::default()
                },
                ..FrameRecord::default()
            })
            .collect();
        store.ingest(
            vec![Incoming::Frames {
                update: ChannelUpdate {
                    revision: 1,
                    reset: true,
                    entries,
                },
                sampled_at_ms: 2400.0 * 8.33,
            }],
            &mut cursors,
            BTreeMap::new(),
        );
        let t0 = Instant::now();
        for _ in 0..200 {
            let _ = std::hint::black_box((store.frame_window_key(), store.tick()));
        }
        let tick_us = t0.elapsed().as_secs_f64() * 1e6 / 200.0;

        let t1 = Instant::now();
        for _ in 0..200 {
            let _ = std::hint::black_box(crate::projection::frame_strip(
                &store.data,
                900.,
                110.,
                2250,
                150,
                None,
            ));
        }
        let strip_us = t1.elapsed().as_secs_f64() * 1e6 / 200.0;

        let t2 = Instant::now();
        for _ in 0..200 {
            let _ = std::hint::black_box(crate::projection::gantt(
                &store.data,
                2400,
                crate::projection::Viewport {
                    width: 900.,
                    height: 300.,
                    start: 0.,
                    end: 0.,
                },
                None,
            ));
        }
        let gantt_us = t2.elapsed().as_secs_f64() * 1e6 / 200.0;

        let t3 = Instant::now();
        for _ in 0..200 {
            let f = store.data.frame(2400).unwrap();
            let s = crate::frame_fields::summarize(&f, 8.33, false);
            let g0 = crate::frame_fields::group_fields(&f, 0, "", false);
            let _ = std::hint::black_box((s, g0));
        }
        let fields_us = t3.elapsed().as_secs_f64() * 1e6 / 200.0;

        eprintln!(
            "devtools-core release bench: tick={tick_us:.1}us strip={strip_us:.1}us gantt={gantt_us:.1}us frame_summary+g0={fields_us:.1}us"
        );
    }

    #[test]
    fn spans_lru_eviction_retains_recently_loaded_historical_frame() {
        let mut recording = Recording::default();
        for id in 101_u64..=196 {
            recording.insert_spans(id, json!({"capture_id": 1, "spans": [{"id": id}]}));
        }
        assert_eq!(recording.spans.len(), 96);
        // Inspecting an earlier historical frame must not be evicted immediately.
        recording.insert_spans(10, json!({"capture_id": 1, "spans": [{"id": 10}]}));
        assert_eq!(recording.spans.len(), 96);
        assert!(recording.spans.contains_key(&10));
        assert!(!recording.spans.contains_key(&101));
    }

    #[test]
    fn offline_tick_only_reports_perfetto_trace_when_bytes_are_present() {
        let mut store = Store {
            state: ConnectionState::Offline,
            ..Store::default()
        };
        store.data.capture = json!({"id": 7, "frame_ids": [1, 2]});
        assert!(!store.tick().has_perfetto_trace);
        store.trace = Some((7, vec![10, 1, 20].into()));
        assert!(store.tick().has_perfetto_trace);
    }

    #[test]
    fn user_frames_rev_tracks_only_input_and_compositor_frames() {
        let mut store = Store::default();
        let mut cursors = ChannelCursors::default();
        let make_frame = |id: u64, input_events: u32, compositor_only: bool| FrameRecord {
            id,
            at_ms: id as f64 * 16.0,
            timing: impasto::diagnostics::devtools_protocol::FrameTimingRecord {
                presented: true,
                input_events,
                compositor_only,
                ..Default::default()
            },
            ..FrameRecord::default()
        };

        store.ingest(
            vec![Incoming::Frames {
                update: ChannelUpdate {
                    revision: 1,
                    reset: false,
                    entries: vec![make_frame(1, 0, false)],
                },
                sampled_at_ms: 16.0,
            }],
            &mut cursors,
            BTreeMap::new(),
        );
        assert_eq!(store.tick().user_frames_rev, 0.0);

        store.ingest(
            vec![Incoming::Frames {
                update: ChannelUpdate {
                    revision: 2,
                    reset: false,
                    entries: vec![make_frame(2, 1, false)],
                },
                sampled_at_ms: 32.0,
            }],
            &mut cursors,
            BTreeMap::new(),
        );
        assert_eq!(store.tick().user_frames_rev, 1.0);

        store.ingest(
            vec![Incoming::Frames {
                update: ChannelUpdate {
                    revision: 3,
                    reset: false,
                    entries: vec![make_frame(3, 0, false)],
                },
                sampled_at_ms: 48.0,
            }],
            &mut cursors,
            BTreeMap::new(),
        );
        assert_eq!(store.tick().user_frames_rev, 1.0);

        store.ingest(
            vec![Incoming::Frames {
                update: ChannelUpdate {
                    revision: 4,
                    reset: false,
                    entries: vec![make_frame(4, 0, true)],
                },
                sampled_at_ms: 64.0,
            }],
            &mut cursors,
            BTreeMap::new(),
        );
        assert_eq!(store.tick().user_frames_rev, 2.0);
        assert_eq!(store.tick().total_frames, 4.0);

        // Revision backfill for an existing frame ID must not increment total_frames.
        let mut backfill = make_frame(4, 0, true);
        backfill.revision = 2;
        store.ingest(
            vec![Incoming::Frames {
                update: ChannelUpdate {
                    revision: 5,
                    reset: false,
                    entries: vec![backfill],
                },
                sampled_at_ms: 66.0,
            }],
            &mut cursors,
            BTreeMap::new(),
        );
        assert_eq!(store.tick().total_frames, 4.0);
    }

    #[test]
    fn engine_diagnostic_logs_are_stored_without_bumping_user_logs_rev() {
        let mut store = Store {
            state: ConnectionState::Connected,
            ..Store::default()
        };
        let mut cursors = ChannelCursors::default();

        // Routine engine DEBUG/TRACE frame diagnostics advance logs_rev and stay stored,
        // but must not bump user_logs_rev.
        store.ingest(
            vec![Incoming::Channel(
                Channel::Logs,
                ChannelUpdate {
                    revision: 1,
                    reset: false,
                    entries: vec![
                        json!({"seq": 1, "at_ms": 10.0, "level": "DEBUG", "target": "impasto::frame", "message": "Impasto frame"}),
                        json!({"seq": 2, "at_ms": 11.0, "level": "DEBUG", "target": "impasto::render", "message": "Impasto raster"}),
                        json!({"seq": 3, "at_ms": 12.0, "level": "TRACE", "target": "impasto::layout", "message": "layout_work"}),
                        json!({"seq": 4, "at_ms": 13.0, "level": "DEBUG", "target": "impasto::script", "message": "script_work"}),
                        json!({"seq": 5, "at_ms": 14.0, "level": "DEBUG", "target": "impasto::canvas", "message": "canvas_commit"}),
                        json!({"seq": 6, "at_ms": 15.0, "level": "DEBUG", "target": "impasto::render::record", "message": "record"}),
                    ],
                },
            )],
            &mut cursors,
            BTreeMap::new(),
        );
        let tick = store.tick();
        assert_eq!(tick.log_count, 6);
        assert_eq!(tick.logs_rev, 1.0);
        assert_eq!(tick.user_logs_rev, 0.0);

        // JS console.debug / console.log must bump user_logs_rev.
        store.ingest(
            vec![Incoming::Channel(
                Channel::Logs,
                ChannelUpdate {
                    revision: 2,
                    reset: false,
                    entries: vec![json!({
                        "seq": 7, "at_ms": 20.0, "level": "DEBUG",
                        "target": "impasto::script::console", "message": "hello from app"
                    })],
                },
            )],
            &mut cursors,
            BTreeMap::new(),
        );
        let tick = store.tick();
        assert_eq!(tick.log_count, 7);
        assert_eq!(tick.logs_rev, 2.0);
        assert_eq!(tick.user_logs_rev, 1.0);

        // Engine WARN/ERROR must also bump user_logs_rev.
        store.ingest(
            vec![Incoming::Channel(
                Channel::Logs,
                ChannelUpdate {
                    revision: 3,
                    reset: false,
                    entries: vec![json!({
                        "seq": 8, "at_ms": 30.0, "level": "WARN",
                        "target": "impasto::render", "message": "slow upload"
                    })],
                },
            )],
            &mut cursors,
            BTreeMap::new(),
        );
        let tick = store.tick();
        assert_eq!(tick.log_count, 8);
        assert_eq!(tick.logs_rev, 3.0);
        assert_eq!(tick.user_logs_rev, 2.0);
    }

    #[test]
    fn decode_stream_batch_str_decodes_frames_and_channels_directly() {
        let frame = FrameRecord {
            id: 7,
            revision: 1,
            at_ms: 123.5,
            ..FrameRecord::default()
        };
        let payload = json!({
            "jsonrpc": "2.0",
            "method": "stream.batch",
            "params": {
                "frames": {
                    "revision": 9,
                    "reset": false,
                    "sampled_at_ms": 123.5,
                    "entries": [frame],
                },
                "logs": {
                    "revision": 4,
                    "reset": false,
                    "entries": [{"seq": 1, "at_ms": 120.0, "level": "INFO", "target": "app", "message": "hi"}],
                }
            }
        });
        let raw = payload.to_string();
        let Some(incoming) = decode_stream_batch_str(&raw) else {
            panic!("expected stream.batch notification to decode");
        };
        assert_eq!(incoming.len(), 2);
        match &incoming[0] {
            Incoming::Frames {
                update,
                sampled_at_ms,
            } => {
                assert_eq!(update.revision, 9);
                assert!(!update.reset);
                assert!((*sampled_at_ms - 123.5).abs() < 1e-6);
                assert_eq!(update.entries.len(), 1);
                assert_eq!(update.entries[0].id, 7);
            }
            Incoming::Channel(_, _) => panic!("expected Frames first"),
        }
        match &incoming[1] {
            Incoming::Channel(Channel::Logs, update) => {
                assert_eq!(update.revision, 4);
                assert_eq!(update.entries.len(), 1);
            }
            _ => panic!("expected Logs channel second"),
        }
        assert!(decode_stream_batch_str(r#"{"jsonrpc":"2.0","id":1,"result":{}}"#).is_none());
    }
}
