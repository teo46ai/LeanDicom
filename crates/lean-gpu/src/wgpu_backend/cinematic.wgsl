// 12F Cinematic Render: progressive volume path tracing in the shared volume texture.
//
// Adapted from the owner's CDVR engine (cinematic_pt.wgsl): delta tracking over macro cells,
// ratio tracking towards the lamps, a surface/volume mix by gradient, next event estimation to two
// soft lamps, a dome seen by scattered rays and an R2 pixel sequence. Changed here: extinction per
// patient millimetre; calibration, padding, slab and cuts of LeanDicom; an orthographic camera; no
// step limit that ends a long ray early; gradients through the inverse stack transform.
//
// Positions are voxel positions (nodes 0..size - 1), distances along a ray are millimetres.

struct Scene {
    o0: vec4<f32>,      // voxel position of the ray of pixel corner (0, 0); w = its depth, mm
    dx: vec4<f32>,      // voxel step per pixel to the right; w = depth the colour is read at, mm
    dy: vec4<f32>,      // voxel step per pixel down; w = steps of the colour read
    forward: vec4<f32>, // patient view direction; w = surface rate of a gradient
    inv0: vec4<f32>,    // rows of the inverse stack affine
    inv1: vec4<f32>,
    inv2: vec4<f32>,
    top: vec4<f32>,     // size - 1; w = highest extinction of the table
    lut: vec4<f32>,     // lowest value, texels per value, last texel, 1 to skip empty cells
    slab: vec4<f32>,    // depth of a voxel position: dot(xyz, q) + w
    range: vec4<f32>,   // kept depths, 1 when a slab is set, limit of one scattered contribution
    key: vec4<f32>,     // patient direction to the lamp, tangent of its radius
    key_rgb: vec4<f32>,
    rim: vec4<f32>,
    rim_rgb: vec4<f32>,
    rig0: vec4<f32>,    // rig axes in the patient: right, up, towards; w of the first: dome power
    rig1: vec4<f32>,
    rig2: vec4<f32>,
    cells: vec4<u32>,   // macro cells; w = cuts
    image: vec4<u32>,   // width, height of the buffers; first pixel of them in the whole image
    count: vec4<u32>,   // samples before, samples now, bounces, seed
    // Patient direction of the ray of pixel corner (0, 0), its change per pixel right and down (zero
    // for parallel rays). In a perspective `dx` and `dy` are zero instead: one eye.
    ray0: vec4<f32>,
    rayx: vec4<f32>,
    rayy: vec4<f32>,
};

// A cut in texel space: mask coordinates in 0..1 are dot(u.xyz, q) + u.w, divided by the same of w
// (1 for a cut drawn on a parallel view, the depth before the eye for a perspective).
struct Cut {
    u: vec4<f32>,
    v: vec4<f32>,
    w: vec4<f32>,
    info: vec4<u32>,    // width, height, first word, keep
};

@group(0) @binding(0) var<uniform> s: Scene;
@group(0) @binding(1) var data: texture_3d<u32>;
// Per slice: slope, intercept and padding range, all on the biased stored code.
@group(0) @binding(2) var<storage, read> maps: array<vec4<f32>>;
@group(0) @binding(3) var table: texture_2d<f32>;
@group(0) @binding(4) var bounds: texture_3d<f32>;
@group(0) @binding(5) var<uniform> cuts: array<Cut, 16>;
@group(0) @binding(6) var<storage, read> bits: array<u32>;
// Mean light and coverage.
@group(0) @binding(7) var<storage, read_write> light: array<vec4<f32>>;
// Half floats: normal xy; normal z, depth; albedo rg; albedo b, mean square of the luminance.
@group(0) @binding(8) var<storage, read_write> guide: array<vec4<u32>>;

const PI: f32 = 3.14159265;
const TAU: f32 = 6.28318531;
const CELL: f32 = 4.0;

fn random(state: ptr<function, u32>) -> f32 {
    let old = *state;
    *state = old * 747796405u + 2891336453u;
    let word = ((old >> ((old >> 28u) + 4u)) ^ old) * 277803737u;
    return f32(((word >> 22u) ^ word) >> 8u) * (1.0 / 16777216.0);
}

fn corner(at: vec3<i32>, m: vec4<f32>, w: f32) -> vec2<f32> {
    let code = f32(textureLoad(data, at, 0).r);
    let valid = select(w, 0.0, code >= m.z && code <= m.w);
    return vec2((code * m.x + m.y) * valid, valid);
}

// x = value, y = 1 when at least half of the neighbourhood is data. Each voxel is calibrated with
// its own slice before anything is mixed.
fn sample_at(q: vec3<f32>) -> vec2<f32> {
    let c = clamp(q, vec3(0.0), s.top.xyz);
    let a = vec3<i32>(c);
    let b = min(a + 1, vec3<i32>(s.top.xyz));
    let f = c - vec3<f32>(a);
    let g = 1.0 - f;
    let m0 = maps[a.z];
    let m1 = maps[b.z];
    var sum = corner(a, m0, g.x * g.y * g.z);
    sum += corner(vec3(b.x, a.y, a.z), m0, f.x * g.y * g.z);
    sum += corner(vec3(a.x, b.y, a.z), m0, g.x * f.y * g.z);
    sum += corner(vec3(b.x, b.y, a.z), m0, f.x * f.y * g.z);
    sum += corner(vec3(a.x, a.y, b.z), m1, g.x * g.y * f.z);
    sum += corner(vec3(b.x, a.y, b.z), m1, f.x * g.y * f.z);
    sum += corner(vec3(a.x, b.y, b.z), m1, g.x * f.y * f.z);
    sum += corner(b, m1, f.x * f.y * f.z);
    if (sum.y < 0.5) {
        return vec2(0.0, 0.0);
    }
    return vec2(sum.x / sum.y, 1.0);
}

// One voxel of the neighbourhood, chosen by its interpolation weight: the mean over the samples is
// an interpolation too, for one read instead of eight. For light and scattered rays only.
fn sample_near(q: vec3<f32>, rng: ptr<function, u32>) -> vec2<f32> {
    let r = vec3(random(rng), random(rng), random(rng));
    let at = vec3<i32>(clamp(floor(q + r), vec3(0.0), s.top.xyz));
    return corner(at, maps[at.z], 1.0);
}

fn cut_away(q: vec3<f32>) -> bool {
    for (var i = 0u; i < s.cells.w; i++) {
        let c = cuts[i];
        let far = dot(c.w.xyz, q) + c.w.w;
        let x = (dot(c.u.xyz, q) + c.u.w) / max(far, 1e-6);
        let y = (dot(c.v.xyz, q) + c.v.w) / max(far, 1e-6);
        var inside = false;
        if (far > 0.0 && x >= 0.0 && x < 1.0 && y >= 0.0 && y < 1.0) {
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

fn looked_up(v: f32, row: i32) -> vec4<f32> {
    let at = clamp((v - s.lut.x) * s.lut.y, 0.0, s.lut.z);
    let i = floor(at);
    let a = textureLoad(table, vec2(i32(i), row), 0);
    let b = textureLoad(table, vec2(i32(min(i + 1.0, s.lut.z)), row), 0);
    return mix(a, b, at - i);
}

// Patient direction to voxels per millimetre.
fn voxels(d: vec3<f32>) -> vec3<f32> {
    return vec3(dot(s.inv0.xyz, d), dot(s.inv1.xyz, d), dot(s.inv2.xyz, d));
}

// The part of a ray inside the volume and the slab; empty when x >= y.
fn inside(o: vec3<f32>, d: vec3<f32>) -> vec2<f32> {
    // An axis the ray hardly moves along gets a tiny step: inside it never leaves, outside it never
    // arrives.
    let v = select(d, vec3(1e-9), abs(d) < vec3(1e-9));
    let t0 = -o / v;
    let t1 = (s.top.xyz - o) / v;
    let first = min(t0, t1);
    let last = max(t0, t1);
    var near = max(max(first.x, first.y), max(first.z, 0.0));
    var far = min(min(last.x, last.y), last.z);
    if (s.range.z > 0.5) {
        let at = dot(s.slab.xyz, o) + s.slab.w;
        let rate = dot(s.slab.xyz, d);
        if (abs(rate) < 1e-6) {
            if (at < s.range.x || at > s.range.y) {
                return vec2(1.0, 0.0);
            }
        } else {
            let a = (s.range.x - at) / rate;
            let b = (s.range.y - at) / rate;
            near = max(near, min(a, b));
            far = min(far, max(a, b));
        }
    }
    return vec2(near, far);
}

struct Walk {
    // Distance and value of the event; t < 0 when the ray left.
    t: f32,
    value: f32,
    // Ratio tracking: the part of the light that gets through.
    clear: f32,
};

// Walks o + d·t through the macro cells. `ratio` false: delta tracking, stops at a scattering event
// drawn from the exact free path distribution. True: estimates the transmittance. The walk visits
// every cell of its span; there is no budget that could drop the far end.
fn walk(o: vec3<f32>, d: vec3<f32>, ratio: bool, exact: bool, rng: ptr<function, u32>) -> Walk {
    var out: Walk;
    out.t = -1.0;
    out.value = 0.0;
    out.clear = 1.0;
    let span = inside(o, d);
    if (!(span.x < span.y)) {
        return out;
    }
    let count = vec3<i32>(s.cells.xyz);
    var t = span.x;
    // Written on whole vectors: FXC refuses assignments to a component chosen in a loop.
    let still = abs(d) < vec3(1e-9);
    let v = select(d, vec3(1e-9), still) / CELL;
    let ahead = max(sign(v), vec3(0.0));
    let start = o / CELL;
    // Cells are found from a point a hair further on, so that a border belongs to the next one.
    let hair = 1e-4 / max(abs(v.x), max(abs(v.y), abs(v.z)));
    // A ray crosses fewer cells than this, a hair's step at a border included.
    let most = 2 * (count.x + count.y + count.z) + 6;
    for (var i = 0; i < most; i++) {
        let cell = clamp(vec3<i32>(floor(start + v * (t + hair))), vec3(0), count - 1);
        var bound = s.top.w;
        if (s.lut.w > 0.5) {
            bound = textureLoad(bounds, cell, 0).r;
        }
        // An empty cell knows how far its empty surroundings reach.
        let reach = max(-bound - 1.0, 0.0);
        let edge = vec3<f32>(cell) + mix(vec3(-reach), vec3(1.0 + reach), ahead);
        let gone = select((edge - start) / v, vec3(1e30), still);
        let leave = max(min(min(gone.x, min(gone.y, gone.z)), span.y), t + hair);
        if (bound > 0.0) {
            var at = t;
            loop {
                at -= log(max(1.0 - random(rng), 1e-7)) / bound;
                if (!(at < leave)) {
                    break;
                }
                let q = o + d * at;
                var v: vec2<f32>;
                if (exact) {
                    v = sample_at(q);
                } else {
                    v = sample_near(q, rng);
                }
                if (v.y < 0.5) {
                    continue;
                }
                let sigma = looked_up(v.x, 0).w;
                if (sigma <= 0.0 || (s.cells.w > 0u && cut_away(q))) {
                    continue;
                }
                if (ratio) {
                    out.clear *= max(1.0 - sigma / bound, 0.0);
                    if (out.clear < 0.03) {
                        // Unbiased early end.
                        if (random(rng) > 0.25) {
                            out.clear = 0.0;
                            return out;
                        }
                        out.clear *= 4.0;
                    }
                } else if (random(rng) * bound < sigma) {
                    out.t = at;
                    out.value = v.x;
                    return out;
                }
            }
        }
        t = leave;
        if (t >= span.y) {
            break;
        }
    }
    return out;
}

// Patient gradient per millimetre by central differences. The point is moved by up to half a voxel,
// so the mean over the samples is the smoothed gradient at no extra cost.
fn gradient_at(q: vec3<f32>, v: f32, exact: bool, rng: ptr<function, u32>) -> vec3<f32> {
    let c = q + vec3(random(rng), random(rng), random(rng)) - 0.5;
    var g = vec3(0.0);
    for (var i = 0; i < 6; i++) {
        let a = i / 2;
        let e = vec3(f32(a == 0), f32(a == 1), f32(a == 2)) * select(-1.0, 1.0, i % 2 == 0);
        var n: vec2<f32>;
        if (exact) {
            n = sample_at(c + e);
        } else {
            n = sample_near(c + e, rng);
        }
        g += e * 0.5 * select(v, n.x, n.y > 0.5);
    }
    return s.inv0.xyz * g.x + s.inv1.xyz * g.y + s.inv2.xyz * g.z;
}

// The value a surface takes its colour from, and how many steps along `way` it lies: the first
// peak on the way inwards. It stops where the density falls again, so nothing behind the body
// colours it.
fn inner_value(q: vec3<f32>, v: f32, way: vec3<f32>) -> vec2<f32> {
    var best = vec2(v, 0.0);
    // The count comes from the uniform block so that FXC keeps a loop.
    for (var i = 1.0; i <= s.dy.w; i += 1.0) {
        let n = sample_at(q + way * i);
        if (n.y < 0.5 || n.x < best.x) {
            break;
        }
        best = vec2(n.x, i);
    }
    return best;
}

// Outside the slab or cut away.
fn hidden(q: vec3<f32>) -> bool {
    if (s.range.z > 0.5) {
        let at = dot(s.slab.xyz, q) + s.slab.w;
        if (at < s.range.x || at > s.range.y) {
            return true;
        }
    }
    return s.cells.w > 0u && cut_away(q);
}

fn around(n: vec3<f32>, x: f32, y: f32, z: f32) -> vec3<f32> {
    // The shortest turn that takes the nearer pole of the z axis to `n`, made of two reflections:
    // p - 2z·pole keeps the plane of the pole, the mirror across half_way = pole + n takes -pole to n.
    // |half_way|² = 2 (1 + side·n.z) is never below 2, so there is no direction it fails for.
    let side = select(-1.0, 1.0, n.z >= 0.0);
    let half_way = vec3(n.xy, n.z + side);
    let p = vec3(x, side * y, side * z);
    return normalize(p - half_way * (dot(half_way, p) / (1.0 + side * n.z)) + 2.0 * z * n);
}

fn phase(cosine: f32, g: f32) -> f32 {
    let k = max(1.0 + g * g - 2.0 * g * cosine, 1e-4);
    return (1.0 - g * g) / (4.0 * PI * k * sqrt(k));
}

fn scattered(d: vec3<f32>, g: f32, rng: ptr<function, u32>) -> vec3<f32> {
    let x = random(rng);
    var c = 1.0 - 2.0 * x;
    if (abs(g) > 1e-3) {
        let k = (1.0 - g * g) / (1.0 - g + 2.0 * g * x);
        c = clamp((1.0 + g * g - k * k) / (2.0 * g), -1.0, 1.0);
    }
    let r = sqrt(max(1.0 - c * c, 0.0));
    let phi = TAU * random(rng);
    return around(d, r * cos(phi), r * sin(phi), c);
}

fn cosine_lobe(n: vec3<f32>, rng: ptr<function, u32>) -> vec3<f32> {
    let x = random(rng);
    let phi = TAU * random(rng);
    return around(n, sqrt(x) * cos(phi), sqrt(x) * sin(phi), sqrt(max(1.0 - x, 0.0)));
}

fn highlight(n: vec3<f32>, v: vec3<f32>, l: vec3<f32>, rough: f32, specular: f32) -> f32 {
    let h = normalize(v + l);
    let nv = max(dot(n, v), 1e-3);
    let nl = max(dot(n, l), 1e-3);
    let nh = max(dot(n, h), 0.0);
    let vh = max(dot(v, h), 0.0);
    let a = max(rough * rough, 0.004);
    let k = nh * nh * (a * a - 1.0) + 1.0;
    let d = a * a / max(PI * k * k, 1e-6);
    let r = (rough + 1.0) * (rough + 1.0) * 0.125;
    let shadow = (nv / (nv * (1.0 - r) + r)) * (nl / (nl * (1.0 - r) + r));
    let f0 = 0.16 * specular;
    let fresnel = f0 + (specular - f0) * pow(1.0 - vh, 5.0);
    return d * shadow * fresnel / (4.0 * nv * nl);
}

// The dome in rig axes: dim floor, neutral horizon, a brighter sky and one broad panel.
fn dome(d: vec3<f32>) -> vec3<f32> {
    let r = vec3(dot(d, s.rig0.xyz), dot(d, s.rig1.xyz), dot(d, s.rig2.xyz));
    let h = clamp(r.y * 0.5 + 0.5, 0.0, 1.0);
    var c = mix(vec3(0.20, 0.17, 0.15), vec3(0.42, 0.42, 0.43), min(h * 2.0, 1.0));
    c = mix(c, vec3(0.74, 0.79, 0.88), max(h * 2.0 - 1.0, 0.0));
    let panel = max(dot(r, vec3(-0.48, 0.62, 0.62)), 0.0);
    return (c + vec3(1.10, 1.04, 0.96) * pow(panel, 12.0)) * s.rig0.w;
}

fn luminance(c: vec3<f32>) -> f32 {
    return dot(c, vec3(0.2126, 0.7152, 0.0722));
}

@compute @workgroup_size(8, 8)
fn trace(@builtin(global_invocation_id) id: vec3<u32>) {
    if (id.x >= s.image.x || id.y >= s.image.y) {
        return;
    }
    let slot = id.y * s.image.x + id.x;
    // Random numbers belong to the pixel of the whole image: tiles fit together.
    let pixel = id.xy + s.image.zw;
    let name = (pixel.x * 73856093u) ^ (pixel.y * 19349663u) ^ (s.count.w * 83492791u);
    let turn = vec2(f32((name * 2654435761u) >> 16u), f32((name * 2246822519u) >> 16u)) / 65536.0;

    var sum = vec4(0.0);
    var normals = vec3(0.0);
    var albedos = vec3(0.0);
    var depths = 0.0;
    var squares = 0.0;

    for (var i = 0u; i < s.count.y; i++) {
        let n = s.count.x + i;
        var rng = (name * 747796405u) ^ (n * 2891336453u + 0x9E3779B9u);
        let warm = random(&rng);
        let jitter = fract(turn + (f32(n) + 0.5) * vec2(0.75487766, 0.56984029));
        let place = vec2<f32>(pixel) + jitter;
        var o = s.o0.xyz + s.dx.xyz * place.x + s.dy.xyz * place.y;
        var d = normalize(s.ray0.xyz + s.rayx.xyz * place.x + s.rayy.xyz * place.y);
        var step = voxels(d);
        var got = vec3(0.0);
        var through = vec3(1.0);

        for (var bounce = 0u; bounce <= s.count.z; bounce++) {
            let hit = walk(o, step, false, bounce == 0u, &rng);
            if (hit.t < 0.0) {
                if (bounce > 0u) {
                    got += min(through * dome(d), vec3(s.range.w));
                }
                break;
            }
            let q = o + step * hit.t;
            let g = gradient_at(q, hit.value, bounce == 0u, &rng);
            let steep = length(g);
            var normal = -d;
            if (steep > 1e-4) {
                normal = -g / steep;
            }
            if (dot(normal, d) > 0.0) {
                normal = -normal;
            }
            // How much of a surface this is, judged across the whole blurred edge: where inside a voxel
            // the edge lies must not decide it.
            var edge = steep;
            if (bounce == 0u && steep > 1e-4) {
                let out = voxels(-g / steep);
                let far = 2.2 / length(out);
                let outer = sample_at(q + out * far);
                if (outer.y > 0.5) {
                    edge = max(edge, (hit.value - outer.x) / far);
                }
            }
            let surface = min(1.0 - exp(-edge * s.forward.w), 0.96);
            // The blurred edge of a dense structure passes through every lighter tissue's values.
            // Its colour is read a little deeper, so that bone is not edged in vessel or muscle
            // colour. Density, and with it what is visible, stays the voxel's own.
            var tissue = hit.value;
            if (surface > 0.05) {
                var way = voxels(g / steep);
                var deep = vec2(tissue, 0.0);
                if (bounce == 0u) {
                    way *= clamp(1.5 / length(way), s.dx.w, 2.5 * s.dx.w) / s.dy.w;
                    deep = inner_value(q, tissue, way);
                } else {
                    let n = sample_near(q + way * s.dx.w, &rng);
                    deep = vec2(select(tissue, n.x, n.y > 0.5), s.dx.w);
                }
                // What the slab or a cut took away colours nothing.
                if (deep.x > tissue && !hidden(q + way * deep.y)) {
                    tissue = mix(tissue, deep.x, surface);
                }
            }
            let look = looked_up(tissue, 0);
            let finish = looked_up(tissue, 1);
            if (bounce == 0u) {
                sum.w += 1.0;
                normals += normal;
                albedos += look.xyz;
                depths += hit.t + s.o0.w;
            }

            // Light leaves a surface from just outside its blurred edge.
            var start = q;
            if (steep > 1e-4) {
                let out = voxels(-g / steep);
                start += out * (1.0 * surface / length(out));
            }
            for (var lamp = 0; lamp < 2; lamp++) {
                var to = s.key;
                var rgb = s.key_rgb.xyz;
                if (lamp == 1) {
                    if (bounce > 0u) {
                        break;
                    }
                    to = s.rim;
                    rgb = s.rim_rgb.xyz;
                }
                if (rgb.x + rgb.y + rgb.z <= 0.0) {
                    continue;
                }
                let r = to.w * sqrt(random(&rng));
                let phi = TAU * random(&rng);
                let l = around(to.xyz, r * cos(phi), r * sin(phi), 1.0);
                let facing = max(dot(normal, l), 0.0);
                var f = look.xyz * phase(dot(d, l), finish.z) * (1.0 - surface);
                if (facing > 0.0) {
                    f += (look.xyz / PI + highlight(normal, -d, l, finish.x, finish.y))
                        * facing * surface;
                }
                if (max(f.x, max(f.y, f.z)) > 1e-6) {
                    let light = through * f * rgb * walk(start, voxels(l), true, false, &rng).clear;
                    got += select(min(light, vec3(s.range.w)), light, bounce == 0u);
                }
            }
            if (bounce == s.count.z) {
                break;
            }

            let nv = clamp(-dot(normal, d), 0.0, 1.0);
            let f0 = 0.16 * finish.y;
            let fresnel = f0 + (finish.y - f0) * pow(1.0 - nv, 5.0);
            let mirror = clamp(surface * fresnel, 0.0, 0.5);
            let choice = random(&rng);
            var to: vec3<f32>;
            if (choice < mirror) {
                let x = random(&rng);
                let phi = TAU * random(&rng);
                let a = max(finish.x * finish.x, 0.004);
                let c = sqrt(clamp((1.0 - x) / (1.0 + (a * a - 1.0) * x), 0.0, 1.0));
                let r = sqrt(max(1.0 - c * c, 0.0));
                to = reflect(d, around(normal, r * cos(phi), r * sin(phi), c));
                if (dot(to, normal) <= 0.0) {
                    break;
                }
            } else if (choice < surface) {
                through *= look.xyz;
                to = cosine_lobe(normal, &rng);
            } else {
                through *= look.xyz;
                to = scattered(d, finish.z, &rng);
            }
            if (bounce >= 1u) {
                let stay = clamp(max(through.x, max(through.y, through.z)), 0.05, 0.95);
                if (random(&rng) > stay) {
                    break;
                }
                through /= stay;
            }
            o = select(q, start, choice < surface);
            d = to;
            step = voxels(to);
        }
        // One bad sample must not stay in the mean for ever.
        if (all(got >= vec3(0.0)) && all(got < vec3(1e6))) {
            sum += vec4(got, 0.0);
            let l = luminance(got);
            squares += min(l * l, 6e4);
        }
    }

    let total = f32(s.count.x + s.count.y);
    var mean = sum / total;
    var a = vec4(normals, depths) / total;
    var b = vec4(albedos, squares) / total;
    if (s.count.x > 0u) {
        let old = f32(s.count.x) / total;
        let g = guide[slot];
        mean += light[slot] * old;
        a += vec4(unpack2x16float(g.x), unpack2x16float(g.y)) * old;
        b += vec4(unpack2x16float(g.z), unpack2x16float(g.w)) * old;
    }
    light[slot] = mean;
    guide[slot] = vec4(
        pack2x16float(a.xy),
        pack2x16float(a.zw),
        pack2x16float(b.xy),
        pack2x16float(b.zw),
    );
}
