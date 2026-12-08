// Analytic rectangles and tessellated paths in linear premultiplied color.
@group(1) @binding(0) var clip_mask_tex: texture_2d<f32>;
@group(1) @binding(1) var clip_mask_sampler: sampler;

fn geometry_aa(local: vec2<f32>, width: f32) -> f32 {
    if width > 0.0 {
        return width;
    }
    return max(length(dpdx(local)) + length(dpdy(local)), 1e-6) * 0.5;
}

struct RectVertex {
    @location(1) rect: vec4<f32>,
    @location(2) shape: vec4<f32>,
    @location(3) color: vec4<f32>,
    @location(4) opacity: f32,
    @location(5) paint_index: u32,
    @location(6) depth: u32,
    @location(7) curve: f32,
};

struct VertexOut {
    @builtin(position) position: vec4<f32>,
    @location(0) local_coverage: vec3<f32>,
    @location(1) @interpolate(flat) rect: vec4<f32>,
    @location(2) @interpolate(flat) shape: vec4<f32>,
    @location(3) @interpolate(flat) color: vec4<f32>,
    @location(4) @interpolate(flat) opacity: f32,
    @location(5) @interpolate(flat) paint_index: u32,
    @location(6) @interpolate(flat) curve: f32,
    @location(8) @interpolate(flat) aa: f32,
};

fn vertex_out(data: RectVertex, p: vec3<f32>) -> VertexOut {
    var out: VertexOut;
    out.position = view.transform * vec4<f32>(p.xy, 0.0, 1.0);
    out.local_coverage = p;
    out.rect = data.rect;
    out.shape = data.shape;
    out.color = data.color;
    out.opacity = data.opacity;
    out.paint_index = data.paint_index;
    out.curve = data.curve;
    out.aa = view.target_info.z;
    return out;
}

fn rect_point(vertex: u32, data: RectVertex) -> vec2<f32> {
    let corners = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 0.0), vec2<f32>(1.0, 1.0),
        vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 1.0), vec2<f32>(0.0, 1.0)
    );
    let margin = 1.0 / max(view.info.x, 0.001);
    return data.rect.xy - vec2(margin) + corners[vertex] * (data.rect.zw + vec2(2.0 * margin));
}

@vertex
fn vs_main(@builtin(vertex_index) vertex: u32, data: RectVertex) -> VertexOut {
    return vertex_out(data, vec3<f32>(rect_point(vertex, data), 1.0));
}

struct SolidOut {
    @builtin(position) position: vec4<f32>,
    @location(0) local: vec2<f32>,
    @location(1) @interpolate(flat) half_radius: vec3<f32>,
    @location(2) @interpolate(flat) color: vec4<f32>,
    @location(4) @interpolate(flat) aa: f32,
};

@vertex
fn vs_solid(@builtin(vertex_index) vertex: u32, data: RectVertex) -> SolidOut {
    let p = rect_point(vertex, data);
    let half = data.rect.zw * 0.5;
    return SolidOut(view.transform * vec4(p, 0.0, 1.0),
        p - (data.rect.xy + half), vec3(half, data.shape.x), data.color * data.opacity, view.target_info.z);
}

fn fs_solid_impl(in: SolidOut, unclipped: bool) -> vec4<f32> {
    let aa = geometry_aa(in.local, in.aa);
    let d = sd_rounded_box(in.local, in.half_radius.xy, in.half_radius.z);
    let color = in.color * clamp(0.5 - d / aa, 0.0, 1.0);
    if unclipped { return color; }
    return color * clip_coverage(in.position.xy);
}

struct MeshOut {
    @builtin(position) position: vec4<f32>,
    @location(0) local_coverage: vec3<f32>,
    @location(1) @interpolate(flat) paint_index: u32,
};

@vertex
fn vs_mesh(
    @location(0) vertex: vec3<f32>,
    @location(1) paint_slot: u32,
    @location(2) paint_range: vec2<u32>,
) -> MeshOut {
    return MeshOut(view.transform * vec4(vertex.xy, 0.0, 1.0), vertex,
        paint_range.x + (paint_slot - paint_range.y));
}

fn erf(x: f32) -> f32 {
    // Abramowitz-Stegun 7.1.27. Absolute error below 5e-4 is smaller
    // than a coverage step in an 8-bit target.
    let a = abs(x);
    let inverse = 1.0 / (1.0 + a * (0.278393 + a * (0.230389 + a * (0.000972 + a * 0.078108))));
    let squared = inverse * inverse;
    return sign(x) * (1.0 - squared * squared);
}

fn box_distance(data: VertexOut, p: vec2<f32>, corners: vec4<f32>) -> f32 {
    let half = data.rect.zw * 0.5;
    let centered = p - (data.rect.xy + half);
    if ((u32(data.shape.w) & 2u) != 0u) {
        return sd_shaped_box(centered, half, corners, data.curve);
    }
    return sd_rounded_box(centered, half, data.shape.x);
}

fn corner_cut(distance: f32, r: f32, curve: f32) -> f32 {
    if (r <= 0.0 || distance >= r) { return 0.0; }
    let y = clamp(1.0 - distance / r, 0.0, 1.0);
    if curve == 2.0 {
        return r * (1.0 - sqrt(max(0.0, 1.0 - y * y)));
    }
    return r * (1.0 - pow(max(0.0, 1.0 - pow(y, curve)), 1.0 / curve));
}

const shadow_nodes = array(-0.86113631, -0.33998104, 0.33998104, 0.86113631);
const shadow_weights = array(0.34785485, 0.65214515, 0.65214515, 0.34785485);
const shadow_normalizer = 0.5641895835;

fn gaussian_interval(low: f32, high: f32, center: f32, inv: f32) -> f32 {
    return 0.5 * (erf((high - center) * inv) - erf((low - center) * inv));
}

fn box_mass(half: f32, center: f32, inv: f32, halo: f32) -> f32 {
    let near = half - abs(center);
    let far = half + abs(center);
    // Most shadow pixels are far from at least one pair of edges.
    // The other tail is negligible when the far edge is at least 4 sigma away.
    if near >= halo * (7.0 / 6.0) && far >= halo * (4.0 / 3.0) { return 1.0; }
    let near_mass = erf(near * inv);
    if far >= halo * (4.0 / 3.0) { return 0.5 + 0.5 * near_mass; }
    return 0.5 * (near_mass + erf(far * inv));
}

// Subtract only the part cut from the analytic rectangle. Folding into the
// nearest quadrant shares one circular cut between the two sides of each row.
fn circular_loss(q: vec2<f32>, half: vec2<f32>, r: f32, inv: f32, halo: f32,
                 side: f32, far_x: bool) -> f32 {
    let low = max(half.y - r, side * q.y - halo);
    let high = min(half.y, side * q.y + halo);
    if high <= low { return 0.0; }
    let center = (high + low) * 0.5;
    let extent = (high - low) * 0.5;
    let right_edge = erf((half.x - q.x) * inv);
    var integral = 0.0;
    for (var i = 0u; i < 4u; i++) {
        let y = center + extent * shadow_nodes[i];
        let t = clamp((y - (half.y - r)) / r, 0.0, 1.0);
        let cut = r * (1.0 - sqrt(max(0.0, 1.0 - t * t)));
        var loss = 0.5 * (right_edge - erf((half.x - cut - q.x) * inv));
        if far_x {
            loss += gaussian_interval(-half.x, -half.x + cut, q.x, inv);
        }
        let dy = (y - side * q.y) * inv;
        integral += shadow_weights[i] * loss * exp(-dy * dy);
    }
    return integral * extent * shadow_normalizer * inv;
}

fn shaped_loss(q: vec2<f32>, half: vec2<f32>, radii: vec4<f32>, curve: f32,
               inv: f32, halo: f32, start: f32, end: f32) -> f32 {
    let low = max(start, q.y - halo);
    let high = min(end, q.y + halo);
    if high <= low { return 0.0; }
    let center = (high + low) * 0.5;
    let extent = (high - low) * 0.5;
    var integral = 0.0;
    for (var i = 0u; i < 4u; i++) {
        let y = center + extent * shadow_nodes[i];
        let top = y + half.y;
        let bottom = half.y - y;
        let left = max(corner_cut(top, radii.x, curve), corner_cut(bottom, radii.w, curve));
        let right = max(corner_cut(top, radii.y, curve), corner_cut(bottom, radii.z, curve));
        let loss = gaussian_interval(-half.x, -half.x + left, q.x, inv)
                 + gaussian_interval(max(half.x - right, -half.x + left), half.x, q.x, inv);
        let dy = (y - q.y) * inv;
        integral += shadow_weights[i] * loss * exp(-dy * dy);
    }
    return integral * extent * shadow_normalizer * inv;
}

struct ShadowOut {
    @builtin(position) position: vec4<f32>,
    @location(0) local: vec2<f32>,
    @location(1) @interpolate(flat) half: vec2<f32>,
    @location(2) @interpolate(flat) radii: vec4<f32>,
    @location(3) @interpolate(flat) shape: vec3<f32>,
    @location(4) @interpolate(flat) color: vec4<f32>,
};

@vertex
fn vs_shadow(@builtin(vertex_index) vertex: u32, data: RectVertex) -> ShadowOut {
    let extra = load_paint(data.paint_index);
    let margin = vec2(1.0 / max(view.info.x, 0.001));
    let outer_min = data.rect.xy - margin;
    let outer_max = data.rect.xy + data.rect.zw + margin;
    var hole_min = outer_max;
    var hole_max = outer_max;
    // A fractional mask makes even an opaque fill translucent. Restrict
    // the hole to full coverage using the local width of a pixel.
    if extra.stroke.w > 0.0 && data.opacity == 1.0 && view.info.y == 0.0 && view.info.z == 0.0 &&
        view.target_info.z > 0.0 {
        let pixel = vec2(view.target_info.z);
        let candidate_min = clamp(data.rect.xy + extra.geometry.xy + pixel, outer_min, outer_max);
        let candidate_max = clamp(data.rect.xy + extra.geometry.zw - pixel, candidate_min, outer_max);
        let span = candidate_max - candidate_min;
        let outer = outer_max - outer_min;
        if span.x * span.y > 0.2 * outer.x * outer.y {
            hole_min = candidate_min;
            hole_max = candidate_max;
        }
    }
    var low = outer_min;
    var high = vec2(outer_max.x, hole_min.y);
    switch (vertex / 6u) {
        case 1u: { low = vec2(outer_min.x, hole_max.y); high = outer_max; }
        case 2u: { low = vec2(outer_min.x, hole_min.y); high = vec2(hole_min.x, hole_max.y); }
        case 3u: { low = vec2(hole_max.x, hole_min.y); high = vec2(outer_max.x, hole_max.y); }
        default: {}
    }
    let corners = array(
        vec2(0.0, 0.0), vec2(1.0, 0.0), vec2(1.0, 1.0),
        vec2(0.0, 0.0), vec2(1.0, 1.0), vec2(0.0, 1.0),
    );
    let p = mix(low, high, corners[vertex % 6u]);
    let sigma = max(extra.shadow.w, 0.0);
    let half = data.rect.zw * 0.5 - vec2(3.0 * sigma);
    let r = clamp(data.shape.x + extra.shadow.z, 0.0, max(0.0, min(half.x, half.y)));
    let shaped = (u32(data.shape.w) & 2u) != 0u;
    let radii = select(vec4(r), extra.corners, shaped);
    let curve = select(2.0, data.curve, shaped);
    return ShadowOut(view.transform * vec4(p, 0.0, 1.0),
        p - (data.rect.xy + data.rect.zw * 0.5), half, radii,
        vec3(sigma, curve, f32(shaped)), data.color * data.opacity);
}

fn shadow_alpha(circular_shadow: bool, in: ShadowOut) -> f32 {
    let half = in.half;
    if any(half <= vec2(0.0)) { return 0.0; }
    let q = in.local;
    let radii = in.radii;
    let r = radii.x;
    let sigma = in.shape.x;
    let curve = in.shape.y;
    let shaped = !circular_shadow && in.shape.z != 0.0;
    let halo = 3.0 * sigma;
    if sigma < 0.3 {
        var distance = sd_rounded_box(q, half, r);
        if shaped {
            distance = sd_shaped_box(q, half, radii, curve);
        }
        return select(0.0, 1.0, distance <= 0.0);
    }

    let inv = 0.70710678 / sigma;
    let box_alpha = box_mass(half.x, q.x, inv, halo) * box_mass(half.y, q.y, inv, halo);
    let radius = max(max(radii.x, radii.y), max(radii.z, radii.w));
    // Discarded one-sided Gaussian tails beyond 3 sigma have mass below 0.00135.
    if radius <= 0.0 || any(abs(q) + vec2(halo) <= half - vec2(radius)) {
        return box_alpha;
    }
    var loss = 0.0;
    if !shaped {
        let folded = abs(q);
        let far_x = folded.x + half.x - r < halo;
        loss = circular_loss(folded, half, r, inv, halo, 1.0, far_x);
        if folded.y + half.y - r < halo {
            loss += circular_loss(folded, half, r, inv, halo, -1.0, far_x);
        }
    } else {
        let top = -half.y + max(radii.x, radii.y);
        let bottom = half.y - max(radii.z, radii.w);
        if top >= bottom {
            loss = shaped_loss(q, half, radii, curve, inv, halo, -half.y, half.y);
        } else {
            loss = shaped_loss(q, half, radii, curve, inv, halo, -half.y, top)
                 + shaped_loss(q, half, radii, curve, inv, halo, bottom, half.y);
        }
    }
    return clamp(box_alpha - loss, 0.0, 1.0);
}

fn fs_shadow_impl(in: ShadowOut, circular_shadow: bool) -> vec4<f32> {
    return in.color * shadow_alpha(circular_shadow, in) * clip_coverage(in.position.xy);
}

fn unpack_pair(v: f32) -> vec2<f32> {
    let hi = floor(v * 0.000244140625);
    let lo = v - hi * 4096.0;
    return vec2<f32>(hi, lo) * (1.0 / 4095.0);
}

fn unpack_border_color(packed_rg_ba: vec2<f32>) -> vec4<f32> {
    return vec4<f32>(unpack_pair(packed_rg_ba.x), unpack_pair(packed_rg_ba.y));
}

fn fs_main_impl(in: VertexOut, unclipped: bool, output_dither: bool, reduced_color_precision: bool) -> vec4<f32> {
    let data = in;
    let aa = geometry_aa(in.local_coverage.xy, in.aa);
    let p = in.local_coverage.xy;
    let extra = load_paint(data.paint_index);
    let kind = u32(data.shape.z);
    var color = vec4<f32>(0.0);

    if (kind == 4u) {
        // Clip mask target: write coverage of the rounded rect into r and a.
        let d = box_distance(data, p, extra.corners);
        let a = clamp(0.5 - d / aa, 0.0, 1.0);
        color = vec4<f32>(a, 0.0, 0.0, a);
    } else if (kind == 5u) {
        // Mesh: lyon wrote per-vertex coverage; the brush is the color.
        color = data.color;
    } else if (kind == 6u) {
        let d_out = box_distance(data, p, extra.corners);
        let out_cov = clamp(0.5 - d_out / aa, 0.0, 1.0);
        let widths = max(extra.geometry, vec4<f32>(0.0));
        let wt = widths.x;
        let wr = widths.y;
        let wb = widths.z;
        let wl = widths.w;
        let in_min = data.rect.xy + vec2<f32>(wl, wt);
        let in_max = data.rect.xy + data.rect.zw - vec2<f32>(wr, wb);
        var in_cov = 0.0;
        if (in_min.x < in_max.x && in_min.y < in_max.y) {
            let shaped = (u32(data.shape.w) & 2u) != 0u;
            let outer_radii = select(vec4<f32>(data.shape.x), extra.corners, shaped);
            let curve = select(2.0, data.curve, shaped);
            let in_radii = max(
                outer_radii - vec4<f32>(max(wl, wt), max(wr, wt), max(wr, wb), max(wl, wb)),
                vec4<f32>(0.0)
            );
            let in_half = (in_max - in_min) * 0.5;
            let in_center = (in_min + in_max) * 0.5;
            let d_in = sd_shaped_box(p - in_center, in_half, in_radii, curve);
            in_cov = clamp(0.5 - d_in / aa, 0.0, 1.0);
        }
        let mask = clamp(out_cov - in_cov, 0.0, 1.0);
        let dt = p.y - data.rect.y;
        let dr = (data.rect.x + data.rect.z) - p.x;
        let db = (data.rect.y + data.rect.w) - p.y;
        let dl = p.x - data.rect.x;
        let nt = select(1e9, dt / wt, wt > 0.0);
        let nr = select(1e9, dr / wr, wr > 0.0);
        let nb = select(1e9, db / wb, wb > 0.0);
        let nl = select(1e9, dl / wl, wl > 0.0);
        var packed = extra.shadow.xy;
        var best = nt;
        if (nr < best) {
            best = nr;
            packed = extra.shadow.zw;
        }
        if (nb < best) {
            best = nb;
            packed = extra.stroke.xy;
        }
        if (nl < best) {
            packed = extra.stroke.zw;
        }
        color = unpack_border_color(packed) * mask;
    } else {
        let d = box_distance(data, p, extra.corners);
        if (kind == 0u || kind == 2u) {
            let coverage = clamp(0.5 - d / aa, 0.0, 1.0);
            var brush = data.color;
            if ((u32(data.shape.w) & 1u) != 0u) {
                let sampled = paint_gradient(reduced_color_precision, extra, p, data.color);
                if (u32(extra.gradient.x) == 4u) {
                    brush = sampled;
                } else {
                    brush = sampled + data.color * (1.0 - sampled.a);
                }
            }
            color = brush * coverage;
        }
        if (kind == 1u || kind == 2u) {
            let w = max(data.shape.y, 0.0);
            let out_cov = clamp(0.5 - d / aa, 0.0, 1.0);
            let half = data.rect.zw * 0.5;
            var in_cov = 0.0;
            if (w < min(half.x, half.y)) {
                let shaped = (u32(data.shape.w) & 2u) != 0u;
                let outer_radii = select(vec4<f32>(data.shape.x), extra.corners, shaped);
                let curve = select(2.0, data.curve, shaped);
                let radii = max(outer_radii - vec4<f32>(w), vec4<f32>(0.0));
                let d_in = sd_shaped_box(p - data.rect.xy - half, half - vec2<f32>(w), radii, curve);
                in_cov = clamp(0.5 - d_in / aa, 0.0, 1.0);
            }
            let sc = clamp(out_cov - in_cov, 0.0, 1.0);
            let src = extra.stroke * sc;
            color = stroke_over(reduced_color_precision, src, color);
        }
    }

    if !unclipped {
        color = color * clip_coverage(in.position.xy);
    }
    color = color * data.opacity;
    if output_dither && color.a >= 1.0 && (u32(data.shape.w) & 1u) != 0u {
        let peak = max(color.r, max(color.g, color.b));
        // Fade out dark-gradient dithering where the linear channels are bright.
        if peak < 0.65 {
            let strength = 1.0 - smoothstep(0.40, 0.65, peak);
            return vec4(mix(color.rgb, dither_linear(color.rgb, in.position.xy), strength), color.a);
        }
    }
    return color;
}

fn fs_mesh_impl(in: MeshOut, reduced_color_precision: bool) -> vec4<f32> {
    let brush = load_paint(in.paint_index);
    var color = brush.corners;
    if brush.gradient.w != 0.0 {
        color = paint_gradient(reduced_color_precision, brush, in.local_coverage.xy, color);
    }
    return color * in.local_coverage.z * clip_coverage(in.position.xy);
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    return fs_main_impl(in, false, false, false);
}

@fragment
fn fs_main_half(in: VertexOut) -> @location(0) vec4<f32> {
    return fs_main_impl(in, false, false, true);
}

@fragment
fn fs_main_dither(in: VertexOut) -> @location(0) vec4<f32> {
    return fs_main_impl(in, false, true, false);
}

@fragment
fn fs_main_dither_half(in: VertexOut) -> @location(0) vec4<f32> {
    return fs_main_impl(in, false, true, true);
}

@fragment
fn fs_main_unclipped(in: VertexOut) -> @location(0) vec4<f32> {
    return fs_main_impl(in, true, false, false);
}

@fragment
fn fs_main_unclipped_half(in: VertexOut) -> @location(0) vec4<f32> {
    return fs_main_impl(in, true, false, true);
}

@fragment
fn fs_main_unclipped_dither(in: VertexOut) -> @location(0) vec4<f32> {
    return fs_main_impl(in, true, true, false);
}

@fragment
fn fs_main_unclipped_dither_half(in: VertexOut) -> @location(0) vec4<f32> {
    return fs_main_impl(in, true, true, true);
}

@fragment
fn fs_solid(in: SolidOut) -> @location(0) vec4<f32> {
    return fs_solid_impl(in, false);
}

@fragment
fn fs_solid_unclipped(in: SolidOut) -> @location(0) vec4<f32> {
    return fs_solid_impl(in, true);
}

@fragment
fn fs_shadow(in: ShadowOut) -> @location(0) vec4<f32> {
    return fs_shadow_impl(in, false);
}

@fragment
fn fs_shadow_circular(in: ShadowOut) -> @location(0) vec4<f32> {
    return fs_shadow_impl(in, true);
}

@fragment
fn fs_mesh(in: MeshOut) -> @location(0) vec4<f32> {
    return fs_mesh_impl(in, false);
}

@fragment
fn fs_mesh_half(in: MeshOut) -> @location(0) vec4<f32> {
    return fs_mesh_impl(in, true);
}
