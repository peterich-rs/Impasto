// Linear strokes share the rectangle pipeline's view and clip bindings.

struct StrokeInput {
    @location(0) endpoints: vec4<f32>,
    @location(1) metrics: vec4<f32>, // half width, phase offset, dash period, on length
    @location(2) adjacent: vec4<f32>,
    @location(3) color: vec4<f32>,
    @location(4) flags: u32,
    @location(5) miter_limit: f32,
};

struct StrokeOut {
    @builtin(position) position: vec4<f32>,
    @location(0) local: vec2<f32>,
    @location(1) @interpolate(flat) metrics: vec4<f32>,
    @location(2) @interpolate(flat) adjacent: vec4<f32>,
    @location(3) @interpolate(flat) color: vec4<f32>,
    @location(4) @interpolate(flat) limits: vec2<f32>,
    @location(5) @interpolate(flat) flags: u32,
    @location(6) canvas: vec2<f32>,
    @location(7) @interpolate(flat) start_plane: vec3<f32>,
    @location(8) @interpolate(flat) end_plane: vec3<f32>,
};

fn stroke_local(axis: vec2<f32>, p: vec2<f32>) -> vec2<f32> {
    return vec2(dot(axis, p), axis.x * p.y - axis.y * p.x);
}

fn join_extent(adjacent: vec2<f32>, miter_limit: f32) -> f32 {
    let ratio = 1.0 / max(adjacent.x, 0.00001);
    return select(1.0, ratio, dot(adjacent, adjacent) > 0.0 && ratio <= miter_limit);
}

fn join_plane(point: vec2<f32>, bisector: vec2<f32>) -> vec3<f32> {
    if dot(bisector, bisector) == 0.0 {
        return vec3(0.0);
    }
    let size = view.transform[2].xy;
    let pixels = size * vec2(0.5, -0.5);
    let point_px = (view.transform * vec4(point, 0.0, 1.0)).xy * pixels + size * 0.5;
    let tangent = vec2(-bisector.y, bisector.x);
    let tangent_px = (view.transform * vec4(tangent, 0.0, 0.0)).xy * pixels;
    let forward_px = (view.transform * vec4(bisector, 0.0, 0.0)).xy * pixels;
    let normal = vec2(tangent_px.y, -tangent_px.x) / max(length(tangent_px), 1e-10);
    let forward = select(-normal, normal, dot(normal, forward_px) >= 0.0);
    return vec3(forward, dot(forward, point_px));
}

@vertex
fn vs_stroke(@builtin(vertex_index) index: u32, data: StrokeInput) -> StrokeOut {
    let start = data.endpoints.xy;
    let delta = data.endpoints.zw - start;
    let len = length(delta);
    let axis = delta / max(len, 1e-10);
    let normal = vec2(-axis.y, axis.x);
    let previous = stroke_local(axis, data.adjacent.xy);
    let next = stroke_local(axis, data.adjacent.zw);
    let join = (data.flags >> 2u) & 3u;
    let limit = select(0.0, data.miter_limit, join == 0u);
    let aa = select(1.0 / max(view.info.x, 0.001), view.target_info.z, view.target_info.z > 0.0);
    let left = data.metrics.x * join_extent(previous, limit) + aa;
    let right = data.metrics.x * join_extent(next, limit) + aa;
    let side = data.metrics.x + aa;
    let corners = array<vec2<f32>, 6>(
        vec2(0.0, -1.0), vec2(1.0, -1.0), vec2(1.0, 1.0),
        vec2(0.0, -1.0), vec2(1.0, 1.0), vec2(0.0, 1.0)
    );
    let corner = corners[index];
    let p = vec2(mix(-left, len + right, corner.x), corner.y * side);
    let point = start + axis * p.x + normal * p.y;
    return StrokeOut(view.transform * vec4(point, 0.0, 1.0), p, data.metrics,
        vec4(previous, next), data.color, vec2(len, limit), data.flags, point,
        join_plane(start, data.adjacent.xy), join_plane(data.endpoints.zw, data.adjacent.zw));
}

// Clamp the open end to its cap. At connected ends, the bisector partitions
// the overlap between the two instances so translucent joins blend once.
fn stroke_end(
    point: vec2<f32>, adjacent: vec2<f32>, half_width: f32, limit: f32, cap: u32, join: u32,
) -> f32 {
    let radial = length(vec2(max(point.x, 0.0), point.y)) - half_width;
    if dot(adjacent, adjacent) == 0.0 {
        let end = select(point.x, point.x - half_width, cap == 2u);
        return select(end, radial, cap == 1u);
    }
    if join == 1u {
        return radial;
    }
    if join == 0u && limit > 0.0 && 1.0 / adjacent.x <= limit {
        return -1e20;
    }
    let outer = vec2(abs(adjacent.y), -sign(adjacent.y) * adjacent.x);
    return dot(point, outer) - half_width * adjacent.x;
}

fn dash_distance(along: f32, across: f32, metrics: vec4<f32>, cap: u32) -> f32 {
    let phase = fract((along + metrics.y) / metrics.z) * metrics.z;
    let on = metrics.w;
    let edge = select(min(phase - on, metrics.z - phase), -min(phase, on - phase), phase <= on);
    if cap == 1u {
        return length(vec2(max(edge, 0.0), across)) - metrics.x;
    }
    return edge - select(0.0, metrics.x, cap == 2u);
}

@fragment
fn fs_stroke(in: StrokeOut) -> @location(0) vec4<f32> {
    let aa = geometry_aa(in.local, view.target_info.z);
    let cap = in.flags & 3u;
    let join = (in.flags >> 2u) & 3u;
    let half_width = in.metrics.x;
    let start = stroke_end(vec2(-in.local.x, in.local.y),
        vec2(in.adjacent.x, -in.adjacent.y), half_width, in.limits.y, cap, join);
    let end = stroke_end(in.local - vec2(in.limits.x, 0.0),
        in.adjacent.zw, half_width, in.limits.y, cap, join);
    var distance = max(abs(in.local.y) - half_width, max(start, end));
    if in.metrics.z > 0.0 {
        distance = max(distance, dash_distance(in.local.x, in.local.y, in.metrics, cap));
    }
    let start_owns = dot(in.start_plane.xy, in.position.xy) >= in.start_plane.z;
    let end_owns = dot(in.end_plane.xy, in.position.xy) < in.end_plane.z;
    let owned = start_owns && (end_owns || dot(in.end_plane.xy, in.end_plane.xy) == 0.0);
    let coverage = select(0.0, clamp(0.5 - distance / aa, 0.0, 1.0), owned);
    var color = in.color;
    if view.info.w > 0.0 {
        color = paint_gradient(false, load_paint(u32(view.info.w) - 1u), in.canvas, color);
    }
    return color * coverage * clip_coverage(in.position.xy);
}
