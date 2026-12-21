struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@group(0) @binding(0) var samp: sampler;
@group(0) @binding(1) var tex: texture_2d<f32>;

@vertex
fn vs_main(@builtin(vertex_index) i: u32) -> VsOut {
    let x = f32((i << 1u) & 2u);
    let y = f32(i & 2u);
    var out: VsOut;
    out.pos = vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
    out.uv = vec2<f32>(x, y);
    return out;
}

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let lo = c / vec3<f32>(12.92);
    let hi = pow((c + vec3<f32>(0.055)) / vec3<f32>(1.055), vec3<f32>(2.4));
    return select(hi, lo, c <= vec3<f32>(0.04045));
}

fn linear_to_srgb(c: vec3<f32>) -> vec3<f32> {
    let lo = c * vec3<f32>(12.92);
    let hi = vec3<f32>(1.055) * pow(max(c, vec3<f32>(0.0)), vec3<f32>(1.0 / 2.4)) - vec3<f32>(0.055);
    return select(hi, lo, c <= vec3<f32>(0.0031308));
}

fn bt709_to_bt2020(c: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(
        0.6274040 * c.r + 0.3292820 * c.g + 0.0433136 * c.b,
        0.0690970 * c.r + 0.9195404 * c.g + 0.0113612 * c.b,
        0.0163916 * c.r + 0.0880132 * c.g + 0.8955950 * c.b,
    );
}

fn encode_pq(c: vec3<f32>) -> vec3<f32> {
    let m1 = 0.1593017578125;
    let m2 = 78.84375;
    let c1 = 0.8359375;
    let c2 = 18.8515625;
    let c3 = 18.6875;
    let v = pow(max(c, vec3<f32>(0.0)), vec3<f32>(m1));
    let num = vec3<f32>(c1) + vec3<f32>(c2) * v;
    let den = vec3<f32>(1.0) + vec3<f32>(c3) * v;
    return pow(num / den, vec3<f32>(m2));
}

fn encode_hlg(c: vec3<f32>) -> vec3<f32> {
    let a = 0.17883277;
    let b = 0.28466892;
    let cc = 0.55991073;
    let x = max(c, vec3<f32>(0.0));
    let lo = sqrt(vec3<f32>(3.0) * x);
    let hi = vec3<f32>(a) * log(max(vec3<f32>(12.0) * x - vec3<f32>(b), vec3<f32>(1e-6))) + vec3<f32>(cc);
    return clamp(select(hi, lo, x <= vec3<f32>(1.0 / 12.0)), vec3<f32>(0.0), vec3<f32>(1.0));
}

fn source_linear(in: VsOut) -> vec3<f32> {
    let encoded = textureSampleLevel(tex, samp, in.uv, 0.0).rgb;
    return srgb_to_linear(clamp(encoded, vec3<f32>(0.0), vec3<f32>(1.0)));
}

fn expand_chroma(c: vec3<f32>) -> vec3<f32> {
    let luma = dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
    return clamp(mix(vec3<f32>(luma), c, vec3<f32>(1.12)), vec3<f32>(0.0), vec3<f32>(1.0));
}

@fragment
fn fs_pq(in: VsOut) -> @location(0) vec4<f32> {
    let linear = bt709_to_bt2020(expand_chroma(source_linear(in)) * (350.0 / 10000.0));
    return vec4<f32>(clamp(encode_pq(linear), vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
}

@fragment
fn fs_hlg(in: VsOut) -> @location(0) vec4<f32> {
    let linear = bt709_to_bt2020(expand_chroma(source_linear(in)) * 0.265);
    return vec4<f32>(encode_hlg(linear), 1.0);
}

@fragment
fn fs_extended_srgb(in: VsOut) -> @location(0) vec4<f32> {
    let linear = source_linear(in);
    return vec4<f32>(clamp(linear_to_srgb(linear), vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
}

@fragment
fn fs_extended_srgb_linear(in: VsOut) -> @location(0) vec4<f32> {
    let linear = source_linear(in);
    return vec4<f32>(clamp(linear, vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
}
