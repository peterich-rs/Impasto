//! Development hot-reload and DevTools v2 session query execution for [`super::ScriptCore`].

#[cfg(debug_assertions)]
use embedder::FrameTime;

use super::ScriptCore;
use crate::host::command::DevtoolsQuery;
use crate::host::diagnostics::{remote_runtime, remote_views};
use crate::session::Session;

impl ScriptCore {
    #[cfg(debug_assertions)]
    pub(super) fn apply_development(
        &self,
        session: &mut dyn Session,
        action: embedder::dev_channel::Action,
    ) -> Result<&'static str, String> {
        match action {
            embedder::dev_channel::Action::Source { patch, code } => {
                if patch && session.apply_source_patch(&code)? {
                    return Ok("patched");
                }
                let shaper = Box::new(self.fonts.create_shaper());
                let now = FrameTime::at(self.lane.monotonic_ms());
                session.update_source(&code, shaper, now)?;
                Ok("reloaded")
            }
            embedder::dev_channel::Action::Image(relative) => {
                self.raster.reload_image(relative);
                Ok("image_reloaded")
            }
            embedder::dev_channel::Action::Font { path, bytes } => {
                session.reload_dev_font(&path, bytes)?;
                Ok("font_reloaded")
            }
            embedder::dev_channel::Action::Overlay(overlay) => {
                let _ = session.set_dev_error(overlay);
                Ok("overlay_updated")
            }
        }
    }

    pub(super) fn run_devtools_query(
        &self,
        session: &mut dyn Session,
        query: DevtoolsQuery,
        console_eval: bool,
        should_arm: &mut bool,
    ) -> Result<Vec<u8>, String> {
        let mut value = None;
        let run = |f: &mut dyn FnMut()| {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
        };
        match query {
            DevtoolsQuery::JsMemoryDetail => run(&mut || {
                value = session
                    .js_memory_detail()
                    .map(|detail| remote_runtime::memory(detail).to_string());
            }),
            DevtoolsQuery::JsResources => run(&mut || {
                value = session
                    .js_resources_snapshot()
                    .map(|snapshot| remote_runtime::resources(snapshot).to_string());
            }),
            DevtoolsQuery::JsEval { source } => {
                if !console_eval {
                    return Err("Console evaluation is disabled".to_owned());
                }
                let mut output = Err("Console evaluation interrupted".to_owned());
                run(&mut || output = session.devtools_eval(&source));
                *should_arm = true;
                value = Some(serde_json::json!({ "result": output? }).to_string());
            }
            DevtoolsQuery::JsRunGc => run(&mut || {
                value = session
                    .run_js_gc()
                    .map(|result| remote_runtime::gc(result).to_string());
            }),
            DevtoolsQuery::SetSampler { owner, config } => {
                let mut applied = false;
                run(&mut || applied = session.set_js_sampler_config(config));
                if applied {
                    self.inner
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .sampler_owner = Some(owner);
                }
                return if applied {
                    Ok(b"true".to_vec())
                } else {
                    Err("sampler unavailable".to_owned())
                };
            }
            DevtoolsQuery::ClearSampler { owner } => {
                let cleared = {
                    let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
                    if inner.sampler_owner == Some(owner) {
                        inner.sampler_owner = None;
                        true
                    } else {
                        false
                    }
                };
                if cleared {
                    run(&mut || {
                        session.set_js_sampler_config(crate::session::SamplerConfig::default());
                    });
                }
                return Ok(b"true".to_vec());
            }
            DevtoolsQuery::ViewLayoutIssues => {
                run(&mut || value = session.inspect_layout_issues());
            }
            DevtoolsQuery::ViewSnapshot { max_nodes } => {
                run(&mut || value = session.inspector_snapshot_limited(max_nodes));
            }
            DevtoolsQuery::ViewProbe { x, y } => {
                run(&mut || value = session.inspector_probe(x, y));
            }
            DevtoolsQuery::ViewSetOverlay { owner, config } => {
                let highlight = config
                    .highlight_node
                    .as_deref()
                    .map(str::parse::<u64>)
                    .transpose()
                    .map_err(|_| "invalid highlight node")?
                    .map(crate::NodeId::from_raw);
                run(&mut || {
                    session.set_remote_overlay(crate::session::RemoteOverlayConfig {
                        highlight,
                        pick_mode: config.pick_mode,
                        repaint_rainbow: config.repaint_rainbow,
                        layout_scan: config.layout_scan,
                    });
                });
                self.inner
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .overlay_owner = Some(owner);
                *should_arm = true;
                return Ok(b"true".to_vec());
            }
            DevtoolsQuery::ClearOverlay { owner } => {
                let cleared = {
                    let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
                    if inner.overlay_owner == Some(owner) {
                        inner.overlay_owner = None;
                        true
                    } else {
                        false
                    }
                };
                if cleared {
                    run(&mut || {
                        session.set_remote_overlay(crate::session::RemoteOverlayConfig::default());
                    });
                    *should_arm = true;
                }
                return Ok(b"true".to_vec());
            }
            DevtoolsQuery::ViewRepaintLeaderboard { limit } => {
                run(&mut || {
                    let records = session.repaint_leaderboard(limit);
                    value = Some(remote_views::leaderboard(&records).to_string());
                });
            }
        }
        value
            .map(String::into_bytes)
            .ok_or_else(|| "query unsupported by this session".to_owned())
    }
}
