//! Tree-building callbacks used by the Rust VM bindings.

use crate::tree::NodeId;

use super::*;

pub(super) fn sweep_detached(host: &Host) {
    let inner = host.inner();
    let releases = host.with(|ctx| {
        javascript::runtime::extension::reactive::take_node_releases(&ctx).unwrap_or_default()
    });
    let retired = {
        let mut tree = inner.tree.borrow_mut();
        for id in releases {
            tree.discard_if_unattached(NodeId::from_raw(id));
        }
        tree.discard_detached()
    };
    if let Err(message) = dispatch_gestures(host, retired.gestures) {
        (inner.log)(3, &message);
    }
    if retired.ids.is_empty() {
        return;
    }
    let raw: Vec<u64> = retired.ids.into_iter().map(NodeId::to_raw).collect();
    host.forget_ids(&raw);
}

pub(super) fn gesture_parts(gesture: crate::tree::Gesture) -> (NodeId, i32, f64, f64) {
    match gesture {
        crate::tree::Gesture::Click(id) => (id, 0, 0.0, 0.0),
        crate::tree::Gesture::Press(id) => (id, 1, 0.0, 0.0),
        crate::tree::Gesture::Release(id) => (id, 2, 0.0, 0.0),
        crate::tree::Gesture::DragBegin(id) => (id, 3, 0.0, 0.0),
        crate::tree::Gesture::DragBy(id, dx, dy) => (id, 4, f64::from(dx), f64::from(dy)),
        crate::tree::Gesture::DragEnd(id, vx, vy) => (id, 5, f64::from(vx), f64::from(vy)),
        crate::tree::Gesture::Focus(id) => (id, 6, 0.0, 0.0),
        crate::tree::Gesture::Blur(id) => (id, 7, 0.0, 0.0),
        crate::tree::Gesture::Hover(id) => (id, 11, 0.0, 0.0),
        crate::tree::Gesture::Leave(id) => (id, 12, 0.0, 0.0),
        crate::tree::Gesture::Wheel(id, dx, dy) => (id, 13, f64::from(dx), f64::from(dy)),
        crate::tree::Gesture::SecondaryClick(id) => (id, 14, 0.0, 0.0),
        crate::tree::Gesture::Scroll(id, x, y) => (id, 15, f64::from(x), f64::from(y)),
        crate::tree::Gesture::TextReplaced(id) => (id, 16, 0.0, 0.0),
        crate::tree::Gesture::ActivateLink { id, link } => (id, 17, f64::from(link), 0.0),
        crate::tree::Gesture::LongPress(id, _) => (id, 18, 0.0, 0.0),
        crate::tree::Gesture::DoubleTap(id) => (id, 19, 0.0, 0.0),
        crate::tree::Gesture::Zoom { id, scale, .. } => (id, 20, f64::from(scale), 0.0),
        crate::tree::Gesture::ScrollPhaseChanged { id, .. } => (id, 21, 0.0, 0.0),
        crate::tree::Gesture::Swipe { id, vx, vy, .. } => (id, 29, f64::from(vx), f64::from(vy)),
        crate::tree::Gesture::Rotate {
            id, angle, delta, ..
        } => (id, 30, f64::from(angle), f64::from(delta)),
    }
}

/// `DragEnd` runs before scroll-phase notices so a handler can replace the spring.
///
/// One node keeps only its latest phase from this pointer.
pub(super) fn dispatch_pointer(
    host: &Host,
    gestures: Vec<crate::tree::Gesture>,
) -> Result<(), String> {
    let inner = host.inner();
    let notices = inner.tree.borrow_mut().take_scroll_notices();
    let (lead, early) = split_phases(gestures);
    dispatch_gestures(host, lead)?;
    let mut queued = inner.tree.borrow_mut().take_scroll_notices();
    queued.splice(0..0, notices);
    let (more, late) = split_phases(queued);
    dispatch_gestures(host, more)?;
    let mut phases = early;
    phases.extend(late);
    dispatch_gestures(host, latest_phases(phases))
}

fn split_phases(
    gestures: Vec<crate::tree::Gesture>,
) -> (Vec<crate::tree::Gesture>, Vec<crate::tree::Gesture>) {
    let mut lead = Vec::new();
    let mut phases = Vec::new();
    for gesture in gestures {
        if matches!(gesture, crate::tree::Gesture::ScrollPhaseChanged { .. }) {
            phases.push(gesture);
        } else {
            lead.push(gesture);
        }
    }
    (lead, phases)
}

fn latest_phases(phases: Vec<crate::tree::Gesture>) -> Vec<crate::tree::Gesture> {
    let mut kept = Vec::new();
    for phase in phases {
        let crate::tree::Gesture::ScrollPhaseChanged { id, .. } = phase else {
            continue;
        };
        if let Some(slot) = kept.iter_mut().find(|item| {
            matches!(item, crate::tree::Gesture::ScrollPhaseChanged { id: kept_id, .. } if *kept_id == id)
        }) {
            *slot = phase;
        } else {
            kept.push(phase);
        }
    }
    kept
}

pub(in crate::js::player) fn dispatch_gestures(
    host: &Host,
    gestures: Vec<crate::tree::Gesture>,
) -> Result<(), String> {
    match dispatch_gesture_list(host, gestures) {
        Ok(()) => Ok(()),
        Err(message) => {
            tracing::error!(target: "impasto::gesture", "{message}");
            Err(message)
        }
    }
}

fn dispatch_gesture_list(host: &Host, gestures: Vec<crate::tree::Gesture>) -> Result<(), String> {
    let inner = host.inner();
    for gesture in gestures {
        note_gesture(&inner.marks, &gesture);
        match gesture {
            crate::tree::Gesture::Focus(id) => {
                dispatch_kind(host, id, 6, 0.0, 0.0)?;
                host.focus_changed()?;
            }
            crate::tree::Gesture::Blur(id) => {
                dispatch_kind(host, id, 7, 0.0, 0.0)?;
                if inner.tree.borrow().focused().is_none() {
                    host.focus_changed()?;
                }
            }
            // Wheel listeners already ran before the native scroll default action.
            crate::tree::Gesture::Wheel(..) => continue,
            crate::tree::Gesture::TextReplaced(id) => {
                let snapshot = inner.tree.borrow().editor_snapshot(id);
                if let Some((_, value)) = snapshot {
                    let unit = |position| i32::try_from(position).unwrap_or(i32::MAX);
                    let (from, to) = value
                        .composing
                        .map_or((-1, -1), |range| (unit(range.start), unit(range.end)));
                    dispatch_input(
                        host,
                        id,
                        16,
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
            crate::tree::Gesture::ActivateLink { id, link } => {
                dispatch_kind(host, id, 17, f64::from(link), 0.0)?;
                continue;
            }
            crate::tree::Gesture::LongPress(id, sample) => {
                let previous = inner.tree.borrow_mut().set_dispatch_pointer(Some(sample));
                let result = dispatch_kind(host, id, 18, 0.0, 0.0);
                inner.tree.borrow_mut().set_dispatch_pointer(previous);
                result?;
                continue;
            }
            crate::tree::Gesture::DragBegin(id) => {
                tracing::debug!(target: "impasto::gesture", kind = "drag-begin", "gesture");
                dispatch_kind(host, id, 3, 0.0, 0.0)?;
                continue;
            }
            crate::tree::Gesture::DragEnd(id, vx, vy) => {
                tracing::debug!(target: "impasto::gesture", kind = "drag-end", "gesture");
                dispatch_kind(host, id, 5, f64::from(vx), f64::from(vy))?;
                continue;
            }
            crate::tree::Gesture::ScrollPhaseChanged { phase, .. } => {
                tracing::debug!(
                    target: "impasto::gesture",
                    phase = phase.name(),
                    "scroll phase"
                );
                continue;
            }
            crate::tree::Gesture::Zoom { id, scale, x, y } => {
                host.dispatch_zoom(id.to_raw(), scale, x, y)?;
            }
            crate::tree::Gesture::Swipe {
                id,
                direction,
                vx,
                vy,
                pointer,
            } => {
                host.dispatch_swipe(id.to_raw(), direction, vx, vy, pointer)?;
                continue;
            }
            crate::tree::Gesture::Rotate {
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

fn dispatch_kind(host: &Host, id: NodeId, kind: i32, a: f64, b: f64) -> Result<(), String> {
    host.dispatch(id.to_raw(), kind, a, b)
}

pub(super) fn dispatch_text(host: &Host, id: NodeId, text: &str) -> Result<(), String> {
    host.dispatch_input(id.to_raw(), 16, Some(text), None)
}

pub(super) fn dispatch_input(
    host: &Host,
    id: NodeId,
    kind: i32,
    text: Option<&str>,
    span: Option<(i32, i32, i32, i32)>,
) -> Result<(), String> {
    host.dispatch_input(id.to_raw(), kind, text, span)
}
