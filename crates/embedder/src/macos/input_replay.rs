//! Opt-in stdin JSONL input replay for deterministic macOS host benchmarks (`IMPASTO_INPUT_STDIN=1`).
//!
//! Dispatches real `crate::PlatformCommand::Pointer`, `crate::PlatformCommand::Input`, and `crate::PlatformCommand::LaunchUrl` events through
//! the same `Poster` used by AppKit `ContentView`, avoiding TCC Accessibility scripting while
//! exercising hit-testing, gesture recognition, velocity tracking, scroll physics, and compositing.

use std::io::BufRead;
use std::time::Instant;

use crate::types::InputEvent;
use crate::types::{Buttons, Phase, PointerEvent, PointerId, ScrollPhase};
use crate::{PlatformCommand as Command, Poster};

/// Dedicated synthetic pointer identity so stdin-replayed gestures never collide with physical mouse `PointerId(0)`.
pub const REPLAY_POINTER_ID: PointerId = PointerId(0x7FFF_0001);

pub(crate) fn spawn(poster: Poster) {
    let _ = std::thread::Builder::new()
        .name("impasto-input-replay".into())
        .spawn(move || run_loop(poster));
}

fn run_loop(poster: Poster) {
    let origin = Instant::now();
    let stdin = std::io::stdin();
    for line in stdin.lock().lines() {
        let Ok(raw) = line else {
            break;
        };
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(doc) = serde_json::from_str::<serde_json::Value>(trimmed) else {
            tracing::warn!(target: "impasto::input_replay", "ignoring malformed JSONL input line");
            continue;
        };
        let now_ms = origin.elapsed().as_secs_f64() * 1000.0;
        if let Some(cmd) = parse_command(&doc, now_ms) {
            poster.post(cmd);
        }
    }
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "JSON pointer coordinates and deltas map directly to f32 scene points"
)]
fn to_f32(v: f64) -> f32 {
    v as f32
}

fn parse_command(doc: &serde_json::Value, fallback_ms: f64) -> Option<Command> {
    let kind = doc.get("kind")?.as_str()?;
    let time_ms = doc
        .get("time_ms")
        .and_then(serde_json::Value::as_f64)
        .unwrap_or(fallback_ms);
    let pointer_id = doc
        .get("pointer_id")
        .and_then(serde_json::Value::as_u64)
        .map(PointerId)
        .unwrap_or(REPLAY_POINTER_ID);
    match kind {
        "pointer" => {
            let phase = match doc.get("phase")?.as_str()? {
                "down" => Phase::Down,
                "move" => Phase::Move,
                "up" => Phase::Up,
                "cancel" => Phase::Cancel,
                _ => return None,
            };
            let x = to_f32(doc.get("x")?.as_f64()?);
            let y = to_f32(doc.get("y")?.as_f64()?);
            let mut event = PointerEvent::new(phase, x, y, time_ms);
            event.pointer = pointer_id;
            if matches!(phase, Phase::Up | Phase::Cancel) {
                event.buttons = Buttons::empty();
            }
            Some(crate::PlatformCommand::Pointer(event))
        }
        "wheel" => {
            let x = to_f32(doc.get("x")?.as_f64()?);
            let y = to_f32(doc.get("y")?.as_f64()?);
            let dx = to_f32(
                doc.get("dx")
                    .and_then(serde_json::Value::as_f64)
                    .unwrap_or(0.0),
            );
            let dy = to_f32(
                doc.get("dy")
                    .and_then(serde_json::Value::as_f64)
                    .unwrap_or(0.0),
            );
            let scroll_phase = match doc
                .get("phase")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("discrete")
            {
                "may_begin" => ScrollPhase::MayBegin,
                "began" => ScrollPhase::Began,
                "changed" => ScrollPhase::Changed,
                "ended" => ScrollPhase::Ended,
                "cancelled" => ScrollPhase::Cancelled,
                "momentum_began" => ScrollPhase::MomentumBegan,
                "momentum_changed" => ScrollPhase::MomentumChanged,
                "momentum_ended" => ScrollPhase::MomentumEnded,
                _ => ScrollPhase::Discrete,
            };
            let mut event = PointerEvent::wheel_with_phase(x, y, time_ms, dx, dy, scroll_phase);
            event.pointer = pointer_id;
            Some(crate::PlatformCommand::Pointer(event))
        }
        "text" => {
            let text = doc.get("text")?.as_str()?.to_string();
            let utf16_len = u32::try_from(text.encode_utf16().count()).unwrap_or(u32::MAX);
            Some(crate::PlatformCommand::Input(InputEvent::Replace {
                text,
                start: utf16_len,
                end: utf16_len,
                compose_start: -1,
                compose_end: -1,
            }))
        }
        "url" => {
            let url = doc.get("url")?.as_str()?.to_string();
            Some(crate::PlatformCommand::LaunchUrl(url))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{REPLAY_POINTER_ID, parse_command};
    use crate::types::PointerId;

    #[test]
    fn replayed_pointer_uses_isolated_default_id_and_honors_override() {
        let default_doc = serde_json::json!({
            "kind": "pointer",
            "phase": "down",
            "x": 120.0,
            "y": 80.0,
            "time_ms": 10.0,
        });
        let Some(crate::PlatformCommand::Pointer(ev)) = parse_command(&default_doc, 0.0) else {
            panic!("expected crate::PlatformCommand::Pointer");
        };
        assert_eq!(ev.pointer, REPLAY_POINTER_ID);

        let override_doc = serde_json::json!({
            "kind": "pointer",
            "phase": "move",
            "x": 124.0,
            "y": 84.0,
            "pointer_id": 77,
        });
        let Some(crate::PlatformCommand::Pointer(ev2)) = parse_command(&override_doc, 12.0) else {
            panic!("expected crate::PlatformCommand::Pointer");
        };
        assert_eq!(ev2.pointer, PointerId(77));
    }
}
