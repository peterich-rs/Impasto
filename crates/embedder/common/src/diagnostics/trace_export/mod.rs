//! Pure-Rust Perfetto `.pftrace` protobuf exporter.

mod builder;
mod frames;
mod intern;
mod spans;
#[cfg(test)]
mod tests;

use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::path::PathBuf;

use builder::Builder;

use super::store::TraceCapture;
use super::timeline::FieldValue;

pub(super) const SEQUENCE_ID: u32 = 1;
pub(super) const PROCESS_TRACK_UUID: u64 = 1;
pub(super) const PLATFORM_TRACK_UUID: u64 = 10;
pub(super) const QUEUE_TRACK_UUID: u64 = 11;
pub(super) const FALLBACK_UI_TRACK_UUID: u64 = 12;
pub(super) const FALLBACK_RASTER_TRACK_UUID: u64 = 13;
pub(super) const GPU_SUMMARY_TRACK_UUID: u64 = 20;
pub(super) const COUNTER_TRACK_BASE_UUID: u64 = 100;
pub(super) const FIRST_SPAN_TRACK_UUID: u64 = 1_000;

pub(super) fn encode(capture: &TraceCapture) -> Vec<u8> {
    let mut builder = Builder::new(capture.started_ns);
    let roots = builder.emit_spans(&capture.spans);
    builder.emit_frames(capture, &roots);
    builder.instant(
        PLATFORM_TRACK_UUID,
        capture.stopped_ns,
        "Capture summary",
        &[
            ("capture_id", FieldValue::U64(capture.id)),
            (
                "overwritten_spans",
                FieldValue::U64(capture.span_loss.overwritten),
            ),
            (
                "open_spans_at_stop",
                FieldValue::U64(capture.span_loss.open_at_stop),
            ),
            (
                "producer_limit",
                FieldValue::U64(capture.span_loss.producer_limit),
            ),
            (
                "overwritten_frames",
                FieldValue::U64(capture.overwritten_frames),
            ),
            (
                "unfinished_frames",
                FieldValue::U64(capture.unfinished_frames as u64),
            ),
            ("pending_gpu", FieldValue::U64(capture.pending_gpu() as u64)),
        ],
        (None, None),
    );
    builder.finish()
}

pub(super) fn write(capture: &TraceCapture) -> io::Result<PathBuf> {
    let Some((path, overwrite)) = &capture.destination else {
        return Err(io::Error::other("trace file destination missing"));
    };
    if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "use a .pftrace destination",
        ));
    }
    if let Some(parent) = path.parent().filter(|path| !path.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    let temporary = path.with_file_name(format!(
        ".impasto-{}-{}-{}.pftrace.tmp",
        std::process::id(),
        capture.id,
        capture.started_ns,
    ));
    let mut writer = BufWriter::new(
        File::options()
            .write(true)
            .create_new(true)
            .open(&temporary)?,
    );
    let bytes = encode(capture);
    let written = writer.write_all(&bytes).and_then(|()| writer.flush());
    drop(writer);
    let committed = written.and_then(|()| {
        if *overwrite {
            fs::rename(&temporary, path)
        } else {
            fs::hard_link(&temporary, path)
        }
    });
    let _ = fs::remove_file(&temporary);
    committed?;
    Ok(path.clone())
}
