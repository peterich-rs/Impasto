use std::sync::Arc;
use std::time::Duration;

use crate::diagnostics::devtools_protocol::{
    BinaryEnvelopeHeader, BinaryMsgType, PROTOCOL_VERSION,
};
use crate::raster::{GpuFrameTiming, GpuSample, GpuTimingStatus, GpuTimingUpdate};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

use super::ui_rpc::ui_reply;
use super::{Agent, Config, Server, listen};
use crate::host::diagnostics::DiagnosticsStore;

type Client = WebSocketStream<MaybeTlsStream<TcpStream>>;
const TOKEN: &str = "0123456789abcdef0123456789abcdef";

fn test_agent(token: Arc<str>, hub: &Arc<DiagnosticsStore>) -> Arc<Agent> {
    Arc::new(Agent {
        token,
        hub: Arc::clone(hub),
        ui: None,
        name: "Example".to_owned(),
        os: String::new(),
        console_eval: false,
    })
}

async fn read_message(socket: &mut Client) -> Message {
    timeout(Duration::from_secs(2), socket.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap()
}

async fn read(socket: &mut Client) -> Value {
    let message = read_message(socket).await;
    serde_json::from_str(message.to_text().unwrap()).unwrap()
}

async fn call(socket: &mut Client, id: u64, method: &str, params: Value) -> Value {
    socket
        .send(Message::Text(
            json!({
                "jsonrpc": "2.0", "id": id, "method": method, "params": params
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
    loop {
        let value = read(socket).await;
        if value["id"] == id {
            return value;
        }
    }
}

async fn call_binary(
    socket: &mut Client,
    id: u64,
    method: &str,
    params: Value,
) -> (BinaryEnvelopeHeader, Vec<u8>) {
    socket
        .send(Message::Text(
            json!({
                "jsonrpc": "2.0", "id": id, "method": method, "params": params
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
    loop {
        if let Message::Binary(bytes) = read_message(socket).await {
            let (header, payload) = BinaryEnvelopeHeader::decode(&bytes).unwrap();
            if header.request_id == id {
                return (header, payload.to_vec());
            }
        }
    }
}

#[test]
fn batches_channels_with_independent_resets_and_returns_binary_replies() {
    let runtime = crate::host::WorkerPool::new().unwrap();
    runtime.handle().block_on(async {
        let hub = Arc::new(DiagnosticsStore::new());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let url = format!("ws://{addr}/devtools");
        let _server = Server {
            addr,
            task: tokio::spawn(listen(listener, test_agent(TOKEN.into(), &hub))),
            _registration: None,
        };
        let (mut client, _) = connect_async(&url).await.unwrap();
        let auth = call(
            &mut client,
            1,
            "authenticate",
            json!({"version": PROTOCOL_VERSION, "token": TOKEN}),
        )
        .await;
        assert_eq!(auth["result"]["session"]["app_name"], "Example");
        let initial = call(
            &mut client,
            2,
            "subscribe",
            json!({
                "channels": ["frames", "errors"],
                "cursors": {"frames": 0, "errors": 123}
            }),
        )
        .await;
        assert_eq!(initial["result"]["frames"]["reset"], false);
        assert!(initial["result"]["frames"]["sampled_at_ms"].is_number());
        assert_eq!(initial["result"]["errors"]["reset"], true);
        hub.push_frame(crate::host::diagnostics::FrameSample {
            number: 42,
            ..Default::default()
        });
        hub.error("test", "failure", None, Some(42));
        let batch = read(&mut client).await;
        assert_eq!(batch["method"], "stream.batch");
        assert_eq!(batch["params"]["frames"]["entries"][0]["id"], 42);
        assert_eq!(batch["params"]["errors"]["entries"][0]["frame"], 42);

        let (tx, rx) = tokio::sync::oneshot::channel();
        tx.send(Ok(b"[]".to_vec())).unwrap();
        let reply = ui_reply(17, Some(BinaryMsgType::ViewSnapshot), rx).await;
        let bytes = reply.into_data();
        let (header, payload) = BinaryEnvelopeHeader::decode(&bytes).unwrap();
        assert_eq!(header.request_id, 17);
        assert_eq!(payload, b"[]");
        let (tx, rx) = tokio::sync::oneshot::channel();
        drop(tx);
        let reply = ui_reply(18, None, rx).await;
        let reply: Value = serde_json::from_str(reply.to_text().unwrap()).unwrap();
        assert_eq!(reply["error"]["code"], -32004);
    });
}

#[test]
fn subscription_backfills_gpu_and_exports_a_trace() {
    let _capture = crate::host::diagnostics::store::CAPTURE_TEST_LOCK
        .lock()
        .unwrap();
    let runtime = crate::host::WorkerPool::new().unwrap();
    runtime.handle().block_on(async {
        let hub = Arc::new(DiagnosticsStore::new());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let url = format!("ws://{addr}/devtools");
        let config = Config::parse("8765", TOKEN).unwrap();
        let server = Server {
            addr,
            task: tokio::spawn(listen(listener, test_agent(config.token, &hub))),
            _registration: None,
        };
        let (mut incompatible, _) = connect_async(&url).await.unwrap();
        let denied = call(
            &mut incompatible,
            1,
            "authenticate",
            json!({ "token": TOKEN, "version": 99 }),
        )
        .await;
        assert_eq!(denied["error"]["code"], -32001);
        drop(incompatible);

        let (mut client, _) = connect_async(&url).await.unwrap();
        let auth = call(
            &mut client,
            2,
            "authenticate",
            json!({ "token": TOKEN, "version": PROTOCOL_VERSION }),
        )
        .await;
        assert_eq!(auth["result"]["version"], PROTOCOL_VERSION);
        hub.push_frame(crate::host::diagnostics::FrameSample {
            number: 42,
            gpu: GpuSample {
                frame_id: 42,
                device_generation: 7,
                status: GpuTimingStatus::Pending,
            },
            ..Default::default()
        });
        let reply = call(
            &mut client,
            3,
            "subscribe",
            json!({ "channels": ["frames"] }),
        )
        .await;
        assert_eq!(
            reply["result"]["frames"]["entries"][0]["gpu"]["state"],
            "pending"
        );
        let revision = reply["result"]["frames"]["revision"].as_u64().unwrap();
        hub.patch_gpu_timing(GpuTimingUpdate {
            sample: GpuSample {
                frame_id: 42,
                device_generation: 7,
                status: GpuTimingStatus::Ready,
            },
            timing: Some(GpuFrameTiming {
                clock_start_us: 3.0,
                frame_span_us: 20.0,
                passes_sum_us: 18.0,
                passes: Vec::new(),
            }),
        });
        let update = read(&mut client).await;
        assert_eq!(update["method"], "stream.batch");
        assert_eq!(update["params"]["frames"]["revision"], revision + 1);
        assert_eq!(update["params"]["frames"]["entries"][0]["id"], 42);
        assert_eq!(
            update["params"]["frames"]["entries"][0]["gpu"]["frame_span_us"],
            20.0
        );

        let started = call(&mut client, 4, "trace.start", json!({})).await;
        let capture_id = started["result"]["id"].as_u64().unwrap();
        hub.push_frame(crate::host::diagnostics::FrameSample {
            number: 43,
            schedule: crate::host::diagnostics::telemetry::ScheduleTiming {
                ui_start_ns: crate::host::diagnostics::telemetry::mono_ns(),
                ..Default::default()
            },
            ..Default::default()
        });
        let stopped = call(&mut client, 5, "trace.stop", json!({})).await;
        assert_eq!(stopped["result"]["id"], capture_id);
        assert_eq!(stopped["result"]["frame_ids"], json!([43]));
        let detail = call(
            &mut client,
            6,
            "trace.get_frame_spans",
            json!({ "capture_id": capture_id, "frame_id": 43 }),
        )
        .await;
        assert_eq!(detail["result"]["frame"]["id"], 43);
        let (header, bytes) = call_binary(
            &mut client,
            7,
            "trace.export_pftrace",
            json!({ "capture_id": capture_id }),
        )
        .await;
        assert_eq!(header.msg_type, BinaryMsgType::TraceExport);
        let decoded =
            <crate::host::diagnostics::pftrace::Trace as prost::Message>::decode(&bytes[..])
                .unwrap();
        assert!(!decoded.packet.is_empty());
        assert!(
            decoded
                .packet
                .iter()
                .any(|packet| packet.track_descriptor.is_some())
        );
        assert!(!hub.recording());

        for number in 43..400 {
            hub.push_frame(crate::host::diagnostics::FrameSample {
                number,
                ..Default::default()
            });
        }
        let (mut reconnect, _) = connect_async(&url).await.unwrap();
        call(
            &mut reconnect,
            1,
            "authenticate",
            json!({ "token": TOKEN, "version": PROTOCOL_VERSION }),
        )
        .await;
        let reply = call(
            &mut reconnect,
            2,
            "subscribe",
            json!({ "channels": ["frames"], "cursors": { "frames": revision } }),
        )
        .await;
        assert_eq!(reply["result"]["frames"]["reset"], true);
        let retained = reply["result"]["frames"]["entries"].as_array().unwrap();
        assert_eq!(retained.len(), 240);
        assert_eq!(retained.last().unwrap()["id"], 399);
        drop(server);
    });
}
