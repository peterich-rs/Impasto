//! Structured build telemetry recorded during `impasto assemble`.

use std::path::Path;
use std::time::Instant;

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::workflow::plan::write_json_atomic;
use crate::workflow::request::ScriptMode;

pub const TELEMETRY_SCHEMA_VERSION: u32 = 1;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StageRecord {
    pub name: String,
    pub elapsed_ms: u64,
    pub cache_hit: bool,
    pub invalidation_reason: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildTelemetry {
    pub schema_version: u32,
    pub plan_id: String,
    pub assembly_id: Option<String>,
    pub platform: String,
    pub script_mode: ScriptMode,
    pub total_ms: u64,
    pub stages: Vec<StageRecord>,
}

struct ActiveStage {
    name: String,
    started_at: Instant,
}

/// Stateful recorder for sequential assembly stage timings and cache outcomes.
pub struct TelemetryRecorder {
    started_at: Instant,
    plan_id: String,
    assembly_id: Option<String>,
    platform: String,
    script_mode: ScriptMode,
    active_stage: Option<ActiveStage>,
    stages: Vec<StageRecord>,
}

impl TelemetryRecorder {
    pub fn new(platform: impl Into<String>, script_mode: ScriptMode) -> Self {
        Self {
            started_at: Instant::now(),
            plan_id: String::new(),
            assembly_id: None,
            platform: platform.into(),
            script_mode,
            active_stage: None,
            stages: Vec::new(),
        }
    }

    pub fn set_plan_id(&mut self, plan_id: impl Into<String>) {
        self.plan_id = plan_id.into();
    }

    pub fn set_assembly_id(&mut self, assembly_id: impl Into<String>) {
        self.assembly_id = Some(assembly_id.into());
    }

    pub fn start_stage(&mut self, name: impl Into<String>) {
        self.active_stage = Some(ActiveStage {
            name: name.into(),
            started_at: Instant::now(),
        });
    }

    pub fn finish_stage(&mut self, cache_hit: bool, invalidation_reason: Option<String>) {
        let Some(active) = self.active_stage.take() else {
            return;
        };
        let elapsed_ms = duration_ms(active.started_at);
        self.stages.push(StageRecord {
            name: active.name,
            elapsed_ms,
            cache_hit,
            invalidation_reason,
        });
    }

    pub fn snapshot(&self) -> BuildTelemetry {
        BuildTelemetry {
            schema_version: TELEMETRY_SCHEMA_VERSION,
            plan_id: self.plan_id.clone(),
            assembly_id: self.assembly_id.clone(),
            platform: self.platform.clone(),
            script_mode: self.script_mode,
            total_ms: duration_ms(self.started_at),
            stages: self.stages.clone(),
        }
    }

    pub fn finalize(self) -> BuildTelemetry {
        self.snapshot()
    }

    #[allow(dead_code, reason = "public telemetry helper for direct writers")]
    pub fn write_json(&self, path: &Path) -> Result<()> {
        write_json_atomic(path, &self.snapshot())
    }
}

fn duration_ms(started_at: Instant) -> u64 {
    u64::try_from(started_at.elapsed().as_millis()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_stages_and_writes_camel_case_json() -> Result<()> {
        let mut recorder = TelemetryRecorder::new("android", ScriptMode::Release);
        recorder.set_plan_id("android-release-abc123");
        recorder.start_stage("open_plan");
        std::thread::sleep(std::time::Duration::from_millis(2));
        recorder.finish_stage(false, None);

        recorder.set_assembly_id("android-release-def456");
        recorder.start_stage("publish_assembly");
        recorder.finish_stage(true, None);

        recorder.start_stage("compile_native");
        recorder.finish_stage(false, Some("skip_native".to_owned()));

        let dir = tempfile::tempdir()?;
        let out_path = dir.path().join("telemetry.json");
        recorder.write_json(&out_path)?;

        let raw: serde_json::Value = serde_json::from_slice(&std::fs::read(&out_path)?)?;
        assert_eq!(raw["schemaVersion"], TELEMETRY_SCHEMA_VERSION);
        assert_eq!(raw["planId"], "android-release-abc123");
        assert_eq!(raw["assemblyId"], "android-release-def456");
        assert_eq!(raw["platform"], "android");
        assert_eq!(raw["scriptMode"], "release");
        assert!(raw["totalMs"].is_u64());

        let stages = raw["stages"].as_array().expect("stages array");
        assert_eq!(stages.len(), 3);
        assert_eq!(stages[0]["name"], "open_plan");
        assert_eq!(stages[0]["cacheHit"], false);
        assert!(stages[0]["invalidationReason"].is_null());
        assert_eq!(stages[1]["name"], "publish_assembly");
        assert_eq!(stages[1]["cacheHit"], true);
        assert_eq!(stages[2]["name"], "compile_native");
        assert_eq!(stages[2]["cacheHit"], false);
        assert_eq!(stages[2]["invalidationReason"], "skip_native");

        let round_tripped: BuildTelemetry = serde_json::from_value(raw)?;
        let finalized = recorder.finalize();
        assert_eq!(round_tripped.plan_id, finalized.plan_id);
        assert_eq!(round_tripped.assembly_id, finalized.assembly_id);
        assert_eq!(round_tripped.stages, finalized.stages);
        Ok(())
    }

    #[test]
    fn finish_without_start_is_ignored() {
        let mut recorder = TelemetryRecorder::new("macos", ScriptMode::Debug);
        recorder.finish_stage(true, None);
        let report = recorder.finalize();
        assert!(report.stages.is_empty());
    }
}
