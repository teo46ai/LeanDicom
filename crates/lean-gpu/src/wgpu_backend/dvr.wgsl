// Direct volume rendering: front-to-back ray march in voxel index space.
// Follows lean_volume::dvr::march step by step; see that module for the constants.

struct Params {
    o0: vec4<f32>,      // voxel position of the ray of pixel (0, 0)
    dx: vec4<f32>,      // voxel step per pixel to the right
    dy: vec4<f32>,      // voxel step per pixel down
    dir: vec4<f32>,     // voxel step per millimetre along the ray
    forward: vec4<f32>, // patient view direction
    inv0: vec4<f32>,    // rows of the inverse stack affine; w of the three: surface key light
    inv1: vec4<f32>,
    inv2: vec4<f32>,
    hi: vec4<f32>,      // size - 1; w = step in mm
    lut: vec4<f32>,     // lo, 1 / (hi - lo), shading, nearest
    clip: vec4<f32>,    // kept t range of the slab, kept value range
    more: vec4<f32>,    // smooth normal, cuts, 1 when a slab is set, 1 to skip empty blocks
    // 11E shaded surface (lean_volume::dvr::first_hit): x = 1 on, y/z thresholds,
    // w = side (0 above y, 1 below y, 2 band y..z).
    surf: vec4<f32>,
    tint: vec4<f32>,    // colour, w = 1 when material must be inside the body
    body: vec4<f32>,    // minimum thickness in mm, texel width, height, depth
};

// A cut in texel space: mask coordinates in 0..1 are dot(u.xyz, q) + u.w.
struct Cut {
    u: vec4<f32>,
    v: vec4<f32>,
    info: vec4<u32>,    // width, height, first word, keep
};

@group(0) @binding(0) var<uniform> p: Params;
@group(0) @binding(1) var data: texture_3d<u32>;
// Per slice: slope, intercept and padding range, all on the biased stored code.
@group(0) @binding(2) var<storage, read> maps: array<vec4<f32>>;
@group(0) @binding(3) var table: texture_2d<f32>;
@group(0) @binding(4) var<uniform> cuts: array<Cut, 16>;
@group(0) @binding(5) var<storage, read> bits: array<u32>;
// 11E: body extents (lean_volume::dvr::Body): rows, then columns, (first, last).
@group(0) @binding(6) var<storage, read> extents: array<vec2<f32>>;
// 12A.7: per 8³ texel block (with the next texel on each axis): lowest and highest calibrated
// value of its data voxels, and 1 where the body extents may reach into it.
@group(0) @binding(7) var<storage, read> blocks: array<vec4<f32>>;

const BLOCK: f32 = 8.0;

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
    let top = p.hi.xyz;
    if (any(q < vec3(-1e-3)) || any(q > top + 1e-3)) {
        return vec2(0.0, 0.0);
    }
    let c = clamp(q, vec3(0.0), top);
    if (p.lut.w > 0.5) {
        return voxel(vec3<i32>(c + 0.5));
    }
    let base = floor(c);
    let f = c - base;
    var sum = 0.0;
    var weight = 0.0;
    for (var corner = 0u; corner < 8u; corner++) {
        let bit = vec3<f32>(f32(corner & 1u), f32((corner >> 1u) & 1u), f32((corner >> 2u) & 1u));
        let t = mix(1.0 - f, f, bit);
        let w = t.x * t.y * t.z;
        if (w > 0.0) {
            let v = voxel(vec3<i32>(min(base + bit, top)));
            sum += v.x * v.y * w;
            weight += v.y * w;
        }
    }
    if (weight < 0.5) {
        return vec2(0.0, 0.0);
    }
    return vec2(sum / weight, 1.0);
}

fn value_or(q: vec3<f32>, fallback: f32) -> f32 {
    let s = sample_at(clamp(q, vec3(0.0), p.hi.xyz));
    return select(fallback, s.x, s.y > 0.5);
}

// Central differences, averaged over four offset points with the smooth normal. One loop with a
// uniform bound, so the sampling is compiled once (12A.7: DX12 pipeline creation took seconds
// with 24 inlined copies).
fn gradient_at(q: vec3<f32>, v: f32) -> vec3<f32> {
    let averaged = p.more.x > 0.5;
    let n = select(1, 4, averaged);
    var sum = vec3(0.0);
    for (var i = 0; i < n * 3; i++) {
        let k = i / 3;
        let a = i % 3;
        var c = q;
        if (averaged) {
            // (+,+,+), (+,-,-), (-,+,-), (-,-,+) half voxels.
            c = q + vec3(
                select(-0.5, 0.5, k < 2),
                select(-0.5, 0.5, k == 0 || k == 2),
                select(-0.5, 0.5, k == 0 || k == 3),
            );
        }
        let e = vec3(f32(a == 0), f32(a == 1), f32(a == 2));
        sum += e * ((value_or(c + e, v) - value_or(c - e, v)) * 0.5);
    }
    return sum / f32(n);
}

fn cut_away(q: vec3<f32>) -> bool {
    for (var i = 0; i < i32(p.more.y); i++) {
        let c = cuts[i];
        let x = dot(c.u.xyz, q) + c.u.w;
        let y = dot(c.v.xyz, q) + c.v.w;
        var inside = false;
        if (x >= 0.0 && x < 1.0 && y >= 0.0 && y < 1.0) {
            let col = min(u32(x * f32(c.info.x)), c.info.x - 1u);
            let row = min(u32(y * f32(c.info.y)), c.info.y - 1u);
            let at = row * c.info.x + col;
            inside = ((bits[c.info.z + at / 32u] >> (at % 32u)) & 1u) == 1u;
        }
        if (inside != (c.info.w == 1u)) {
            return true;
        }
    }
    return false;
}

fn field(v: f32) -> f32 {
    if (p.surf.w < 0.5) {
        return v - p.surf.y;
    }
    if (p.surf.w < 1.5) {
        return p.surf.y - v;
    }
    return min(v - p.surf.y, p.surf.z - v);
}

fn inside_body(q: vec3<f32>) -> bool {
    let size = vec3<i32>(p.body.yzw);
    let c = clamp(vec3<i32>(round(max(q, vec3(0.0)))), vec3(0), size - 1);
    let r = extents[c.z * size.y + c.y];
    let k = extents[size.z * size.y + c.z * size.x + c.x];
    return r.x < q.x && q.x < r.y && k.x < q.y && q.y < k.y;
}

fn material(q: vec3<f32>) -> bool {
    let s = sample_at(q);
    if (s.y < 0.5 || s.x < p.clip.z || s.x > p.clip.w || cut_away(q)) {
        return false;
    }
    if (p.tint.w > 0.5 && !inside_body(q)) {
        return false;
    }
    return field(s.x) >= 0.0;
}

// 12A.7 matte two-sided lighting (lean_volume::dvr::lit): low ambient, the head light as fill,
// a soft key from the upper left and a broad, weak highlight. `n` is a unit normal of either sign.
fn lit(rgb: vec3<f32>, n: vec3<f32>, forward: vec3<f32>, light: vec3<f32>) -> vec4<f32> {
    let facing = min(abs(dot(n, forward)), 1.0);
    let nv = select(n, -n, dot(n, forward) > 0.0);
    let key = max(dot(nv, light), 0.0);
    let half = normalize(light - forward);
    let shine = 0.05 * pow(max(dot(nv, half), 0.0), 12.0);
    let k = 0.18 + 0.28 * facing + 0.50 * key;
    return vec4(min(rgb * k + shine, vec3(1.0)), 1.0);
}

// Caps and unshaded surfaces: flat (lean_volume::dvr::SURFACE_CAP).
fn flat(rgb: vec3<f32>) -> vec4<f32> {
    return vec4(min(rgb * 0.80, vec3(1.0)), 1.0);
}

// surf.x = 2: tests read the depth of the hit, 1/16 mm in 24 bits, instead of the colour.
fn shade_hit(colour: vec4<f32>, t: f32) -> vec4<f32> {
    if (p.surf.x > 1.5) {
        let v = u32(clamp(round(t * 16.0), 0.0, 16777215.0));
        return vec4(f32((v >> 16u) & 255u), f32((v >> 8u) & 255u), f32(v & 255u), 255.0) / 255.0;
    }
    return colour;
}

struct Ray {
    o: vec3<f32>,
    d: vec3<f32>,
    near: f32,
    far: f32,
    step: f32,
    ok: bool,
};

// The ray of a pixel in texel space, clipped to the box and the slab.
fn ray(at: vec4<f32>) -> Ray {
    let pixel = floor(at.xy);
    var r: Ray;
    r.o = p.o0.xyz + p.dx.xyz * pixel.x + p.dy.xyz * pixel.y;
    r.d = p.dir.xyz;
    r.near = 0.0;
    r.far = 1e30;
    r.step = 0.0;
    r.ok = false;
    for (var a = 0; a < 3; a++) {
        if (abs(r.d[a]) < 1e-12) {
            if (r.o[a] < 0.0 || r.o[a] > p.hi[a]) {
                return r;
            }
            continue;
        }
        let t0 = -r.o[a] / r.d[a];
        let t1 = (p.hi[a] - r.o[a]) / r.d[a];
        r.near = max(r.near, min(t0, t1));
        r.far = min(r.far, max(t0, t1));
    }
    if (!(r.far > r.near)) {
        return r;
    }
    var nominal = p.hi.w;
    if (p.more.z > 0.5) {
        r.near = max(r.near, p.clip.x);
        r.far = min(r.far, p.clip.y);
        if (!(r.far > r.near)) {
            return r;
        }
        nominal = min(nominal, r.far - r.near);
    }
    // A long ray takes a longer step (MAX_SAMPLES of the reference): nothing is cut off.
    r.step = max(nominal, (r.far - r.near) / 8192.0);
    r.ok = true;
    return r;
}

// 12A.7: the values the surface can be made of, inside the kept value range.
fn wanted() -> vec2<f32> {
    var lo = p.clip.z;
    var hi = p.clip.w;
    if (p.surf.w < 0.5) {
        lo = max(lo, p.surf.y);
    } else if (p.surf.w < 1.5) {
        hi = min(hi, p.surf.y);
    } else {
        lo = max(lo, p.surf.y);
        hi = min(hi, p.surf.z);
    }
    return vec2(lo, hi);
}

// 12A.7: where the ray leaves the empty block of q, or -1 when q's block may hold material.
// A sample anywhere in the block reads only the block's texels, so none of them is material.
fn empty_until(r: Ray, q: vec3<f32>, want: vec2<f32>) -> f32 {
    let n = vec3<i32>(p.hi.xyz) / 8 + 1;
    let b = floor(q / BLOCK);
    let at = vec3<i32>(b);
    if (any(at < vec3(0)) || any(at >= n)) {
        return -1.0;
    }
    let c = blocks[(at.z * n.y + at.y) * n.x + at.x];
    let empty = c.y + (1e-3 + 1e-5 * abs(c.y)) < want.x
        || c.x - (1e-3 + 1e-5 * abs(c.x)) > want.y
        || (p.tint.w > 0.5 && c.z < 0.5);
    if (!empty) {
        return -1.0;
    }
    var exit = 1e30;
    for (var a = 0; a < 3; a++) {
        if (abs(r.d[a]) > 1e-12) {
            let plane = select(b[a], b[a] + 1.0, r.d[a] > 0.0) * BLOCK;
            exit = min(exit, (plane - r.o[a]) / r.d[a]);
        }
    }
    return exit;
}

// 11E shaded surface: lean_volume::dvr::first_hit as one loop with one material test per
// iteration (march, then bisection, then the thickness check), so the compiler inlines the
// sampling once.
@fragment
fn fs_surface(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let r = ray(at);
    if (!r.ok) {
        return vec4(0.0);
    }
    var count = 0;
    var pace = 0.0;
    if (p.body.x > 0.0) {
        pace = min(r.step, p.body.x * 0.25);
        count = min(i32(round(p.body.x / pace)), 4096);
    }
    // 12A.7: sample k is at t0 + k * step (no accumulated rounding), so skipped samples are
    // exactly the ones the march would have found empty.
    let t0 = r.near + r.step * 0.5;
    let skip = p.more.w > 0.5;
    let want = wanted();
    var k = 0;
    var t = t0;
    var before = false;
    var first = true;
    var mode = 0; // 0 march, 1 bisection, 2 thickness
    var a = 0.0;
    var b = 0.0;
    var halvings = 0;
    var hit = 0.0;
    var cap = false;
    var m = 0;
    var found = false;
    for (var n = 0; n < 262144; n++) {
        if (mode == 2 && (m >= count || hit + pace * f32(m) >= r.far)) {
            found = true;
            break;
        }
        if (mode == 0 && !(t < r.far)) {
            break;
        }
        if (mode == 0 && skip) {
            let exit = empty_until(r, r.o + r.d * t, want);
            if (exit >= 0.0) {
                // The samples before the exit lie in the block: none is material.
                k = max(k + 1, i32(ceil((exit - t0) / r.step - 0.01)));
                t = t0 + f32(k) * r.step;
                before = false;
                first = false;
                continue;
            }
        }
        var s = t;
        if (mode == 1) {
            s = (a + b) * 0.5;
        } else if (mode == 2) {
            s = hit + pace * f32(m);
        }
        let now = material(r.o + r.d * s);
        if (mode == 0) {
            if (now && !before) {
                if (first) {
                    hit = t;
                    cap = true;
                    mode = 2;
                    m = 0;
                } else {
                    a = t - r.step;
                    b = t;
                    halvings = 0;
                    mode = 1;
                }
            } else {
                before = now;
                first = false;
                k++;
                t = t0 + f32(k) * r.step;
            }
        } else if (mode == 1) {
            if (now) {
                b = s;
            } else {
                a = s;
            }
            halvings++;
            if (halvings == 8) {
                hit = b;
                cap = false;
                mode = 2;
                m = 0;
            }
        } else if (now) {
            m++;
        } else {
            // Too thin: go on marching after the candidate.
            before = true;
            first = false;
            k++;
            t = t0 + f32(k) * r.step;
            mode = 0;
        }
    }
    if (!found) {
        return vec4(0.0);
    }
    if (cap || p.lut.z < 0.5) {
        return shade_hit(flat(p.tint.rgb), hit);
    }
    let q = r.o + r.d * hit;
    let v = value_or(q, 0.0);
    let gv = gradient_at(q, v);
    let g = p.inv0.xyz * gv.x + p.inv1.xyz * gv.y + p.inv2.xyz * gv.z;
    let len = length(g);
    // A flat neighbourhood faces the viewer.
    var n = -p.forward.xyz;
    if (len > 1e-6) {
        n = g / len;
    }
    let light = vec3(p.inv0.w, p.inv1.w, p.inv2.w);
    return shade_hit(lit(p.tint.rgb, n, p.forward.xyz, light), hit);
}

@fragment
fn fs(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let r = ray(at);
    if (!r.ok) {
        return vec4(0.0);
    }
    let o = r.o;
    let d = r.d;
    let near = r.near;
    let far = r.far;
    let step = r.step;
    var out = vec4(0.0);
    var t = near + step * 0.5;
    for (var n = 0; n < 8193 && t < far && out.a < 0.98; n++) {
        let q = o + d * t;
        t += step;
        let s = sample_at(q);
        if (s.y < 0.5 || s.x < p.clip.z || s.x > p.clip.w) {
            continue;
        }
        let index = i32(clamp(round((s.x - p.lut.x) * p.lut.y * 1023.0), 0.0, 1023.0));
        let c = textureLoad(table, vec2(index, 0), 0);
        if (c.a <= 0.0 || cut_away(q)) {
            continue;
        }
        var rgb = c.rgb;
        if (p.lut.z > 0.5) {
            let gv = gradient_at(q, s.x);
            let g = p.inv0.xyz * gv.x + p.inv1.xyz * gv.y + p.inv2.xyz * gv.z;
            let len = length(g);
            if (len * p.lut.y > 1e-3) {
                let facing = min(abs(dot(g, p.forward.xyz)) / len, 1.0);
                rgb = min(rgb * (0.35 + 0.65 * facing) + 0.12 * pow(facing, 40.0), vec3(1.0));
            }
        }
        let a = 1.0 - pow(1.0 - c.a, step);
        let left = 1.0 - out.a;
        out += vec4(left * a * rgb, left * a);
    }
    return out;
}

// 12E: the layered soft tissue look (lean_volume::dvr::march with a `layered` surface): opacity
// per millimetre weighted by the gradient, matte light at the borders, a little less colour with
// depth. Blocks without visible values are skipped; the samples are the same without skipping.
@fragment
fn fs_tissue(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    let r = ray(at);
    if (!r.ok) {
        return vec4(0.0);
    }
    let wide = select(1.0, 1.5, p.more.x > 0.5);
    let light = vec3(p.inv0.w, p.inv1.w, p.inv2.w);
    let t0 = r.near + r.step * 0.5;
    let skip = p.more.w > 0.5;
    let want = wanted();
    var out = vec4(0.0);
    var front = -1.0;
    var tone = 0.80;
    var k = 0;
    for (var n = 0; n < 8193 && out.a < 0.98; n++) {
        // Behind much coverage every second sample is taken, for twice the length. The even
        // positions are fixed, so that skipping empty blocks does not move them.
        var length_mm = r.step;
        if (out.a >= 0.6) {
            k += k & 1;
            length_mm = 2.0 * r.step;
        }
        let t = t0 + f32(k) * r.step;
        if (!(t < r.far)) {
            break;
        }
        let q = r.o + r.d * t;
        if (skip) {
            let exit = empty_until(r, q, want);
            if (exit >= 0.0) {
                k = max(k + 1, i32(ceil((exit - t0) / r.step - 0.01)));
                continue;
            }
        }
        k++;
        let s = sample_at(q);
        if (s.y < 0.5 || s.x < p.clip.z || s.x > p.clip.w) {
            continue;
        }
        let index = i32(clamp(round((s.x - p.lut.x) * p.lut.y * 1023.0), 0.0, 1023.0));
        let c = textureLoad(table, vec2(index, 0), 0);
        if (c.a <= 0.0 || cut_away(q)) {
            continue;
        }
        var g = vec3(0.0);
        let solid = smoothstep(-20.0, 10.0, s.x - p.surf.z);
        if (solid > 0.0) {
            var gv = vec3(0.0);
            for (var i = 0; i < 6; i++) {
                let a = i / 2;
                let side = select(-wide, wide, (i & 1) == 0);
                let e = vec3(f32(a == 0), f32(a == 1), f32(a == 2)) * side;
                gv += e * value_or(q + e, s.x);
            }
            gv /= 2.0 * wide * wide;
            g = p.inv0.xyz * gv.x + p.inv1.xyz * gv.y + p.inv2.xyz * gv.z;
        }
        let slope = length(g);
        let edge = solid * slope * slope / (slope * slope + 625.0);
        let soft = 1.0 - smoothstep(130.0, 220.0, s.x - p.surf.z);
        let skin = 1.0 - 0.96 * soft * smoothstep(80.0, 220.0, slope);
        let alpha = min(c.a * (0.45 + 1.25 * edge) * skin, 0.995);
        tone = 0.80 + (tone - 0.80) * exp(-length_mm / 12.0);
        if (p.lut.z > 0.5 && slope > 1e-6) {
            let n = g / slope;
            // Side on, the lit side of a two-sided normal is undefined: no light from there.
            let sure = smoothstep(0.0, 0.2, abs(dot(n, p.forward.xyz)));
            tone = mix(tone, lit(vec3(1.0), n, p.forward.xyz, light).r * 1.15, edge * sure);
        }
        if (front < 0.0 && out.a >= 0.12) {
            front = t;
        }
        let deep = select(0.0, t - front, front >= 0.0);
        let fade = 1.0 - 0.35 * (1.0 - exp(-deep / 60.0));
        let rgb = min(c.rgb * tone * fade, vec3(1.0));
        let a = 1.0 - pow(1.0 - alpha, length_mm);
        let left = 1.0 - out.a;
        out += vec4(left * a * rgb, left * a);
    }
    return out;
}
