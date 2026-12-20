//! Developer-only layout diagnostics. Everything here is gated behind
//! [`Tree::set_debug_scan`] and costs nothing when the flag is off.

use super::{NodeId, Tree};

/// Which main axis an overflow was measured on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DebugAxis {
    Horizontal,
    Vertical,
}

impl DebugAxis {
    pub fn name(self) -> &'static str {
        match self {
            Self::Horizontal => "horizontal",
            Self::Vertical => "vertical",
        }
    }
}

/// One overflow found by the post-layout scan.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayoutIssue {
    pub parent: NodeId,
    pub axis: DebugAxis,
    /// Container content-box size on that axis.
    pub parent_size: f32,
    /// Extent the children actually occupy.
    pub used: f32,
    /// `used - parent_size`. Positive means overflow.
    pub excess: f32,
    /// The child that extends furthest.
    pub worst_child: NodeId,
}

/// Debug-only state on [`Tree`]. All fields default off/empty.
#[derive(Default)]
pub(crate) struct DebugState {
    #[cfg(debug_assertions)]
    pub(super) dev_error: Option<super::DevErrorOverlay>,
    #[cfg(debug_assertions)]
    pub(super) dev_error_pointer: Option<crate::input::PointerId>,
    pub(super) repaint: Option<Box<super::repaint::RepaintTracker>>,
    pub(super) overlay: super::repaint::RemoteOverlayState,
    pub(crate) scan_overflow: bool,
    pub(crate) issues: Vec<LayoutIssue>,
    pub(crate) new_issues: Vec<LayoutIssue>,
    pub(crate) seen_issues: Vec<(NodeId, DebugAxis)>,
    /// Pointer tracing for the devtools inspector.
    pub(crate) pointer_trace: bool,
    pub(crate) suppress_dispatch: bool,
    pub(crate) last_pointer: Option<(f32, f32, &'static str)>,
    /// Subtrees owned by the devtool layer itself; probes skip them.
    pub(crate) debug_owned: Vec<NodeId>,
    pub(super) test_ids: std::collections::HashMap<NodeId, String>,
    /// Scratch for the scan walk.
    pub(crate) walk_stack: Vec<WalkFrame>,
}

pub(crate) struct WalkFrame {
    tolerant: bool,
    next: Option<NodeId>,
}

/// Half a point of slop, matching the hit-test threshold.
const EPSILON: f32 = 0.5;

impl DebugState {
    pub(in crate::tree) fn clear_issues(&mut self) {
        self.issues.clear();
        self.new_issues.clear();
        self.seen_issues.clear();
    }

    /// Turn the post-layout overflow scan on or off. Off by default.
    pub(in crate::tree) fn set_debug_scan(&mut self, on: bool) {
        self.scan_overflow = on;
        if !on {
            self.clear_issues();
        }
    }

    /// True when the scan runs after each layout.
    pub(in crate::tree) fn debug_scan_enabled(&self) -> bool {
        self.scan_overflow || self.remote_scan_enabled()
    }

    /// Take issues that appeared since the last take. Empty when the scan is
    /// off or nothing new happened.
    pub(in crate::tree) fn take_layout_issues(&mut self) -> Vec<LayoutIssue> {
        std::mem::take(&mut self.new_issues)
    }

    /// The full current report, for the devtools layout page.
    pub(in crate::tree) fn layout_issues(&self) -> &[LayoutIssue] {
        &self.issues
    }

    /// JSON object `{"issues":[...]}` for the layout page and `frame.json`.
    pub(in crate::tree) fn layout_issues_json(&self) -> String {
        issues_json(&self.issues)
    }

    /// Mark a subtree as debug-owned: probes and snapshots skip it.
    pub(in crate::tree) fn set_debug_owned(&mut self, id: NodeId, on: bool) {
        if on {
            if !self.debug_owned.contains(&id) {
                self.debug_owned.push(id);
            }
        } else {
            self.debug_owned.retain(|other| *other != id);
        }
    }

    /// Record pointer events for `debugLastPointer`. When suppress is set,
    /// listeners do not fire; the app stays inert while the inspector selects.
    pub(in crate::tree) fn set_pointer_trace(&mut self, on: bool, suppress: bool) {
        if on && !self.pointer_trace {
            self.last_pointer = None;
        }
        self.pointer_trace = on;
        self.suppress_dispatch = suppress;
    }

    /// The last pointer event as `(x, y, phase)` in scene points, if tracing.
    pub(in crate::tree) fn note_pointer(&mut self, x: f32, y: f32, phase: &'static str) {
        if self.pointer_trace {
            self.last_pointer = Some((x, y, phase));
        }
    }

    /// `[x, y, "phase"]` for the devtools inspector, or `null`.
    pub(in crate::tree) fn debug_last_pointer(&self) -> Option<(f32, f32, &'static str)> {
        self.last_pointer
    }

    pub(in crate::tree) fn set_test_id_entry(&mut self, id: NodeId, value: Option<String>) {
        if let Some(value) = value {
            self.test_ids.insert(id, value);
        } else {
            self.test_ids.remove(&id);
        }
    }
}

impl Tree {
    /// Turn the post-layout overflow scan on or off. Off by default.
    pub fn set_debug_scan(&mut self, on: bool) {
        self.debug.set_debug_scan(on);
    }

    /// True when the scan runs after each layout.
    pub fn debug_scan_enabled(&self) -> bool {
        self.debug.debug_scan_enabled()
    }

    /// Take issues that appeared since the last take. Empty when the scan is
    /// off or nothing new happened.
    pub fn take_layout_issues(&mut self) -> Vec<LayoutIssue> {
        self.debug.take_layout_issues()
    }

    /// The full current report, for the devtools layout page.
    pub fn layout_issues(&self) -> &[LayoutIssue] {
        self.debug.layout_issues()
    }

    /// JSON object `{"issues":[...]}` for the layout page and `frame.json`.
    pub fn layout_issues_json(&self) -> String {
        self.debug.layout_issues_json()
    }

    /// Inspects the last completed layout without enabling per-frame scans.
    pub fn inspect_layout_issues(&mut self) -> String {
        inspect_layout_issues(self)
    }

    /// Mark a subtree as debug-owned: probes and snapshots skip it.
    pub fn set_debug_owned(&mut self, id: NodeId, on: bool) {
        self.debug.set_debug_owned(id, on);
    }

    /// Record pointer events for `debugLastPointer`. When suppress is set,
    /// listeners do not fire; the app stays inert while the inspector selects.
    pub fn set_pointer_trace(&mut self, on: bool, suppress: bool) {
        self.debug.set_pointer_trace(on, suppress);
    }

    /// `[x, y, "phase"]` for the devtools inspector, or `null`.
    pub fn debug_last_pointer(&self) -> Option<(f32, f32, &'static str)> {
        self.debug.debug_last_pointer()
    }

    /// The render tree with scene rects as JSON, for the inspector page.
    /// Debug-owned subtrees are cut.
    pub fn debug_snapshot(&self) -> String {
        write_snapshot(self, usize::MAX, false)
    }

    #[doc(hidden)]
    pub fn debug_snapshot_limited(&self, remaining: usize) -> String {
        write_snapshot(self, remaining, false)
    }

    pub fn debug_inspector_snapshot(&self, remaining: usize) -> String {
        write_snapshot(self, remaining, true)
    }

    pub fn set_test_id(&mut self, id: NodeId, value: Option<String>) -> Result<(), crate::Error> {
        self.node(id)?;
        self.debug.set_test_id_entry(id, value);
        Ok(())
    }

    pub fn debug_inspector_node(&self, id: NodeId) -> String {
        let mut out = String::new();
        let mut remaining = 1;
        write_snapshot_node(self, id, &mut out, &mut remaining, true);
        out
    }

    /// Hit-test chain for a scene point, root to leaf, skipping debug-owned
    /// subtrees. Same geometry the pointer path uses (last frame).
    pub fn debug_probe(&self, x: f32, y: f32) -> String {
        debug_probe(self, x, y)
    }

    /// Activates accounting at a UI frame boundary. Detached generations are discarded.
    pub fn begin_repaint_frame(&mut self, enabled: bool, frame_number: u64) {
        self.debug.begin_repaint_frame(enabled, frame_number);
    }

    /// Takes the completed recording batch for delivery to the host.
    pub fn take_repaints(&mut self) -> Option<super::FrameRepaintBatch> {
        self.debug.take_repaints()
    }

    /// Ranks live views by recent frequency, then lifetime frequency.
    pub fn repaint_leaderboard(&self, limit: usize) -> Vec<super::NodeRepaintStats> {
        self.debug.repaint_leaderboard(limit)
    }

    /// Replaces the diagnostic controls and requests a fresh scene if needed.
    pub fn set_remote_overlay(&mut self, config: super::RemoteOverlayConfig) {
        super::repaint::set_remote_overlay(self, config);
    }

    /// True while diagnostic marks need a new opacity or removal frame.
    pub fn overlay_animating(&self) -> bool {
        self.debug.overlay_animating()
    }

    #[doc(hidden)]
    pub fn overlay_visible(&self) -> bool {
        self.debug.overlay_visible()
    }

    pub fn advance_overlay(&mut self) {
        super::repaint::advance_overlay(self);
    }

    pub fn take_picked_view(&mut self) -> Option<super::PickedViewEvent> {
        self.debug.take_picked_view()
    }

    #[cfg(debug_assertions)]
    pub fn set_dev_error(&mut self, overlay: Option<super::DevErrorOverlay>) -> bool {
        super::dev_error::set_dev_error(self, overlay)
    }
}

/// Report Row/Column children that exceed the container on the main axis.
/// Scroll viewports, Text with `Visible` overflow, and Clip subtrees are
/// intentional overflow and are skipped.
pub(in crate::tree) fn scan_overflow(tree: &mut Tree) {
    let found = collect_overflow(tree);
    let seen = &mut tree.debug.seen_issues;
    tree.debug.new_issues.extend(
        found
            .iter()
            .filter(|issue| !seen.contains(&(issue.parent, issue.axis)))
            .copied(),
    );
    tree.debug.seen_issues = found.iter().map(|i| (i.parent, i.axis)).collect();
    tree.debug.issues = found;
}

fn collect_overflow(tree: &mut Tree) -> Vec<LayoutIssue> {
    let Some(root) = tree.store.root else {
        return Vec::new();
    };
    let mut found: Vec<LayoutIssue> = Vec::new();
    let mut stack = std::mem::take(&mut tree.debug.walk_stack);
    stack.clear();
    stack.push(WalkFrame {
        tolerant: false,
        next: tree.node(root).map(|n| n.first_child()).unwrap_or(None),
    });
    while let Some(frame) = stack.last_mut() {
        let Some(child_id) = frame.next else {
            stack.pop();
            continue;
        };
        let child = match tree.node(child_id) {
            Ok(node) => node,
            Err(_) => {
                frame.next = None;
                continue;
            }
        };
        frame.next = child.next();
        let tolerant = frame.tolerant || subtree_is_tolerant(tree, child_id);
        let child_first = child.first_child();
        if !tolerant && let Some(issue) = main_axis_overflow(tree, child_id) {
            found.push(issue);
        }
        stack.push(WalkFrame {
            tolerant,
            next: child_first,
        });
    }
    tree.debug.walk_stack = stack;
    // The root itself is a layout container too.
    if let Some(root) = tree.store.root
        && !subtree_is_tolerant(tree, root)
        && let Some(issue) = main_axis_overflow(tree, root)
    {
        found.push(issue);
    }
    found
}

/// Whether overflow inside this node is by design.
fn subtree_is_tolerant(tree: &Tree, id: NodeId) -> bool {
    let Ok(node) = tree.node(id) else {
        return false;
    };
    if node.is_scroll() || node.paint_flags().contains(super::node::PaintFlags::CLIP) {
        return true;
    }
    node.is_text()
        && node
            .text()
            .is_some_and(|text| text.style.overflow == crate::scene::TextOverflow::Visible)
}

/// The overflow of one row or column, if any.
fn main_axis_overflow(tree: &Tree, id: NodeId) -> Option<LayoutIssue> {
    let parent = tree.node(id).ok()?;
    if !parent.is_box() {
        return None;
    }
    let axis = if parent.is_row_flex() {
        DebugAxis::Horizontal
    } else if parent.is_column_flex() {
        DebugAxis::Vertical
    } else {
        return None;
    };
    let (limit, used) = match axis {
        DebugAxis::Horizontal => (parent.w(), extent(tree, id, true)),
        DebugAxis::Vertical => (parent.h(), extent(tree, id, false)),
    };
    let excess = used - limit;
    if excess <= EPSILON {
        return None;
    }
    Some(LayoutIssue {
        parent: id,
        axis,
        parent_size: limit,
        used,
        excess,
        worst_child: worst_child(tree, id, axis),
    })
}

/// How far the children reach on the axis, measured from the parent box
/// start in parent-relative coordinates.
fn extent(tree: &Tree, id: NodeId, horizontal: bool) -> f32 {
    let mut used = 0.0f32;
    let mut child = tree.node(id).ok().and_then(|n| n.first_child());
    while let Some(cid) = child {
        if let Ok(node) = tree.node(cid) {
            let edge = if horizontal {
                node.x() + node.w()
            } else {
                node.y() + node.h()
            };
            used = used.max(edge.max(0.0));
            child = node.next();
        } else {
            break;
        }
    }
    used
}

fn worst_child(tree: &Tree, id: NodeId, axis: DebugAxis) -> NodeId {
    let mut worst = id;
    let mut worst_edge = f32::MIN;
    let mut child = tree.node(id).ok().and_then(|n| n.first_child());
    while let Some(cid) = child {
        if let Ok(node) = tree.node(cid) {
            let edge = match axis {
                DebugAxis::Horizontal => node.x() + node.w(),
                DebugAxis::Vertical => node.y() + node.h(),
            };
            if edge > worst_edge {
                worst_edge = edge;
                worst = cid;
            }
            child = node.next();
        } else {
            break;
        }
    }
    worst
}

fn inspect_layout_issues(tree: &mut Tree) -> String {
    if !tree.layout.laid_out {
        return issues_json(&[]);
    }
    issues_json(&collect_overflow(tree))
}

fn issues_json(issues: &[LayoutIssue]) -> String {
    let mut out = String::from("{\"issues\":[");
    for (index, issue) in issues.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        out.push_str(&format!(
            "{{\"parent\":{},\"axis\":\"{}\",\"parentSize\":{:.2},\"used\":{:.2},\"excess\":{:.2},\"worstChild\":{}}}",
            issue.parent.to_raw(),
            issue.axis.name(),
            issue.parent_size,
            issue.used,
            issue.excess,
            issue.worst_child.to_raw()
        ));
    }
    out.push_str("]}");
    out
}

/// Whether `id` sits inside any debug-owned subtree.
pub(in crate::tree) fn is_debug_owned(tree: &Tree, id: NodeId) -> bool {
    let mut current = Some(id);
    while let Some(node) = current {
        if tree.debug.debug_owned.contains(&node) {
            return true;
        }
        current = tree.node(node).ok().and_then(|n| n.parent());
    }
    false
}

fn write_snapshot(tree: &Tree, mut remaining: usize, inspect_styles: bool) -> String {
    let mut out = String::from("{\"root\":");
    match tree.store.root {
        Some(root) if remaining > 0 => {
            write_snapshot_node(tree, root, &mut out, &mut remaining, inspect_styles)
        }
        _ => out.push_str("null"),
    }
    out.push('}');
    out
}

fn write_snapshot_node(
    tree: &Tree,
    id: NodeId,
    out: &mut String,
    remaining: &mut usize,
    inspect_styles: bool,
) {
    let Ok(node) = tree.node(id) else {
        out.push_str("null");
        return;
    };
    *remaining = remaining.saturating_sub(1);
    let rect = tree.scene_rect(id).unwrap_or(super::Rect {
        x: 0.0,
        y: 0.0,
        w: 0.0,
        h: 0.0,
    });
    out.push_str("{\"id\":");
    push_u64(out, id.to_raw());
    out.push_str(",\"kind\":\"");
    out.push_str(node.kind_name());
    out.push_str("\",\"x\":");
    push_f32(out, rect.x);
    out.push_str(",\"y\":");
    push_f32(out, rect.y);
    out.push_str(",\"w\":");
    push_f32(out, rect.w);
    out.push_str(",\"h\":");
    push_f32(out, rect.h);
    if let Some(test_id) = tree.debug.test_ids.get(&id) {
        out.push_str(",\"testID\":\"");
        push_escaped(out, test_id);
        out.push('"');
    }
    if node.has_layout()
        && let Ok(layout) = tree.layout.arena.layout(node.idx)
    {
        out.push_str(",\"box_model\":{");
        for (index, (name, sides)) in [
            ("margin", layout.margin),
            ("border", layout.border),
            ("padding", layout.padding),
        ]
        .into_iter()
        .enumerate()
        {
            if index != 0 {
                out.push(',');
            }
            out.push('"');
            out.push_str(name);
            out.push_str("\":[");
            push_f32(out, sides.top);
            out.push(',');
            push_f32(out, sides.right);
            out.push(',');
            push_f32(out, sides.bottom);
            out.push(',');
            push_f32(out, sides.left);
            out.push(']');
        }
        out.push_str(",\"content\":[");
        push_f32(out, node.content_w());
        out.push(',');
        push_f32(out, node.content_h());
        out.push_str("]}");
    }
    if inspect_styles && let Ok(Some(style)) = tree.inspect_style_debug(id) {
        out.push_str(",\"style\":{\"class\":\"");
        push_escaped(out, style.class.unwrap_or_default());
        out.push_str("\",\"dependencies\":");
        push_u64(out, u64::from(style.dependencies));
        out.push_str(",\"unknown\":[");
        for (index, unknown) in style.unknown_classes.iter().enumerate() {
            if index > 0 {
                out.push(',');
            }
            out.push('"');
            push_escaped(out, unknown);
            out.push('"');
        }
        out.push(']');
        if let Some(inline) = style.inline {
            out.push_str(",\"inline\":\"");
            push_escaped(out, &format!("{:?}", inline.decls()));
            out.push('"');
        }
        out.push('}');
    }
    let focusable = node.is_focusable();
    out.push_str(",\"focusable\":");
    out.push_str(if focusable { "true" } else { "false" });
    if let Some(stats) = tree.debug.repaint_stats(id) {
        out.push_str(",\"totalRepaints\":");
        push_u64(out, stats.total_repaints);
        out.push_str(",\"totalLayouts\":");
        push_u64(out, stats.total_layouts);
    }
    if let Some(text) = node.text() {
        out.push_str(",\"text\":\"");
        let prefix: String = text.utf8.chars().take(80).collect();
        push_escaped(out, &prefix);
        out.push('"');
    }
    out.push_str(",\"debugOwned\":");
    out.push_str(if tree.debug.debug_owned.contains(&id) {
        "true"
    } else {
        "false"
    });
    out.push_str(",\"children\":[");
    let mut child = node.first_child();
    let mut first = true;
    while let Some(cid) = child {
        if *remaining == 0 {
            break;
        }
        let Ok(child_node) = tree.node(cid) else {
            break;
        };
        if !first {
            out.push(',');
        }
        first = false;
        let next_child = child_node.next();
        if is_debug_owned(tree, cid) {
            // Skip the devtool layer itself but keep walking siblings.
            out.push_str("null");
        } else {
            write_snapshot_node(tree, cid, out, remaining, inspect_styles);
        }
        child = next_child;
    }
    out.push_str("]}");
}

fn debug_probe(tree: &Tree, x: f32, y: f32) -> String {
    let mut out = String::from("{\"point\":{\"x\":");
    push_f32(&mut out, x);
    out.push_str(",\"y\":");
    push_f32(&mut out, y);
    out.push_str("},\"chain\":[");
    let chain = debug_probe_chain(tree, x, y);
    let mut first = true;
    for id in chain {
        let Ok(node) = tree.node(id) else {
            continue;
        };
        if !first {
            out.push(',');
        }
        first = false;
        out.push_str("{\"id\":");
        push_u64(&mut out, id.to_raw());
        out.push_str(",\"kind\":\"");
        out.push_str(node.kind_name());
        out.push_str("\"}");
    }
    out.push_str("]}");
    out
}

pub(in crate::tree) fn debug_probe_chain(tree: &Tree, x: f32, y: f32) -> Vec<NodeId> {
    let mut chain = Vec::new();
    if let Some(root) = tree.store.root {
        probe_walk(tree, root, x, y, &mut chain);
    }
    chain
}

/// Depth-first hit chain, pushing every containing ancestor.
fn probe_walk(tree: &Tree, id: NodeId, x: f32, y: f32, chain: &mut Vec<NodeId>) -> bool {
    if is_debug_owned(tree, id) {
        return false;
    }
    let Ok(node) = tree.node(id) else {
        return false;
    };
    if !tree.hit_ctx().point_hits_node(id, x, y) {
        return false;
    }
    chain.push(id);
    // Children are tested front-to-back (last child first). The first
    // branch that takes the point is the innermost hit.
    if let Some(children) = tree.ordered_children(id, true) {
        for child in children {
            if probe_walk(tree, child, x, y, chain) {
                return true;
            }
        }
        return true;
    }
    if let Some(order) = tree.store.list_child_order.get(&id) {
        for &cid in order.iter().rev() {
            if probe_walk(tree, cid, x, y, chain) {
                return true;
            }
        }
        return true;
    }
    let mut child = node.last_child();
    while let Some(cid) = child {
        if probe_walk(tree, cid, x, y, chain) {
            return true;
        }
        child = tree.node(cid).ok().and_then(|n| n.prev());
    }
    true
}

fn push_u64(out: &mut String, value: u64) {
    out.push_str(&value.to_string());
}

fn push_f32(out: &mut String, value: f32) {
    if value.is_finite() {
        out.push_str(&format!("{value:.2}"));
    } else {
        out.push('0');
    }
}

fn push_escaped(out: &mut String, text: &str) {
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
}
