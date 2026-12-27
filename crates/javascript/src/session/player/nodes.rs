//! Tree-building callbacks used by the Rust VM bindings.

use impasto::ui::input::EventKind;
use impasto::ui::tree::NodeId;

use super::*;

pub(super) fn sweep_detached(host: &Host) {
    if host.commit_pending().is_err() {
        return;
    }
    let released = host.take_node_releases();
    if !released.is_empty() || host.inner().tree.borrow().has_pending_discard() {
        host.enqueue(impasto::ui::tree::ops::Op::SweepDetached { released });
    }
    let _ = host.commit_pending();
}

pub(super) fn gesture_parts(gesture: impasto::ui::tree::Gesture) -> (NodeId, EventKind, f64, f64) {
    match gesture {
        impasto::ui::tree::Gesture::Click(id) => (id, EventKind::Click, 0.0, 0.0),
        impasto::ui::tree::Gesture::Press(id) => (id, EventKind::Press, 0.0, 0.0),
        impasto::ui::tree::Gesture::Release(id) => (id, EventKind::Release, 0.0, 0.0),
        impasto::ui::tree::Gesture::DragBegin(id) => (id, EventKind::DragBegin, 0.0, 0.0),
        impasto::ui::tree::Gesture::DragBy(id, dx, dy) => {
            (id, EventKind::DragBy, f64::from(dx), f64::from(dy))
        }
        impasto::ui::tree::Gesture::DragEnd(id, vx, vy) => {
            (id, EventKind::DragEnd, f64::from(vx), f64::from(vy))
        }
        impasto::ui::tree::Gesture::Focus(id) => (id, EventKind::Focus, 0.0, 0.0),
        impasto::ui::tree::Gesture::Blur(id) => (id, EventKind::Blur, 0.0, 0.0),
        impasto::ui::tree::Gesture::Hover(id) => (id, EventKind::Hover, 0.0, 0.0),
        impasto::ui::tree::Gesture::Leave(id) => (id, EventKind::Leave, 0.0, 0.0),
        impasto::ui::tree::Gesture::Wheel(id, dx, dy) => {
            (id, EventKind::Wheel, f64::from(dx), f64::from(dy))
        }
        impasto::ui::tree::Gesture::SecondaryClick(id) => (id, EventKind::SecondaryClick, 0.0, 0.0),
        impasto::ui::tree::Gesture::Scroll(id, x, y) => {
            (id, EventKind::Scroll, f64::from(x), f64::from(y))
        }
        impasto::ui::tree::Gesture::TextReplaced(id) => (id, EventKind::TextReplaced, 0.0, 0.0),
        impasto::ui::tree::Gesture::ActivateLink { id, link } => {
            (id, EventKind::Link, f64::from(link), 0.0)
        }
        impasto::ui::tree::Gesture::LongPress(id, _) => (id, EventKind::LongPress, 0.0, 0.0),
        impasto::ui::tree::Gesture::DoubleTap(id) => (id, EventKind::DoubleTap, 0.0, 0.0),
        impasto::ui::tree::Gesture::Zoom { id, scale, .. } => {
            (id, EventKind::Zoom, f64::from(scale), 0.0)
        }
        impasto::ui::tree::Gesture::ScrollPhaseChanged { id, .. } => {
            (id, EventKind::ScrollPhase, 0.0, 0.0)
        }
        impasto::ui::tree::Gesture::Swipe { id, vx, vy, .. } => {
            (id, EventKind::Swipe, f64::from(vx), f64::from(vy))
        }
        impasto::ui::tree::Gesture::Rotate {
            id, angle, delta, ..
        } => (id, EventKind::Rotate, f64::from(angle), f64::from(delta)),
    }
}

/// `DragEnd` runs before scroll-phase notices so a handler can replace the spring.
///
/// One node keeps only its latest phase from this pointer.
pub(super) fn dispatch_pointer(
    host: &Host,
    gestures: Vec<impasto::ui::tree::Gesture>,
) -> Result<(), String> {
    let inner = host.inner();
    let notices = inner.tree.borrow_mut().take_scroll_notices();
    let (lead, early) = split_phases(gestures);
    dispatch_gestures(host, lead)?;
    host.commit_pending().map_err(|error| error.to_string())?;
    let mut queued = inner.tree.borrow_mut().take_scroll_notices();
    queued.splice(0..0, notices);
    let (more, late) = split_phases(queued);
    dispatch_gestures(host, more)?;
    let mut phases = early;
    phases.extend(late);
    dispatch_gestures(host, latest_phases(phases))
}

fn split_phases(
    gestures: Vec<impasto::ui::tree::Gesture>,
) -> (
    Vec<impasto::ui::tree::Gesture>,
    Vec<impasto::ui::tree::Gesture>,
) {
    let mut lead = Vec::new();
    let mut phases = Vec::new();
    for gesture in gestures {
        if matches!(
            gesture,
            impasto::ui::tree::Gesture::ScrollPhaseChanged { .. }
        ) {
            phases.push(gesture);
        } else {
            lead.push(gesture);
        }
    }
    (lead, phases)
}

fn latest_phases(phases: Vec<impasto::ui::tree::Gesture>) -> Vec<impasto::ui::tree::Gesture> {
    let mut kept = Vec::new();
    for phase in phases {
        let impasto::ui::tree::Gesture::ScrollPhaseChanged { id, .. } = phase else {
            continue;
        };
        if let Some(slot) = kept.iter_mut().find(|item| {
            matches!(item, impasto::ui::tree::Gesture::ScrollPhaseChanged { id: kept_id, .. } if *kept_id == id)
        }) {
            *slot = phase;
        } else {
            kept.push(phase);
        }
    }
    kept
}

pub(in crate::session::player) fn dispatch_gestures(
    host: &Host,
    gestures: Vec<impasto::ui::tree::Gesture>,
) -> Result<(), String> {
    match dispatch_gesture_list(host, gestures) {
        Ok(()) => Ok(()),
        Err(message) => {
            tracing::error!(target: "impasto::gesture", "{message}");
            Err(message)
        }
    }
}

fn dispatch_gesture_list(
    host: &Host,
    gestures: Vec<impasto::ui::tree::Gesture>,
) -> Result<(), String> {
    let inner = host.inner();
    for gesture in gestures {
        host.commit_pending().map_err(|error| error.to_string())?;
        note_gesture(&inner.marks, &gesture);
        match gesture {
            impasto::ui::tree::Gesture::Focus(id) => {
                dispatch_kind(host, id, EventKind::Focus, 0.0, 0.0)?;
                host.focus_changed()?;
            }
            impasto::ui::tree::Gesture::Blur(id) => {
                dispatch_kind(host, id, EventKind::Blur, 0.0, 0.0)?;
                if inner.tree.borrow().focused().is_none() {
                    host.focus_changed()?;
                }
            }
            // Wheel listeners already ran before the native scroll default action.
            impasto::ui::tree::Gesture::Wheel(..) => continue,
            impasto::ui::tree::Gesture::TextReplaced(id) => {
                let snapshot = inner.tree.borrow().editor_snapshot(id);
                if let Some((_, value)) = snapshot {
                    let unit = |position| i32::try_from(position).unwrap_or(i32::MAX);
                    let (from, to) = value
                        .composing
                        .map_or((-1, -1), |range| (unit(range.start), unit(range.end)));
                    dispatch_input(
                        host,
                        id,
                        EventKind::TextReplaced,
                        Some(&value.text),
                        Some((
                            unit(value.selection.base),
                            unit(value.selection.extent),
                            from,
                            to,
                        )),
                    )?;
                }
                continue;
            }
            impasto::ui::tree::Gesture::ActivateLink { id, link } => {
                dispatch_kind(host, id, EventKind::Link, f64::from(link), 0.0)?;
                continue;
            }
            impasto::ui::tree::Gesture::LongPress(id, sample) => {
                let previous = inner.tree.borrow_mut().set_dispatch_pointer(Some(sample));
                let result = dispatch_kind(host, id, EventKind::LongPress, 0.0, 0.0);
                inner.tree.borrow_mut().set_dispatch_pointer(previous);
                result?;
                continue;
            }
            impasto::ui::tree::Gesture::DragBegin(id) => {
                tracing::debug!(target: "impasto::gesture", kind = "drag-begin", "gesture");
                dispatch_kind(host, id, EventKind::DragBegin, 0.0, 0.0)?;
                continue;
            }
            impasto::ui::tree::Gesture::DragEnd(id, vx, vy) => {
                tracing::debug!(target: "impasto::gesture", kind = "drag-end", "gesture");
                dispatch_kind(host, id, EventKind::DragEnd, f64::from(vx), f64::from(vy))?;
                continue;
            }
            impasto::ui::tree::Gesture::ScrollPhaseChanged {
                id, phase, vx, vy, ..
            } => {
                tracing::debug!(
                    target: "impasto::gesture",
                    phase = phase.name(),
                    "scroll phase"
                );
                host.dispatch_scroll_phase(id.to_raw(), phase, vx, vy)?;
                continue;
            }
            impasto::ui::tree::Gesture::Zoom { id, scale, x, y } => {
                host.dispatch_zoom(id.to_raw(), scale, x, y)?;
            }
            impasto::ui::tree::Gesture::Swipe {
                id,
                direction,
                vx,
                vy,
                pointer,
            } => {
                host.dispatch_swipe(id.to_raw(), direction, vx, vy, pointer)?;
                continue;
            }
            impasto::ui::tree::Gesture::Rotate {
                id,
                angle,
                delta,
                x,
                y,
                phase,
                pointer,
            } => {
                host.dispatch_rotate(id.to_raw(), angle, delta, x, y, phase, pointer)?;
                continue;
            }
            other => {
                let (id, kind, a, b) = gesture_parts(other);
                dispatch_kind(host, id, kind, a, b)?;
            }
        }
    }
    Ok(())
}

fn dispatch_kind(host: &Host, id: NodeId, kind: EventKind, a: f64, b: f64) -> Result<(), String> {
    host.dispatch(id.to_raw(), kind, a, b)
}

pub(super) fn dispatch_text(host: &Host, id: NodeId, text: &str) -> Result<(), String> {
    host.dispatch_input(id.to_raw(), EventKind::TextReplaced, Some(text), None)
}

pub(super) fn dispatch_input(
    host: &Host,
    id: NodeId,
    kind: EventKind,
    text: Option<&str>,
    span: Option<(i32, i32, i32, i32)>,
) -> Result<(), String> {
    host.dispatch_input(id.to_raw(), kind, text, span)
}
