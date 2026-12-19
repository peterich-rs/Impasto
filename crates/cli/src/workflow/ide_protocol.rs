//! Versioned NDJSON machine protocol for IDE integrations and `impasto daemon`.

use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const IDE_PROTOCOL_VERSION: u32 = 1;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "event",
    content = "params",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum IdeEvent {
    Connected {
        protocol_version: u32,
        cli_version: String,
    },
    DeviceAdded {
        id: String,
        platform: String,
        name: String,
    },
    DeviceRemoved {
        id: String,
    },
    BuildStage {
        stage: String,
        status: String,
        elapsed_ms: Option<u64>,
    },
    Diagnostic {
        severity: String,
        file: Option<String>,
        message: String,
    },
    AppStarted {
        app_id: String,
        platform: String,
        artifact: PathBuf,
    },
    HotReload {
        revision: u64,
        tier: String,
        apply_ms: u64,
    },
    HotRestart {
        revision: u64,
        reason: String,
    },
    AppStopped {
        exit_code: Option<i32>,
    },
    TaskCancelled {
        id: String,
    },
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DaemonRequest {
    pub id: Value,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DaemonResponse {
    pub id: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Thread-safe NDJSON emitter for `IdeEvent` frames.
#[derive(Clone)]
pub struct MachineSink {
    writer: Option<Arc<Mutex<Box<dyn Write + Send>>>>,
}

impl MachineSink {
    pub fn disabled() -> Self {
        Self { writer: None }
    }

    pub fn stdout() -> Self {
        Self::writer(io::stdout())
    }

    pub fn writer<W: Write + Send + 'static>(writer: W) -> Self {
        Self {
            writer: Some(Arc::new(Mutex::new(Box::new(writer)))),
        }
    }

    pub fn emit(&self, event: &IdeEvent) {
        let Some(writer) = &self.writer else {
            return;
        };
        let Ok(line) = serde_json::to_string(event) else {
            return;
        };
        let mut guard = writer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _ = writeln!(guard, "{line}");
        let _ = guard.flush();
    }
}

pub(crate) fn run_daemon() -> Result<()> {
    run_daemon_io(io::stdin().lock(), io::stdout().lock())
}

pub fn run_daemon_io<R: BufRead, W: Write>(reader: R, mut writer: W) -> Result<()> {
    write_ndjson(
        &mut writer,
        &IdeEvent::Connected {
            protocol_version: IDE_PROTOCOL_VERSION,
            cli_version: env!("CARGO_PKG_VERSION").to_owned(),
        },
    )?;

    for line in reader.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let request: DaemonRequest = match serde_json::from_str(&line) {
            Ok(request) => request,
            Err(error) => {
                write_ndjson(
                    &mut writer,
                    &DaemonResponse {
                        id: Value::Null,
                        result: None,
                        error: Some(format!("Invalid daemon request: {error}")),
                    },
                )?;
                continue;
            }
        };

        let _ = &request.params;
        match request.method.as_str() {
            "daemon.ping" => {
                write_ndjson(
                    &mut writer,
                    &DaemonResponse {
                        id: request.id,
                        result: Some(json!({ "pong": true })),
                        error: None,
                    },
                )?;
            }
            "daemon.version" => {
                write_ndjson(
                    &mut writer,
                    &DaemonResponse {
                        id: request.id,
                        result: Some(json!({
                            "protocolVersion": IDE_PROTOCOL_VERSION,
                            "cliVersion": env!("CARGO_PKG_VERSION"),
                        })),
                        error: None,
                    },
                )?;
            }
            "device.list" => {
                let devices = discover_devices();
                write_ndjson(
                    &mut writer,
                    &DaemonResponse {
                        id: request.id,
                        result: Some(Value::Array(devices)),
                        error: None,
                    },
                )?;
            }
            "daemon.shutdown" => {
                write_ndjson(
                    &mut writer,
                    &DaemonResponse {
                        id: request.id,
                        result: Some(json!({ "ok": true })),
                        error: None,
                    },
                )?;
                break;
            }
            other => {
                write_ndjson(
                    &mut writer,
                    &DaemonResponse {
                        id: request.id,
                        result: None,
                        error: Some(format!("Unknown method: {other}")),
                    },
                )?;
            }
        }
    }
    Ok(())
}

fn write_ndjson<W: Write, T: Serialize>(writer: &mut W, value: &T) -> Result<()> {
    let line = serde_json::to_string(value)?;
    writeln!(writer, "{line}")?;
    writer.flush()?;
    Ok(())
}

fn discover_devices() -> Vec<Value> {
    let mut out = Vec::new();
    if cfg!(target_os = "macos") {
        out.push(json!({
            "id": "macos",
            "platform": "macos",
            "name": "macOS (local)",
            "state": "available",
        }));
    }
    if let Ok(android_devices) = crate::platforms::devices::android() {
        for device in android_devices {
            out.push(json!({
                "id": device.serial,
                "platform": "android",
                "name": device.model,
                "state": device.state,
            }));
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(simulators) = crate::platforms::ios::simulators() {
            for sim in simulators {
                out.push(json!({
                    "id": format!("ios:{}", sim.udid),
                    "platform": "ios-simulator",
                    "name": sim.name,
                    "state": sim.state,
                }));
            }
        }
        if let Ok(physical) = crate::platforms::ios::physical_devices() {
            for dev in physical {
                let id = if dev.udid.is_empty() {
                    &dev.identifier
                } else {
                    &dev.udid
                };
                out.push(json!({
                    "id": format!("ios:{id}"),
                    "platform": "ios",
                    "name": dev.name,
                    "state": "connected",
                }));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn emits_camel_case_ndjson_events() -> Result<()> {
        let buffer = Arc::new(Mutex::new(Vec::<u8>::new()));
        struct SharedVec(Arc<Mutex<Vec<u8>>>);
        impl Write for SharedVec {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                self.0
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .write(buf)
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let sink = MachineSink::writer(SharedVec(Arc::clone(&buffer)));
        sink.emit(&IdeEvent::Connected {
            protocol_version: IDE_PROTOCOL_VERSION,
            cli_version: "0.1.0".to_owned(),
        });
        sink.emit(&IdeEvent::HotReload {
            revision: 7,
            tier: "hmr".to_owned(),
            apply_ms: 12,
        });
        sink.emit(&IdeEvent::AppStopped { exit_code: Some(0) });

        let text = String::from_utf8(
            buffer
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone(),
        )?;
        let lines: Vec<Value> = text
            .lines()
            .map(serde_json::from_str)
            .collect::<std::result::Result<_, _>>()?;
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0]["event"], "connected");
        assert_eq!(lines[0]["params"]["protocolVersion"], IDE_PROTOCOL_VERSION);
        assert_eq!(lines[0]["params"]["cliVersion"], "0.1.0");
        assert_eq!(lines[1]["event"], "hotReload");
        assert_eq!(lines[1]["params"]["revision"], 7);
        assert_eq!(lines[1]["params"]["tier"], "hmr");
        assert_eq!(lines[1]["params"]["applyMs"], 12);
        assert_eq!(lines[2]["event"], "appStopped");
        assert_eq!(lines[2]["params"]["exitCode"], 0);

        let decoded: IdeEvent = serde_json::from_value(lines[1].clone())?;
        assert_eq!(
            decoded,
            IdeEvent::HotReload {
                revision: 7,
                tier: "hmr".to_owned(),
                apply_ms: 12,
            }
        );
        Ok(())
    }

    #[test]
    fn daemon_io_handles_ping_version_device_list_unknown_and_shutdown() -> Result<()> {
        let input = [
            r#"{"id":1,"method":"daemon.ping"}"#,
            r#"{"id":"v","method":"daemon.version"}"#,
            r#"{"id":2,"method":"device.list"}"#,
            r#"{"id":3,"method":"does.not.exist"}"#,
            r#"not-json"#,
            r#"{"id":4,"method":"daemon.shutdown"}"#,
            r#"{"id":5,"method":"daemon.ping"}"#,
        ]
        .join("\n");
        let mut output = Vec::new();
        run_daemon_io(Cursor::new(input), &mut output)?;

        let text = String::from_utf8(output)?;
        let frames: Vec<Value> = text
            .lines()
            .map(serde_json::from_str)
            .collect::<std::result::Result<_, _>>()?;
        // Connected + ping + version + device.list + unknown + invalid + shutdown = 7 frames
        // Request 5 after shutdown must not be processed.
        assert_eq!(frames.len(), 7);
        assert_eq!(frames[0]["event"], "connected");
        assert_eq!(frames[0]["params"]["protocolVersion"], IDE_PROTOCOL_VERSION);

        assert_eq!(frames[1]["id"], 1);
        assert_eq!(frames[1]["result"]["pong"], true);
        assert!(frames[1].get("error").is_none());

        assert_eq!(frames[2]["id"], "v");
        assert_eq!(frames[2]["result"]["protocolVersion"], IDE_PROTOCOL_VERSION);

        assert_eq!(frames[3]["id"], 2);
        assert!(frames[3]["result"].is_array());

        assert_eq!(frames[4]["id"], 3);
        assert!(
            frames[4]["error"]
                .as_str()
                .unwrap()
                .contains("Unknown method")
        );

        assert!(frames[5]["id"].is_null());
        assert!(
            frames[5]["error"]
                .as_str()
                .unwrap()
                .contains("Invalid daemon request")
        );

        assert_eq!(frames[6]["id"], 4);
        assert_eq!(frames[6]["result"]["ok"], true);
        Ok(())
    }
}
