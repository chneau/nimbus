struct FlowParams {
    src: vec2<f32>,
    flow: vec2<f32>,
    alpha: f32,
    range: f32,
    _pad: vec2<f32>,
};

@group(0) @binding(0) var<uniform> p: FlowParams;
@group(0) @binding(1) var prev_tex: texture_2d<f32>;
@group(0) @binding(2) var curr_tex: texture_2d<f32>;
@group(0) @binding(3) var flow_out: texture_storage_2d<rgba8unorm, write>;

const BLOCK_SIZE: i32 = 16;
const COARSE_STEP: i32 = 8;
const FINE_STEP: i32 = 2;
const FLOW_RANGE: f32 = 20.0;

fn luma_at(t: texture_2d<f32>, pos: vec2<i32>) -> f32 {
    let limit = vec2<i32>(i32(p.src.x), i32(p.src.y)) - vec2<i32>(1);
    let q = clamp(pos, vec2<i32>(0), limit);
    let rgb = textureLoad(t, q, 0).rgb;
    return dot(rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
}

fn block_cost(center: vec2<i32>, motion: vec2<i32>) -> f32 {
    var cost = abs(luma_at(curr_tex, center) - luma_at(prev_tex, center - motion));
    cost += abs(luma_at(curr_tex, center + vec2<i32>(-5, -5)) - luma_at(prev_tex, center + vec2<i32>(-5, -5) - motion));
    cost += abs(luma_at(curr_tex, center + vec2<i32>(5, -5)) - luma_at(prev_tex, center + vec2<i32>(5, -5) - motion));
    cost += abs(luma_at(curr_tex, center + vec2<i32>(-5, 5)) - luma_at(prev_tex, center + vec2<i32>(-5, 5) - motion));
    cost += abs(luma_at(curr_tex, center + vec2<i32>(5, 5)) - luma_at(prev_tex, center + vec2<i32>(5, 5) - motion));
    return cost * 0.2 + length(vec2<f32>(motion)) * 0.0008;
}

@compute @workgroup_size(8, 8)
fn cs_motion(@builtin(global_invocation_id) id: vec3<u32>) {
    let flow_size = vec2<i32>(i32(p.flow.x), i32(p.flow.y));
    let gid = vec2<i32>(id.xy);
    if (gid.x >= flow_size.x || gid.y >= flow_size.y) {
        return;
    }
    let src_limit = vec2<i32>(i32(p.src.x), i32(p.src.y)) - vec2<i32>(1);
    let center = clamp(
        gid * BLOCK_SIZE + vec2<i32>(BLOCK_SIZE / 2),
        vec2<i32>(0),
        src_limit,
    );
    var best_motion = vec2<i32>(0, 0);
    var best_cost = block_cost(center, best_motion);
    for (var y = -2; y <= 2; y++) {
        for (var x = -2; x <= 2; x++) {
            let motion = vec2<i32>(x, y) * COARSE_STEP;
            let cost = block_cost(center, motion);
            if (cost + 0.0001 < best_cost) {
                best_cost = cost;
                best_motion = motion;
            }
        }
    }
    let coarse = best_motion;
    for (var y = -2; y <= 2; y++) {
        for (var x = -2; x <= 2; x++) {
            let motion = coarse + vec2<i32>(x, y) * FINE_STEP;
            let cost = block_cost(center, motion);
            if (cost + 0.0001 < best_cost) {
                best_cost = cost;
                best_motion = motion;
            }
        }
    }
    let confidence = clamp(1.0 - best_cost * 7.0, 0.0, 1.0);
    let encoded = vec2<f32>(best_motion) / (2.0 * FLOW_RANGE) + 0.5;
    textureStore(
        flow_out,
        gid,
        vec4<f32>(encoded.x, encoded.y, confidence, 1.0),
    );
}
