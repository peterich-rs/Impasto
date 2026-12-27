use std::path::Path;
use std::sync::{Arc, Mutex, RwLockReadGuard};

use impasto::diagnostics::devtools_protocol::{BinaryMsgType, Channel, ChannelUpdate, OverlayConfig};
use impasto::{
    AppPaths, CancelToken, ImpastoType, PluginContext, PluginInitError, PluginRegistrar, Runtime,
    TypedSink,
};
use serde_json::{Value, json};

mod actions;
mod analyzer;
mod archive;
mod artifact;
mod client;
mod discovery;
mod error;
mod frame_fields;
mod frame_inspection;
mod network_inspection;
mod overview;
mod profile;
mod projection;
mod runtime;
mod session;
mod store;
mod trace;
mod types;
mod view;

pub use error::DesktopError;

use analyzer::{audits::Finding, flamegraph};
use archive::{Artifact, ArtifactSummary};
use client::{Client, Payload};
use discovery::TargetSummary;
use frame_fields::FrameSummary;
use projection::{Hit, ProjectedCanvas, TrackReading, Viewport};
use store::{
    ConnectionState, Shared, Store, frames,
    network::{self, Body, BodySummary, NetworkSlice, Side},
    views,
};
use types::{
    DetailField, FrameStats, Row, RowSlice, SessionOverview, TickSummary, fields, id, matches,
    number, string,
};

#[impasto::module(specifier = "@app/devtools-core", init = from_context)]
pub struct Desktop {
    runtime: Runtime,
    paths: AppPaths,
    state: Shared,
    client: Client,
    staging: Arc<tempfile::TempDir>,
    textures: impasto::ExternalTextureRegistry,
    profiles: Arc<Mutex<ProfileCache>>,
    previews: Mutex<std::collections::VecDeque<impasto::ExternalTexture>>,
}

#[derive(Default)]
struct ProfileCache {
    entries: std::collections::VecDeque<(ProfileKey, Arc<flamegraph::Tree>)>,
}
#[derive(Clone, Copy, PartialEq, Eq)]
struct ProfileKey {
    generation: u64,
    stack_revision: u32,
    frame_revision: u32,
    frame: Option<u64>,
}

#[derive(ImpastoType)]
pub struct Overlay {
    pub highlight_node: Option<String>,
    pub pick_mode: bool,
    pub repaint_rainbow: bool,
    pub layout_scan: bool,
}

#[derive(ImpastoType)]
pub struct FrameComparison {
    pub selected: FrameStats,
    pub all: FrameStats,
    pub selected_ui_ms: f64,
    pub selected_raster_ms: f64,
    pub all_ui_ms: f64,
    pub all_raster_ms: f64,
}

impl Desktop {
    fn from_context(ctx: &PluginContext) -> Result<Self, PluginInitError> {
        let state = Shared::default();
        let paths = ctx.paths().clone();
        let cache = paths.cache_dir().map_err(PluginInitError::new)?;
        std::fs::create_dir_all(cache).map_err(PluginInitError::new)?;
        let staging = tempfile::Builder::new()
            .prefix("devtools-")
            .tempdir_in(cache)
            .map_err(PluginInitError::new)?;
        Ok(Self {
            runtime: ctx.runtime().clone(),
            paths,
            client: Client::spawn(Arc::clone(&state)).map_err(PluginInitError::new)?,
            state,
            staging: Arc::new(staging),
            textures: ctx.external_textures().clone(),
            profiles: Arc::default(),
            previews: Mutex::default(),
        })
    }

    fn read(&self) -> RwLockReadGuard<'_, Store> {
        self.state.read().unwrap_or_else(|error| error.into_inner())
    }

    async fn io<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> Result<T, DesktopError> + Send + 'static,
    ) -> Result<T, DesktopError> {
        self.runtime
            .spawn_blocking(work)
            .await
            .map_err(|error| DesktopError::with_code("io", error))?
    }

    async fn rpc(
        &self,
        method: &'static str,
        params: Value,
    ) -> Result<(u64, Payload), DesktopError> {
        let generation = self.read().generation;
        self.client
            .rpc(generation, method, params)
            .await
            .map(|payload| (generation, payload))
    }

    fn update<T>(
        &self,
        generation: u64,
        change: impl FnOnce(&mut Store) -> T,
    ) -> Result<T, DesktopError> {
        let mut state = self
            .state
            .write()
            .unwrap_or_else(|error| error.into_inner());
        if state.generation != generation {
            return Err(DesktopError::disconnected());
        }
        Ok(change(&mut state))
    }

    async fn refresh(
        &self,
        method: &'static str,
        params: Value,
        kind: Option<BinaryMsgType>,
        channel: Channel,
        assign: impl FnOnce(&mut Store, Value) + Send,
    ) -> Result<(), DesktopError> {
        let (generation, payload) = self.rpc(method, params).await?;
        let value = self.io(move || payload.json(kind)).await?;
        self.update(generation, |state| {
            assign(state, value);
            state.changed(channel);
        })
    }

    async fn trace_bytes(&self, id: u64) -> Result<Arc<[u8]>, DesktopError> {
        {
            let state = self.read();
            if id == 0
                && let Some(bytes) = &state.imported_trace
            {
                return Ok(Arc::clone(bytes));
            }
            if let Some((cached_id, bytes)) = &state.trace
                && *cached_id == id
            {
                return Ok(Arc::clone(bytes));
            }
        }
        let (generation, payload) = self
            .rpc("trace.export_pftrace", json!({"capture_id": id}))
            .await?;
        let bytes: Arc<[u8]> = payload.binary(BinaryMsgType::TraceExport)?.into();
        self.update(generation, |state| {
            state.trace = Some((id, Arc::clone(&bytes)));
        })?;
        Ok(bytes)
    }

    async fn stage(
        &self,
        suffix: &'static str,
        write: impl FnOnce(std::fs::File) -> Result<(), DesktopError> + Send + 'static,
    ) -> Result<String, DesktopError> {
        let base = self
            .paths
            .cache_dir()
            .map_err(DesktopError::new)?
            .to_owned();
        let staging = Arc::clone(&self.staging);
        self.io(move || {
            let file = tempfile::Builder::new()
                .prefix("capture-")
                .suffix(suffix)
                .tempfile_in(staging.path())?;
            write(file.reopen()?)?;
            let relative = file
                .path()
                .strip_prefix(&base)
                .map_err(DesktopError::new)?
                .to_string_lossy()
                .into_owned();
            file.keep().map_err(DesktopError::new)?;
            Ok(relative)
        })
        .await
    }

    async fn build_profile(
        &self,
        frame: Option<u64>,
    ) -> Result<Arc<flamegraph::Tree>, DesktopError> {
        let state = Arc::clone(&self.state);
        let cache = Arc::clone(&self.profiles);
        self.io(move || {
            let (key, mut stacks, captured, symbols) = {
                let state = state.read().unwrap_or_else(|error| error.into_inner());
                let (frame_revision, stack_revision) = state.profile_revision();
                let key = ProfileKey {
                    generation: state.generation,
                    stack_revision,
                    frame_revision: if frame.is_some() { frame_revision } else { 0 },
                    frame,
                };
                let cache = cache.lock().unwrap_or_else(|error| error.into_inner());
                if let Some((_, tree)) = cache
                    .entries
                    .iter()
                    .find(|(candidate, _)| *candidate == key)
                {
                    return Ok(Arc::clone(tree));
                }
                let stacks: Vec<Arc<Value>> = state
                    .data
                    .stacks
                    .iter()
                    .filter(|sample| {
                        frame.is_none_or(|target| {
                            sample["value"]["frame_id"].as_u64() == Some(target)
                        })
                    })
                    .cloned()
                    .collect();
                let captured = frame.and_then(|id| state.data.spans.get(&id)).cloned();
                (key, stacks, captured, state.symbols.clone())
            };
            if stacks.is_empty()
                && let Some(capture) = captured
            {
                stacks.extend(
                    capture["spans"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|span| {
                            let stack = span["fields"]["js_stack"].as_str()?;
                            Some(Arc::new(
                                json!({"value": {"frame_id": frame, "stack": stack}}),
                            ))
                        }),
                );
            }
            let resolver = symbols.as_ref().map(|symbols| symbols.resolver());
            let tree = Arc::new(flamegraph::Tree::build(
                stacks.iter().map(Arc::as_ref),
                resolver.as_ref(),
                frame,
            ));
            let mut cache = cache.lock().unwrap_or_else(|error| error.into_inner());
            cache.entries.retain(|(candidate, _)| {
                candidate.generation == key.generation && candidate.frame != key.frame
            });
            cache.entries.push_back((key, Arc::clone(&tree)));
            if cache.entries.len() > 3 {
                cache.entries.pop_front();
            }
            Ok(tree)
        })
        .await
    }
}

fn parse_id(key: &str) -> Result<u64, DesktopError> {
    key.parse()
        .map_err(|_| DesktopError::new("Invalid record identity"))
}

#[impasto::export]
impl Desktop {
    pub fn preferred_appearance() -> String {
        session::preferred_appearance()
    }

    pub fn preferred_target() -> Option<String> {
        session::preferred_target()
    }

    pub fn preferred_page() -> Option<String> {
        std::env::var("IMPASTO_DEVTOOLS_PAGE").ok()
    }

    pub fn get_targets(&self) -> Vec<TargetSummary> {
        self.read().targets.clone()
    }

    pub fn get_session_overview(&self) -> Option<SessionOverview> {
        self.read().data.info.as_ref().map(Into::into)
    }

    pub fn get_capabilities(&self) -> Vec<String> {
        self.read().capabilities.clone()
    }

    pub async fn discover(&self) -> Result<Vec<TargetSummary>, DesktopError> {
        session::discover(self).await
    }

    pub async fn attach(&self, target_id: String) -> Result<SessionOverview, DesktopError> {
        self.client.attach(target_id).await
    }

    pub async fn disconnect(&self) -> Result<(), DesktopError> {
        self.client.disconnect().await
    }

    pub async fn reconnect_now(&self) -> Result<(), DesktopError> {
        self.client.reconnect().await
    }

    pub async fn watch_ticks(
        &self,
        sink: TypedSink<TickSummary>,
        cancel: CancelToken,
    ) -> Result<(), DesktopError> {
        session::watch_ticks(self, sink, cancel).await
    }

    pub fn set_paused(&self, paused: bool) -> Result<(), DesktopError> {
        self.client.pause(paused)
    }

    pub fn clear_session(&self, scope: String) -> Result<(), DesktopError> {
        session::clear_session(self, scope)
    }

    pub async fn undo_clear(&self) -> Result<String, DesktopError> {
        self.client.undo_clear().await
    }

    pub async fn set_active_channels(&self, channels: Vec<String>) -> Result<(), DesktopError> {
        session::set_active_channels(self, channels).await
    }

    pub async fn set_profile(
        &self,
        profile: String,
        repaint_tracking: Option<bool>,
    ) -> Result<(), DesktopError> {
        session::set_profile(self, profile, repaint_tracking).await
    }

    pub fn project_frame_strip(
        &self,
        width: f64,
        height: f64,
        start_index: u32,
        visible_count: u32,
        problem: Option<String>,
    ) -> ProjectedCanvas {
        session::project_frame_strip(self, width, height, start_index, visible_count, problem)
    }

    pub fn hit_test_frame_strip(
        &self,
        x: f64,
        width: f64,
        start_index: u32,
        visible_count: u32,
    ) -> Option<Hit> {
        projection::hit_frame_strip(&self.read().data, x, width, start_index, visible_count)
    }

    pub fn get_frame_detail(&self, frame_id: String) -> Vec<DetailField> {
        frame_inspection::get_frame_detail(self, frame_id)
    }

    pub fn get_frame_summary(&self, frame_id: String, hide_zero: bool) -> Option<FrameSummary> {
        frame_inspection::get_frame_summary(self, frame_id, hide_zero)
    }

    pub fn get_frame_group_fields(
        &self,
        frame_id: String,
        group: u32,
        search: String,
        hide_zero: bool,
    ) -> Vec<DetailField> {
        frame_inspection::get_frame_group_fields(self, frame_id, group, search, hide_zero)
    }

    pub fn get_frame_js_fields(&self, frame_id: String) -> Vec<DetailField> {
        frame_inspection::get_frame_js_fields(self, frame_id)
    }

    pub fn frame_phase_table(&self, frame: String) -> Vec<DetailField> {
        frame_inspection::frame_phase_table(self, frame)
    }

    pub fn frame_span_json(&self, frame: String, span: String) -> Option<String> {
        frame_inspection::frame_span_json(self, frame, span)
    }

    pub fn frame_json(&self, id: String) -> String {
        frame_inspection::frame_json(self, id)
    }

    pub fn diff_frames(&self, baseline: String, current: String) -> Vec<DetailField> {
        frame_inspection::diff_frames(self, baseline, current)
    }

    pub fn step_problem_frame(
        &self,
        frame_id: Option<String>,
        direction: f64,
        kind: String,
    ) -> Option<String> {
        frame_inspection::step_problem_frame(self, frame_id, direction, kind)
    }

    pub fn frame_revision(&self, frame_id: String) -> Option<String> {
        frame_inspection::frame_revision(self, frame_id)
    }

    pub fn frame_context(&self, frame_id: String) -> Vec<Row> {
        frame_inspection::frame_context(self, frame_id)
    }

    pub fn frame_near_time(&self, time: f64) -> Option<String> {
        frame_inspection::frame_near_time(self, time)
    }

    pub fn locate_frame(&self, id: String) -> Option<u32> {
        frame_inspection::locate_frame(self, id)
    }

    pub fn frame_at(&self, index: u32) -> Option<String> {
        frame_inspection::frame_at(self, index)
    }

    pub fn step_frame(&self, frame_id: Option<String>, direction: f64) -> Option<String> {
        frame_inspection::step_frame(self, frame_id, direction)
    }

    pub fn worst_frame(&self) -> Option<String> {
        frame_inspection::worst_frame(self)
    }

    pub fn compare_frame_range(
        &self,
        start: String,
        end: String,
    ) -> Result<FrameComparison, DesktopError> {
        frame_inspection::compare_frame_range(self, start, end)
    }

    pub fn project_frame_gantt(
        &self,
        frame_id: String,
        width: f64,
        height: f64,
        start: f64,
        end: f64,
    ) -> ProjectedCanvas {
        frame_inspection::project_frame_gantt(self, frame_id, width, height, start, end)
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "the viewport projection export takes canvas coordinates and selected records"
    )]
    pub fn hit_test_frame_gantt(
        &self,
        frame_id: String,
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        start: f64,
        end: f64,
    ) -> Option<Hit> {
        frame_inspection::hit_test_frame_gantt(self, frame_id, x, y, width, height, start, end)
    }

    pub async fn trace_start(
        &self,
        detail: String,
        gpu: bool,
        js_sampling: bool,
    ) -> Result<String, DesktopError> {
        trace::trace_start(self, detail, gpu, js_sampling).await
    }

    pub async fn trace_stop(&self) -> Result<(), DesktopError> {
        trace::trace_stop(self).await
    }

    pub fn capture_summary(&self, offset: u32, limit: u32) -> RowSlice {
        trace::capture_summary(self, offset, limit)
    }

    pub fn capture_detail(&self) -> Vec<DetailField> {
        trace::capture_detail(self)
    }

    pub fn capture_contains(&self, frame_id: String) -> bool {
        trace::capture_contains(self, frame_id)
    }

    pub async fn load_frame_spans(
        &self,
        capture_id: String,
        frame_id: String,
    ) -> Result<(), DesktopError> {
        trace::load_frame_spans(self, capture_id, frame_id).await
    }

    pub fn frame_span_capture(&self, frame_id: String) -> Option<String> {
        trace::frame_span_capture(self, frame_id)
    }

    pub fn omitted_spans(&self, frame_id: String) -> f64 {
        trace::omitted_spans(self, frame_id)
    }

    pub async fn stage_pftrace_export(&self, capture_id: String) -> Result<String, DesktopError> {
        trace::stage_pftrace_export(self, capture_id).await
    }

    pub async fn open_in_perfetto(&self, capture_id: String) -> Result<(), DesktopError> {
        trace::open_in_perfetto(self, capture_id).await
    }

    pub async fn refresh_view_snapshot(&self, max_nodes: u32) -> Result<(), DesktopError> {
        view::refresh_view_snapshot(self, max_nodes).await
    }

    pub fn query_view_tree(
        &self,
        expanded: Vec<String>,
        query: String,
        path: String,
        offset: u32,
        limit: u32,
    ) -> RowSlice {
        view::query_view_tree(self, expanded, query, path, offset, limit)
    }

    pub fn view_ancestors(&self, node: String) -> Vec<String> {
        self.read().data.view.ancestors(&node)
    }

    pub fn locate_view(&self, node: String, expanded: Vec<String>) -> Option<u32> {
        let state = self.read();
        state.data.view.position(&node, expanded)
    }

    pub fn view_node_json(&self, node: String, section: Option<String>) -> Option<String> {
        let detail = self.read().data.view.detail(&node)?;
        serde_json::to_string_pretty(section.as_deref().map_or(&detail, |key| &detail[key])).ok()
    }

    pub fn get_view_node_detail(&self, node: String) -> Vec<DetailField> {
        view::get_view_node_detail(self, node)
    }

    pub fn node_source(&self, node: String) -> Vec<DetailField> {
        view::node_source(self, node)
    }

    pub fn node_frames(&self, node: String) -> Vec<String> {
        view::node_frames(self, node)
    }

    pub async fn load_frame_repaints(&self, frame_id: String) -> Result<(), DesktopError> {
        view::load_frame_repaints(self, frame_id).await
    }

    pub fn query_frame_repaints(
        &self,
        frame_id: String,
        path: String,
        sort: String,
        offset: u32,
        limit: u32,
    ) -> Result<RowSlice, DesktopError> {
        view::query_frame_repaints(self, frame_id, path, sort, offset, limit)
    }

    pub fn frame_repaint_summary(&self, frame_id: String) -> Vec<DetailField> {
        view::frame_repaint_summary(self, frame_id)
    }

    pub async fn refresh_repaint_leaderboard(&self, limit: u32) -> Result<(), DesktopError> {
        view::refresh_repaint_leaderboard(self, limit).await
    }

    pub async fn refresh_layout_issues(&self, inspect: bool) -> Result<(), DesktopError> {
        view::refresh_layout_issues(self, inspect).await
    }

    pub async fn load_layer_tree(&self, frame_id: Option<String>) -> Result<(), DesktopError> {
        view::load_layer_tree(self, frame_id).await
    }

    pub fn query_view_inspection(&self, mode: String, offset: u32, limit: u32) -> RowSlice {
        view::query_view_inspection(self, mode, offset, limit)
    }

    pub fn view_inspection_detail(&self, mode: String, key: String) -> Vec<DetailField> {
        view::view_inspection_detail(self, mode, key)
    }

    pub async fn set_overlay(&self, config: Overlay) -> Result<(), DesktopError> {
        view::set_overlay(self, config).await
    }

    pub async fn refresh_js_runtime(&self) -> Result<(), DesktopError> {
        runtime::refresh_js_runtime(self).await
    }

    pub async fn run_js_gc(&self) -> Result<Vec<DetailField>, DesktopError> {
        runtime::run_js_gc(self).await
    }

    pub fn query_gc_history(&self) -> Vec<Row> {
        runtime::query_gc_history(self)
    }

    pub fn gc_detail(&self, index: u32) -> Vec<DetailField> {
        runtime::gc_detail(self, index)
    }

    pub async fn set_js_sampler(
        &self,
        enabled: bool,
        interval_us: u32,
        max_depth: u32,
        max_samples: u32,
    ) -> Result<(), DesktopError> {
        runtime::set_js_sampler(self, enabled, interval_us, max_depth, max_samples).await
    }

    pub fn js_memory_detail(&self) -> Vec<DetailField> {
        fields(&self.read().data.memory)
    }

    pub fn js_resource_detail(&self) -> Vec<DetailField> {
        runtime::js_resource_detail(self)
    }

    pub fn query_timers(&self, offset: u32, limit: u32) -> RowSlice {
        runtime::query_timers(self, offset, limit)
    }

    pub fn heap_sample(&self, time: Option<f64>) -> Vec<f64> {
        runtime::heap_sample(self, time)
    }

    pub fn project_js_memory_chart(
        &self,
        width: f64,
        height: f64,
        start: f64,
        end: f64,
    ) -> ProjectedCanvas {
        projection::heap(&self.read().data, width, height, start, end)
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "the viewport projection export takes canvas coordinates and selected records"
    )]
    pub async fn project_flamegraph(
        &self,
        width: f64,
        height: f64,
        frame_id: Option<String>,
        zoom: u32,
        search: String,
        start: f64,
        end: f64,
    ) -> Result<ProjectedCanvas, DesktopError> {
        runtime::project_flamegraph(self, width, height, frame_id, zoom, search, start, end).await
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "the viewport projection export takes canvas coordinates and selected records"
    )]
    pub async fn hit_test_flamegraph(
        &self,
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        frame_id: Option<String>,
        zoom: u32,
        search: String,
        start: f64,
        end: f64,
    ) -> Result<Option<Hit>, DesktopError> {
        profile::hit_test_flamegraph(
            self, x, y, width, height, frame_id, zoom, search, start, end,
        )
        .await
    }

    pub async fn profile_breadcrumbs(
        &self,
        frame: Option<String>,
        identity: u32,
    ) -> Result<Vec<Row>, DesktopError> {
        profile::profile_breadcrumbs(self, frame, identity).await
    }

    pub async fn search_profile(
        &self,
        frame: Option<String>,
        search: String,
        after: u32,
        direction: i32,
    ) -> Result<Option<Hit>, DesktopError> {
        profile::search_profile(self, frame, search, after, direction).await
    }

    pub async fn query_profile_table(
        &self,
        mode: String,
        search: String,
        frame_id: Option<String>,
        offset: u32,
        limit: u32,
    ) -> Result<RowSlice, DesktopError> {
        profile::query_profile_table(self, mode, search, frame_id, offset, limit).await
    }

    pub async fn eval_console(&self, source: String) -> Result<String, DesktopError> {
        let (_, reply) = self.rpc("js.eval", json!({"source": source})).await?;
        Ok(string(&reply.json(None)?, "result").to_owned())
    }

    pub async fn stage_console_export(
        &self,
        format: String,
        errors: bool,
    ) -> Result<String, DesktopError> {
        runtime::stage_console_export(self, format, errors).await
    }

    pub fn console_entry_json(&self, key: String, error: bool) -> Option<String> {
        runtime::console_entry_json(self, key, error)
    }

    pub fn load_preferences(&self) -> Result<String, DesktopError> {
        runtime::load_preferences(self)
    }

    pub fn save_preferences(&self, text: String) -> Result<(), DesktopError> {
        runtime::save_preferences(self, text)
    }

    pub fn query_logs_slice(
        &self,
        level: String,
        source: String,
        search: String,
        frame: String,
        offset: u32,
        limit: u32,
    ) -> RowSlice {
        runtime::query_logs_slice(self, level, source, search, frame, offset, limit)
    }

    pub fn query_errors_slice(
        &self,
        search: String,
        source: String,
        frame: String,
        offset: u32,
        limit: u32,
    ) -> RowSlice {
        runtime::query_errors_slice(self, search, source, frame, offset, limit)
    }

    pub fn console_detail(&self, key: String, error: bool, raw: bool) -> Vec<DetailField> {
        runtime::console_detail(self, key, error, raw)
    }

    pub fn console_stack(&self, key: String, raw: bool) -> Option<String> {
        runtime::console_stack(self, key, raw)
    }

    pub fn query_network_slice(
        &self,
        query: String,
        kind: String,
        status: String,
        sort: String,
        offset: u32,
        limit: u32,
    ) -> NetworkSlice {
        network_inspection::query_network_slice(self, query, kind, status, sort, offset, limit)
    }

    pub fn get_network_detail(&self, token: String, section: String) -> Vec<DetailField> {
        network_inspection::get_network_detail(self, token, section)
    }

    pub fn query_redirects(&self, token: String, offset: u32, limit: u32) -> RowSlice {
        network_inspection::query_redirects(self, token, offset, limit)
    }

    pub fn project_network_waterfall(
        &self,
        token: String,
        hop: Option<u32>,
        width: f64,
        height: f64,
    ) -> ProjectedCanvas {
        network_inspection::project_network_waterfall(self, token, hop, width, height)
    }

    pub fn hit_test_network_waterfall(
        &self,
        token: String,
        hop: Option<u32>,
        x: f64,
        y: f64,
        width: f64,
        height: f64,
    ) -> Option<Hit> {
        network_inspection::hit_test_network_waterfall(self, token, hop, x, y, width, height)
    }

    pub async fn fetch_network_body(
        &self,
        token: String,
        side: String,
    ) -> Result<BodySummary, DesktopError> {
        network_inspection::fetch_network_body(self, token, side).await
    }

    pub fn release_body_image(&self, source: String) {
        network_inspection::release_body_image(self, source)
    }

    pub fn query_body_rows(
        &self,
        token: String,
        side: String,
        hex: bool,
        offset: u32,
        limit: u32,
    ) -> Result<RowSlice, DesktopError> {
        network_inspection::query_body_rows(self, token, side, hex, offset, limit)
    }

    pub async fn copy_json_node(
        &self,
        token: String,
        side: String,
        index: u32,
        path: bool,
    ) -> Result<String, DesktopError> {
        network_inspection::copy_json_node(self, token, side, index, path).await
    }

    pub fn read_body_chunk(
        &self,
        token: String,
        side: String,
        offset: u32,
        limit: u32,
        hex: bool,
    ) -> Result<String, DesktopError> {
        network_inspection::read_body_chunk(self, token, side, offset, limit, hex)
    }

    pub async fn copy_body_text(
        &self,
        token: String,
        side: String,
    ) -> Result<String, DesktopError> {
        network_inspection::copy_body_text(self, token, side).await
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "the exported query passes the body identity, search and page bounds"
    )]
    pub fn query_json_rows(
        &self,
        token: String,
        side: String,
        expanded: Vec<u32>,
        all: bool,
        search: String,
        offset: u32,
        limit: u32,
    ) -> Result<RowSlice, DesktopError> {
        network_inspection::query_json_rows(self, token, side, expanded, all, search, offset, limit)
    }

    pub async fn refresh_ws_frames(&self, token: String) -> Result<(), DesktopError> {
        network_inspection::refresh_ws_frames(self, token).await
    }

    pub fn query_ws_frames(
        &self,
        token: String,
        direction: String,
        search: String,
        offset: u32,
        limit: u32,
    ) -> Result<RowSlice, DesktopError> {
        network_inspection::query_ws_frames(self, token, direction, search, offset, limit)
    }

    pub fn format_fetch(&self, token: String) -> Result<String, DesktopError> {
        network_inspection::format_fetch(self, token)
    }

    pub async fn stage_har_export(&self, origin: f64) -> Result<String, DesktopError> {
        network_inspection::stage_har_export(self, origin).await
    }

    pub fn format_curl(&self, token: String) -> Result<String, DesktopError> {
        network_inspection::format_curl(self, token)
    }

    pub fn overview_window_start(&self, track: u32) -> Option<f64> {
        projection::overview_start(&self.read().data, track)
    }

    pub fn overview_window_end(&self, track: u32) -> f64 {
        projection::overview_end(&self.read().data, track)
    }

    pub fn project_overview_track(
        &self,
        track: u32,
        width: f64,
        height: f64,
        start_ms: f64,
        end_ms: f64,
    ) -> Option<ProjectedCanvas> {
        projection::overview_track(&self.read().data, track, width, height, start_ms, end_ms)
    }

    pub fn get_live_audits(&self) -> Vec<Finding> {
        self.read().findings.clone()
    }

    pub fn audit_evidence(&self, finding: String) -> Vec<Row> {
        analyzer::audits::evidence(&self.read().data, &finding)
    }

    pub fn project_resource_track(
        &self,
        track: u32,
        width: f64,
        height: f64,
        start: f64,
        end: f64,
    ) -> Option<ProjectedCanvas> {
        projection::resource_track(&self.read().data, track, width, height, start, end)
    }

    pub fn track_readings(
        &self,
        overview: bool,
        track: u32,
        time: f64,
        start: f64,
        end: f64,
    ) -> Vec<TrackReading> {
        projection::read_tracks(&self.read().data, overview, track, time, start, end)
    }

    pub fn resource_detail(&self) -> Vec<DetailField> {
        overview::resource_detail(self)
    }

    pub fn project_bundle_treemap(
        &self,
        width: f64,
        height: f64,
        path: Vec<String>,
        metric: String,
    ) -> ProjectedCanvas {
        overview::project_bundle_treemap(self, width, height, path, metric)
    }

    pub fn hit_test_bundle_treemap(
        &self,
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        path: Vec<String>,
        metric: String,
    ) -> Option<Hit> {
        overview::hit_test_bundle_treemap(self, x, y, width, height, path, metric)
    }

    pub fn bundle_summary(&self) -> Vec<DetailField> {
        overview::bundle_summary(self)
    }

    pub fn query_bundle_rows(&self, assets: bool, offset: u32, limit: u32) -> RowSlice {
        overview::query_bundle_rows(self, assets, offset, limit)
    }

    pub async fn compare_recordings(
        &self,
        baseline: String,
        candidate: String,
    ) -> Result<Vec<Row>, DesktopError> {
        artifact::compare_recordings(self, baseline, candidate).await
    }

    pub async fn import_artifact(
        &self,
        relative_path: String,
    ) -> Result<ArtifactSummary, DesktopError> {
        artifact::import_artifact(self, relative_path).await
    }

    pub async fn stage_session_export(
        &self,
        format: Option<String>,
    ) -> Result<String, DesktopError> {
        artifact::stage_session_export(self, format).await
    }

    pub async fn remove_staged(&self, relative: String) -> Result<(), DesktopError> {
        artifact::remove_staged(self, relative).await
    }

    pub async fn open_source_in_editor(
        &self,
        path: String,
        line: u32,
        column: u32,
        editor: String,
    ) -> Result<(), DesktopError> {
        artifact::open_source_in_editor(self, path, line, column, editor).await
    }
}

pub fn register(registrar: &mut PluginRegistrar) {
    registrar.add(Desktop::plugin());
}
