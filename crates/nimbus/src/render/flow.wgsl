struct FlowParams {
    src: vec2<f32>,
    flow: vec2<f32>,
    alpha: f32,
    range: f32,
    _pad: vec2<f32>,
};

@group(0) @binding(0) var<uniform> p: FlowParams;
@group(0) @binding(1) var samp: sampler;
@group(0) @binding(2) var curr_tex: texture_2d<f32>;
@group(0) @binding(3) var flow_tex: texture_2d<f32>;

const FLOW_RANGE: f32 = 20.0;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) i: u32) -> VsOut {
    let x = f32((i << 1u) & 2u);
    let y = f32(i & 2u);
    var out: VsOut;
    out.pos = vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
    out.uv = vec2<f32>(x, y);
    return out;
}

@fragment
fn fs_flow(in: VsOut) -> @location(0) vec4<f32> {
    let base = textureSampleLevel(curr_tex, samp, in.uv, 0.0).rgb;
    let f = textureSampleLevel(flow_tex, samp, in.uv, 0.0);
    let motion_px = (f.xy - vec2<f32>(0.5)) * (2.0 * FLOW_RANGE);
    let motion_uv = motion_px / p.src;
    let pred_uv = in.uv - motion_uv * p.alpha;
    if (
        pred_uv.x < 0.0 || pred_uv.x > 1.0 ||
        pred_uv.y < 0.0 || pred_uv.y > 1.0
    ) {
        return vec4<f32>(base, 1.0);
    }
    let warped = textureSampleLevel(curr_tex, samp, pred_uv, 0.0).rgb;
    let weight = smoothstep(0.15, 0.65, f.z);
    return vec4<f32>(mix(base, warped, weight), 1.0);
}
