use super::geometry::Rect;
use serde_json::{Value, json};

/// Encodes native composition geometry in logical scene coordinates.
pub fn platform_views_value(views: &[super::platform_view::PlatformViewPlacement]) -> Value {
    let rect = |rect: Rect| json!({"x": rect.x, "y": rect.y, "w": rect.w, "h": rect.h});
    Value::Array(
        views
            .iter()
            .map(|view| {
                json!({
                    "id": view.node.to_raw(), "kind": view.kind.as_ref(),
                    "rect": rect(view.rect), "clip": rect(view.clip),
                    "paintOrder": view.paint_order,
                    "interactive": view.interactive,
                    "geometry": {
                        "width": view.geometry.width, "height": view.geometry.height,
                        "transform": view.geometry.transform, "opacity": view.geometry.opacity,
                        "clips": view.geometry.clips.iter().map(|clip| json!({
                            "width": clip.width, "height": clip.height,
                            "radius": clip.radius, "transform": clip.transform,
                            "path": clip.path.as_ref().map(|path| path.iter().map(path_command).collect::<Vec<_>>()),
                        })).collect::<Vec<_>>()
                    },
                    "occluders": view.occluders.iter().copied().map(rect).collect::<Vec<_>>(),
                    "inputOccluders": view.input_occluders.iter().copied().map(rect).collect::<Vec<_>>(),
                })
            })
            .collect(),
    )
}

fn path_command(verb: &super::platform_views::PathVerb) -> Value {
    use super::platform_views::PathVerb;
    match *verb {
        PathVerb::Move(x, y) => json!([0, x, y]),
        PathVerb::Line(x, y) => json!([1, x, y]),
        PathVerb::Quad(ax, ay, bx, by) => json!([2, ax, ay, bx, by]),
        PathVerb::Cubic(ax, ay, bx, by, cx, cy) => json!([3, ax, ay, bx, by, cx, cy]),
        PathVerb::Close => json!([4]),
    }
}
