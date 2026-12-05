//! Owned UI mutations and their commit on the render thread.

use crate::motion::ScrollAxis;
use crate::scene::ContentMode;
use crate::tree::{DragClaim, NodeId, Tree};

use super::Host;
use super::nodes::dispatch_gestures;

pub(super) struct Applied {
    pub id: Option<NodeId>,
    pub gestures: Vec<crate::tree::Gesture>,
    pub retired: Vec<NodeId>,
}

pub(super) enum Create {
    View,
    Stack,
    Scroll(ScrollAxis),
    Text {
        text: String,
    },
    Image {
        source: String,
        width: f32,
        height: f32,
        required: bool,
    },
}

pub(super) enum Mutation {
    Create(Create),
    Insert {
        parent: NodeId,
        child: NodeId,
        before: Option<NodeId>,
    },
    ReconcileRange {
        parent: NodeId,
        previous: Vec<NodeId>,
        next: Vec<NodeId>,
        before: Option<NodeId>,
    },
    Detach {
        parent: NodeId,
        child: NodeId,
    },
    Discard(NodeId),
    SetText {
        id: NodeId,
        text: String,
    },
    SetImage {
        id: NodeId,
        source: String,
        intrinsic: Option<(f32, f32)>,
        required: Option<bool>,
    },
    RepaintBoundary {
        id: NodeId,
        enabled: bool,
    },
    Focusable {
        id: NodeId,
        enabled: bool,
    },
    DragClaim {
        id: NodeId,
        claim: DragClaim,
        pointers: crate::input::PointerMask,
    },
    ScrollAxis {
        id: NodeId,
        axis: ScrollAxis,
    },
    EventListener(NodeId, u32, bool),
    ZoomTarget {
        id: NodeId,
        enabled: bool,
    },
    SetCanvas {
        id: NodeId,
        list: Option<crate::scene::CanvasList>,
    },
}

pub(super) fn apply(tree: &mut Tree, mutation: Mutation) -> Result<Applied, crate::Error> {
    let mut applied = Applied {
        id: None,
        gestures: Vec::new(),
        retired: Vec::new(),
    };
    match mutation {
        Mutation::EventListener(id, kind, enabled) => tree.set_event_listener(id, kind, enabled)?,
        Mutation::ZoomTarget { id, enabled } => tree.set_zoom_target(id, enabled)?,
        Mutation::Create(create) => {
            applied.id = Some(create_node(tree, create)?);
        }
        Mutation::Insert {
            parent,
            child,
            before,
        } => tree.insert(parent, child, before)?,
        Mutation::ReconcileRange {
            parent,
            previous,
            next,
            before,
        } => {
            applied.gestures = tree.reconcile_range(parent, &previous, &next, before)?;
        }
        Mutation::Detach { parent, child } => {
            applied.gestures = tree.detach(parent, child)?;
        }
        Mutation::Discard(id) => {
            let discarded = tree.discard(id)?;
            applied.gestures = discarded.gestures;
            applied.retired = discarded.ids;
        }
        Mutation::SetText { id, text } => tree.set_text(id, text)?,
        Mutation::SetImage {
            id,
            source,
            intrinsic,
            required,
        } => {
            tree.set_image(id, &source, intrinsic)?;
            if let Some(required) = required {
                tree.set_image_mode(id, ContentMode::Fill, required)?;
            }
        }
        Mutation::RepaintBoundary { id, enabled } => tree.set_repaint_boundary(id, enabled)?,
        Mutation::Focusable { id, enabled } => {
            applied.gestures = tree.set_focusable(id, enabled)?
        }
        Mutation::DragClaim {
            id,
            claim,
            pointers,
        } => tree.set_drag_claim_for(id, claim, pointers)?,
        Mutation::ScrollAxis { id, axis } => tree.set_scroll_axis(id, axis)?,
        Mutation::SetCanvas { id, list } => {
            let clearing = list.is_none();
            match tree.set_canvas(id, list) {
                Err(crate::Error::UnknownNode) if clearing => {}
                other => other?,
            }
        }
    }
    applied.gestures.extend(tree.take_style_gestures());
    Ok(applied)
}

fn create_node(tree: &mut Tree, create: Create) -> Result<NodeId, crate::Error> {
    match create {
        Create::View => tree.view(),
        Create::Stack => tree.stack(),
        Create::Scroll(axis) => tree.scroll_with(axis),
        Create::Text { text } => tree.text(text, 16.0, [24, 24, 27, 255]),
        Create::Image {
            source,
            width,
            height,
            required,
        } => {
            let image = tree.image(source, width, height)?;
            if required {
                tree.set_image_mode(image, ContentMode::Fill, true)?;
            }
            Ok(image)
        }
    }
}

fn apply_now(host: &Host, mutation: Mutation) -> Result<Applied, crate::Error> {
    let inner = host.inner();
    let trace = inner.marks.trace_enabled.get();
    let started = trace.then(std::time::Instant::now);
    // Read the authoritative node before invoking a setter. Equal writes do
    // not cross into Tree::set_*. No JS property cache or second tree is kept.
    let unchanged = {
        let tree = inner.tree.borrow();
        match &mutation {
            Mutation::SetText { id, text } => tree.plain_text(*id)? == Some(text.as_str()),
            _ => false,
        }
    };
    if unchanged {
        if let Some(started) = started {
            super::frame::bump(&inner.marks.mutation_calls);
            super::frame::bump(&inner.marks.mutation_equal);
            inner
                .marks
                .mutation_time
                .set(inner.marks.mutation_time.get() + started.elapsed());
        }
        return Ok(Applied {
            id: None,
            gestures: Vec::new(),
            retired: Vec::new(),
        });
    }
    let styled = matches!(
        mutation,
        Mutation::Focusable { .. }
            | Mutation::DragClaim { .. }
            | Mutation::ScrollAxis { .. }
            | Mutation::SetText { .. }
            | Mutation::SetImage { .. }
    );
    let text_write = trace && matches!(mutation, Mutation::SetText { .. });
    let creates_node = matches!(mutation, Mutation::Create(_));
    let applied = {
        let mut tree = inner.tree.borrow_mut();
        apply(&mut tree, mutation)?
    };
    if let Some(started) = started {
        super::frame::bump(&inner.marks.mutation_calls);
        if text_write {
            super::frame::bump(&inner.marks.text_writes);
        }
        inner
            .marks
            .mutation_time
            .set(inner.marks.mutation_time.get() + started.elapsed());
    }
    if creates_node {
        super::frame::bump(&inner.marks.nodes_created);
    }
    if styled {
        super::frame::bump(&inner.marks.sets);
    }
    if let Err(message) = dispatch_gestures(host, applied.gestures.clone()) {
        (inner.log)(3, &message);
    }
    forget(host, &applied.retired);
    Ok(applied)
}

fn forget(host: &Host, ids: &[NodeId]) {
    if ids.is_empty() {
        return;
    }
    let raw: Vec<u64> = ids.iter().copied().map(NodeId::to_raw).collect();
    host.forget_ids(&raw);
}

pub(super) fn mutate(host: &Host, mutation: Mutation) -> Result<u64, crate::Error> {
    let applied = apply_now(host, mutation)?;
    Ok(applied.id.map(NodeId::to_raw).unwrap_or(0))
}

/// Commits pending style and layout work before reading a rectangle.
pub(super) fn flush_for_read(host: &Host) -> bool {
    let inner = host.inner();
    let marks = &inner.marks;
    let notices = {
        let mut tree = inner.tree.borrow_mut();
        let mut flush_ms = 0.;
        let result = super::frame::measure(&mut flush_ms, || {
            let _trace = tracing::trace_span!(target: "impasto::layout", "sync_styles").entered();
            tree.flush_styles()
        });
        marks
            .sync_layout_ms
            .set(marks.sync_layout_ms.get() + flush_ms);
        if result.is_err() {
            return false;
        }
        tree.take_style_gestures()
    };
    if dispatch_gestures(host, notices).is_err() {
        return false;
    }
    let mut tree = inner.tree.borrow_mut();
    if !tree.needs_layout() {
        return true;
    }
    let before = tree.layout_work_ms();
    let mut sync_ms = 0.;
    let result = super::frame::measure(&mut sync_ms, || {
        let _trace = tracing::debug_span!(target: "impasto::layout", "sync_geometry").entered();
        tree.layout()
    });
    let layout_ms = (tree.layout_work_ms() - before).max(0.);
    marks
        .sync_layout_ms
        .set(marks.sync_layout_ms.get() + sync_ms);
    marks
        .sync_layout_work_ms
        .set(marks.sync_layout_work_ms.get() + layout_ms);
    super::frame::bump(&marks.sync_layout_count);
    result.is_ok()
}
