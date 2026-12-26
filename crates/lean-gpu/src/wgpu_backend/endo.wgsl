// 12H: the inner view of virtual endoscopy. A camera inside the volume; for every pixel a ray in
// true perspective to the first place where the values rise to the wall level.
// Follows lean_volume::endo::picture step by step; see that module for the numbers.

struct Params {
    eye: vec4<f32>,     // voxel position of the camera; w = wall level
    inv0: vec4<f32>,    // rows of the matrix from millimetres to voxels; w = tangent of half the angle
    inv1: vec4<f32>,    // w = width by height
    inv2: vec4<f32>,    // w = step in mm
    forward: vec4<f32>, // patient; w = how far a ray is followed, mm
    right: vec4<f32>,   // w = width in pixels
    up: vec4<f32>,      // w = height in pixels
    top: vec4<f32>,     // size - 1; w = strength of the lamp
    base: vec4<f32>,    // colour of the wall; w = 1: the depth instead of the colour
};

@group(0) @binding(0) var<uniform> p: Params;
@group(0) @binding(1) var data: texture_3d<u32>;
// Per slice: slope, intercept and padding range, all on the biased stored code.
@group(0) @binding(2) var<storage, read> maps: array<vec4<f32>>;

const EDGE: vec3<f32> = vec3(0.04, 0.06, 0.11);
const INSIDE: vec3<f32> = vec3(0.20, 0.07, 0.06);

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let c = vec2(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4(c * 2.0 - 1.0, 0.0, 1.0);
}

// x = value, y = 1 when the voxel is data.
fn voxel(at: vec3<i32>) -> vec2<f32> {
    let code = f32(textureLoad(data, at, 0).r);
    let m = maps[at.z];
    if (code >= m.z && code <= m.w) {
        return vec2(0.0, 0.0);
    }
    return vec2(code * m.x + m.y, 1.0);
}

fn sample_at(q: vec3<f32>) -> vec2<f32> {
    let top = p.top.xyz;
    if (any(q < vec3(-1e-3)) || any(q > top + 1e-3)) {
        return vec2(0.0, 0.0);
    }
    let c = clamp(q, vec3(0.0), top);
    let base = min(floor(c), max(top - 1.0, vec3(0.0)));
    let f = c - base;
    var sum = 0.0;
    var weight = 0.0;
    for (var corner = 0u; corner < 8u; corner++) {
        let bit = vec3<f32>(f32(corner & 1u), f32((corner >> 1u) & 1u), f32((corner >> 2u) & 1u));
        let t = mix(1.0 - f, f, bit);
        let w = t.x * t.y * t.z;
        if (w > 0.0) {
            let v = voxel(vec3<i32>(min(base + bit, top)));
            if (v.y < 0.5) {
                // As on the processor: a place that touches padding has no value.
                return vec2(0.0, 0.0);
            }
            sum += v.x * w;
            weight += w;
        }
    }
    return vec2(sum / max(weight, 1e-6), 1.0);
}

fn value_or(q: vec3<f32>, fallback: f32) -> f32 {
    let s = sample_at(clamp(q, vec3(0.0), p.top.xyz));
    return select(fallback, s.x, s.y > 0.5);
}

fn to_voxels(v: vec3<f32>) -> vec3<f32> {
    return vec3(dot(p.inv0.xyz, v), dot(p.inv1.xyz, v), dot(p.inv2.xyz, v));
}

// Differences between the corners of two cubes around `q`, one and two voxels from it, in equal
// parts, carried into the patient.
fn gradient_at(q: vec3<f32>) -> vec3<f32> {
    let v = value_or(q, 0.0);
    var g = vec3(0.0);
    for (var i = 0; i < 16; i++) {
        let k = i % 8;
        let far = i >= 8;
        let sign = vec3(
            select(-1.0, 1.0, (k & 1) == 1),
            select(-1.0, 1.0, (k & 2) == 2),
            select(-1.0, 1.0, (k & 4) == 4),
        );
        let reach = select(1.0, 2.0, far);
        let weight = select(0.0625, 0.03125, far);
        g += sign * (value_or(q + sign * reach, v) * weight);
    }
    return p.inv0.xyz * g.x + p.inv1.xyz * g.y + p.inv2.xyz * g.z;
}

fn depth_colour(t: f32, kind: f32) -> vec4<f32> {
    let v = u32(clamp(round(t * 16.0), 0.0, 16777215.0));
    return vec4(f32((v >> 16u) & 255u), f32((v >> 8u) & 255u), f32(v & 255u), kind) / 255.0;
}

@fragment
fn fs(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let wall = p.eye.w;
    let probe = p.base.w > 0.5;
    let x = at.x / p.right.w * 2.0 - 1.0;
    let y = at.y / p.up.w * 2.0 - 1.0;
    let tan = p.inv0.w;
    let d = normalize(p.forward.xyz + p.right.xyz * (x * tan * p.inv1.w) - p.up.xyz * (y * tan));
    let dv = to_voxels(d);
    let eye = p.eye.xyz;
    let first = sample_at(eye);
    if (first.y < 0.5) {
        if (probe) { return depth_colour(0.0, 128.0); }
        return vec4(EDGE, 1.0);
    }
    if (first.x >= wall) {
        if (probe) { return depth_colour(0.0, 32.0); }
        return vec4(INSIDE, 1.0);
    }
    let step = p.inv2.w;
    let most = p.forward.w;
    var t = 0.0;
    // 0: nothing met, 1: wall, 2: the data ended.
    var kind = 0;
    loop {
        if (t >= most) { break; }
        let next = t + step;
        let s = sample_at(eye + dv * next);
        if (s.y < 0.5) {
            kind = 2;
            break;
        }
        if (s.x >= wall) {
            var lo = t;
            var hi = next;
            for (var i = 0; i < 7; i++) {
                let mid = 0.5 * (lo + hi);
                let m = sample_at(eye + dv * mid);
                if (m.y > 0.5 && m.x >= wall) {
                    hi = mid;
                } else {
                    lo = mid;
                }
            }
            t = 0.5 * (lo + hi);
            kind = 1;
            break;
        }
        t = next;
    }
    if (kind == 2) {
        if (probe) { return depth_colour(t, 128.0); }
        return vec4(EDGE, 1.0);
    }
    if (kind == 0) {
        if (probe) { return depth_colour(most, 64.0); }
        return vec4(0.0, 0.0, 0.0, 1.0);
    }
    if (probe) { return depth_colour(t, 255.0); }
    let q = eye + dv * t;
    let g = gradient_at(q);
    var n = -d;
    if (dot(g, g) > 1e-12) {
        n = -normalize(g);
    }
    if (dot(n, d) > 0.0) {
        n = -n;
    }
    let light = p.top.w;
    let facing = max(-dot(n, d), 0.0);
    let lit = (facing + 0.5) / 1.5;
    let reach = 30.0 * light;
    let fall = 1.0 / (1.0 + (t / reach) * (t / reach));
    let nv = to_voxels(n);
    let open = 0.5 * clamp((wall - value_or(q + nv * 1.5, wall)) / 150.0, 0.0, 1.0)
        + 0.5 * clamp((wall - value_or(q + nv * 4.0, wall)) / 150.0, 0.0, 1.0);
    let k = (0.04 + 0.06 * light + 0.90 * lit * fall + 0.10 * fall) * (0.55 + 0.45 * open);
    let shine = 0.10 * pow(facing, 24.0) * fall;
    let c = vec3(1.0) - exp(-1.8 * (p.base.rgb * (k * 1.3) + vec3(shine)));
    // Less than one level of noise: a wall that brightens slowly shows no bands of equal colour.
    let h = fract(sin(dot(at.xy, vec2(12.9898, 78.233))) * 43758.5453)
        + fract(sin(dot(at.xy, vec2(39.3468, 11.1351))) * 24634.6345)
        - 1.0;
    return vec4(c + vec3(h / 255.0), 1.0);
}
