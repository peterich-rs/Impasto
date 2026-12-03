// Textured quads, including external images and resolved paths.
@group(1) @binding(0) var image_tex: texture_2d<f32>;
@group(1) @binding(1) var image_sampler: sampler;
@group(2) @binding(0) var clip_mask_tex: texture_2d<f32>;
@group(2) @binding(1) var clip_mask_sampler: sampler;

struct ImageVertex {
    @location(0) rect: vec4<f32>,
    @location(1) uv: vec4<f32>,
    @location(2) color: vec4<f32>,
    @location(3) info: vec4<u32>,
};

struct VertexOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) @interpolate(flat) color: vec4<f32>,
    @location(2) @interpolate(flat) info: vec4<u32>,
    @location(3) @interpolate(flat) state: u32,
};

@vertex
fn vs_main(@builtin(vertex_index) vertex: u32, data: ImageVertex) -> VertexOut {
    let corners = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 0.0), vec2<f32>(1.0, 1.0),
        vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 1.0), vec2<f32>(0.0, 1.0)
    );
    let unit = corners[vertex];
    let scene = data.rect.xy + unit * data.rect.zw;
    var out: VertexOut;
    let state = data.info.y;
    out.position = view.transform * vec4<f32>(scene, 0.0, 1.0);
    var uv = mix(data.uv.xy, data.uv.zw, unit);
    if (data.info.z & 4u) != 0u { uv.x = 1.0 - uv.x; }
    switch (data.info.z & 3u) {
        case 1u: { uv = vec2(uv.y, 1.0 - uv.x); }
        case 2u: { uv = vec2(1.0) - uv; }
        case 3u: { uv = vec2(1.0 - uv.y, uv.x); }
        default: {}
    }
    out.uv = uv;
    out.color = data.color;
    out.info = data.info;
    out.state = state;
    return out;
}

fn fs_main_impl(in: VertexOut, unclipped: bool) -> vec4<f32> {
    let data = in;
    let flags = data.info.x & 255u;
    let dx = dpdx(in.uv);
    let dy = dpdy(in.uv);
    var texel: vec4<f32>;
    if ((flags & 5u) != 0u) {
        texel = textureSampleLevel(image_tex, image_sampler, in.uv, 0.0);
    } else {
        texel = textureSampleGrad(image_tex, image_sampler, in.uv, dx, dy);
    }
    // Uploads and offscreen targets are already premultiplied in linear
    // space. Core Video BGRA surfaces are premultiplied in sRGB instead.
    var rgb = texel.rgb;
    if ((flags & 2u) != 0u) {
        let straight = clamp(rgb / max(texel.a, 1e-6), vec3<f32>(0.0), vec3<f32>(1.0));
        let linear = select(straight / 12.92, pow((straight + 0.055) / 1.055, vec3<f32>(2.4)), straight > vec3<f32>(0.04045));
        rgb = linear * texel.a;
    }
    let rgb_with_tint = select(rgb, vec3<f32>(texel.a), (flags & 32u) != 0u);
    let color = vec4<f32>(rgb_with_tint, texel.a) * data.color;
    if unclipped { return color; }
    return color * clip_coverage(in.position.xy);
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    return fs_main_impl(in, false);
}

@fragment
fn fs_main_unclipped(in: VertexOut) -> @location(0) vec4<f32> {
    return fs_main_impl(in, true);
}
