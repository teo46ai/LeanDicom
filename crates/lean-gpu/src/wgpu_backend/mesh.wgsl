// 12A: the shaded surface from persistent geometry (lean_volume::mesh). The camera is
// orthographic and follows lean_volume::dvr::Camera::ray_origin; the lighting follows
// lean_volume::dvr::first_hit (head light, two-sided, flat-lit caps).

struct Mesh {
    right: vec4<f32>,   // xyz screen right; w = 2 / (mm per pixel * width)
    up: vec4<f32>,      // xyz screen up; w = 2 / (mm per pixel * height)
    forward: vec4<f32>, // xyz into the screen; w = 1 / (2 * depth half range)
    pan: vec4<f32>,     // camera pan right, up; depth half range; ray start behind the centre
    tint: vec4<f32>,    // colour; w = 1 writes the hit depth for tests
    slab: vec4<f32>,    // kept depth range from the centre; z = 1 when a slab is set
    // Texel space of the resident volume: q = inv * (position - origin), all relative to the
    // centre; hi = size - 1.
    origin: vec4<f32>,
    inv0: vec4<f32>,
    inv1: vec4<f32>,
    inv2: vec4<f32>,
    hi: vec4<f32>,      // w = half window of the hit refinement, mm
    dir: vec4<f32>,     // texel step per millimetre along the ray
    surf: vec4<f32>,    // side (0 above y, 1 below y), threshold y; kept values z..w
    lo: vec4<f32>,      // box of the packed positions: low corner
    ext: vec4<f32>,     // and extent, mm from the centre
};

@group(0) @binding(0) var<uniform> m: Mesh;
@group(0) @binding(1) var data: texture_3d<u32>;
// Per slice: slope, intercept and padding range, all on the biased stored code.
@group(0) @binding(2) var<storage, read> maps: array<vec4<f32>>;

struct Vertex {
    // Position in the box (unorm16 × 3) and the cap flag.
    @location(0) packed: vec4<f32>,
    // 12A.8: octahedral normal (into the material) and the bone's occlusion and tone.
    @location(1) oct: vec2<f32>,
    @location(2) shade: vec2<f32>,
};

struct Shaded {
    @builtin(position) at: vec4<f32>,
    @location(1) cap: f32,
    @location(2) depth: f32,
    @location(3) position: vec3<f32>,
    @location(4) normal: vec3<f32>,
    @location(5) shade: vec2<f32>,
};

fn unpack_normal(o: vec2<f32>) -> vec3<f32> {
    var n = vec3(o.x, o.y, 1.0 - abs(o.x) - abs(o.y));
    if (n.z < 0.0) {
        let x = (1.0 - abs(n.y)) * select(-1.0, 1.0, n.x >= 0.0);
        let y = (1.0 - abs(n.x)) * select(-1.0, 1.0, n.y >= 0.0);
        n = vec3(x, y, n.z);
    }
    return n;
}

@vertex
fn vs_mesh(v: Vertex) -> Shaded {
    let position = m.lo.xyz + v.packed.xyz * m.ext.xyz;
    let u = dot(position, m.right.xyz);
    let w = dot(position, m.up.xyz);
    let d = dot(position, m.forward.xyz);
    var out: Shaded;
    out.at = vec4(
        (u + m.pan.x) * m.right.w,
        (w + m.pan.y) * m.up.w,
        (d + m.pan.z) * m.forward.w,
        1.0,
    );
    out.cap = v.packed.w;
    out.depth = d;
    out.position = position;
    out.normal = unpack_normal(v.oct);
    out.shade = v.shade;
    return out;
}

// The shading normal is the reference's: the value gradient at the surface point, central
// differences of the trilinear volume one texel apart (lean_volume::dvr::first_hit; dvr.wgsl).
fn voxel(at: vec3<i32>) -> vec2<f32> {
    let code = f32(textureLoad(data, at, 0).r);
    let s = maps[at.z];
    if (code >= s.z && code <= s.w) {
        return vec2(0.0, 0.0);
    }
    return vec2(code * s.x + s.y, 1.0);
}

fn sample_at(q: vec3<f32>) -> vec2<f32> {
    let top = m.hi.xyz;
    if (any(q < vec3(-1e-3)) || any(q > top + 1e-3)) {
        return vec2(0.0, 0.0);
    }
    let c = clamp(q, vec3(0.0), top);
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
    let s = sample_at(clamp(q, vec3(0.0), m.hi.xyz));
    return select(fallback, s.x, s.y > 0.5);
}

fn gradient(q: vec3<f32>, v: f32) -> vec3<f32> {
    return vec3(
        value_or(q + vec3(1.0, 0.0, 0.0), v) - value_or(q - vec3(1.0, 0.0, 0.0), v),
        value_or(q + vec3(0.0, 1.0, 0.0), v) - value_or(q - vec3(0.0, 1.0, 0.0), v),
        value_or(q + vec3(0.0, 0.0, 1.0), v) - value_or(q - vec3(0.0, 0.0, 1.0), v),
    ) * 0.5;
}

// 12A.7 matte two-sided lighting (lean_volume::dvr::lit and dvr.wgsl): low ambient, the head
// light as fill, a soft key from the upper left and a broad, weak highlight.
fn lit(rgb: vec3<f32>, n: vec3<f32>, forward: vec3<f32>, light: vec3<f32>) -> vec4<f32> {
    let facing = min(abs(dot(n, forward)), 1.0);
    let nv = select(n, -n, dot(n, forward) > 0.0);
    let key = max(dot(nv, light), 0.0);
    let half = normalize(light - forward);
    let shine = 0.05 * pow(max(dot(nv, half), 0.0), 12.0);
    let k = 0.18 + 0.28 * facing + 0.50 * key;
    return vec4(min(rgb * k + shine, vec3(1.0)), 1.0);
}

// lean_volume::dvr::surface_light: right, up and toward the viewer.
fn key_light() -> vec3<f32> {
    return normalize(m.right.xyz * -0.28 + m.up.xyz * 0.40 - m.forward.xyz * 0.87);
}

// 12A.8 bone model (lean_volume::bone::shade): the model's own normal, a density tone and the
// C++ viewer's light rig with the local occlusion. `bits`: 2 tone, 4 light rig, 8 local occlusion.
const TONE_LOW = vec3(0.93, 0.85, 0.74);
const SCALE = 0.904;

fn bone_colour(n_in: vec3<f32>, shade: vec2<f32>, bits: u32) -> vec4<f32> {
    let forward = m.forward.xyz;
    let toward = -forward;
    var n = vec3(0.0, 0.0, 1.0);
    if (dot(n_in, n_in) > 1e-12) {
        n = normalize(n_in);
    }
    let nv = select(n, -n, dot(n, forward) > 0.0);
    var rgb = m.tint.rgb;
    if ((bits & 2u) != 0u) {
        rgb = m.tint.rgb * (TONE_LOW + (vec3(1.0) - TONE_LOW) * shade.y);
    }
    if ((bits & 4u) == 0u) {
        return lit(rgb, n, forward, key_light());
    }
    let key_dir = normalize(m.right.xyz * 0.4 + m.up.xyz * 0.45 + toward * 0.79);
    let fill_dir = normalize(m.right.xyz * -0.5 + m.up.xyz * -0.3 + toward * 0.65);
    let key = max(dot(nv, key_dir), 0.0);
    let fill = max(dot(nv, fill_dir), 0.0);
    let half = normalize(key_dir + toward);
    var ao = 1.0;
    if ((bits & 8u) != 0u) {
        ao = clamp(shade.x, 0.0, 1.0);
    }
    let shine = 0.10 * pow(max(dot(nv, half), 0.0), 24.0) * ao;
    let k = (0.22 + 0.16 * fill) * ao + 0.62 * key * (0.45 + 0.55 * ao);
    return vec4(clamp(rgb * k * SCALE + shine, vec3(0.0), vec3(1.0)), 1.0);
}

fn field(q: vec3<f32>) -> f32 {
    let s = sample_at(q);
    if (s.y < 0.5 || s.x < m.surf.z || s.x > m.surf.w) {
        return -1.0;
    }
    return select(s.x - m.surf.y, m.surf.y - s.x, m.surf.x > 0.5);
}

// The reference's hit near the rasterised point: the first entry into material along the ray
// within a window of one sample around it (four steps, then bisection). The model decides
// coverage and occlusion; this only places the shaded point. No entry in the window: the model's
// point stays (a cut wall, a cap).
fn refine(q: vec3<f32>) -> f32 {
    let h = m.hi.w;
    let n = 4;
    var a = -h;
    var outside = field(q + m.dir.xyz * a) < 0.0;
    for (var i = 1; i <= n; i++) {
        let b = -h + 2.0 * h * f32(i) / f32(n);
        let inside = field(q + m.dir.xyz * b) >= 0.0;
        if (outside && inside) {
            var lo = a;
            var hi = b;
            for (var k = 0; k < 8; k++) {
                let mid = 0.5 * (lo + hi);
                if (field(q + m.dir.xyz * mid) >= 0.0) {
                    hi = mid;
                } else {
                    lo = mid;
                }
            }
            return hi;
        }
        outside = !inside;
        a = b;
    }
    return 0.0;
}

@fragment
fn fs_mesh(s: Shaded, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    // Slab: nothing in front of its near end is drawn. Behind its far end a front face only
    // hides what lies behind it (the ray entered material after the slab: empty), while a back
    // face means the ray was inside material from the near end on: the cap.
    var beyond = false;
    if (m.slab.z > 0.5) {
        if (s.depth < m.slab.x) {
            discard;
        }
        beyond = s.depth > m.slab.y;
    }
    if (beyond && front) {
        return vec4(0.0);
    }
    // A back face that is the first thing on its ray: the ray starts inside material (box face,
    // slab end): the reference's flat-lit cap. So is the closing rim of the box.
    var normal = vec3(0.0);
    var shaded = false;
    var shift = 0.0;
    // 12A.8: the bone model is its own surface (the piecewise-linear zero set of the
    // reconstructed bone field, not a threshold of the resident volume): no refinement, its own
    // normal; what is drawn is what the depth probe reports.
    let bone = u32(m.slab.w + 0.5);
    if (bone != 0u && front && s.cap < 0.99) {
        normal = s.normal;
        shaded = true;
    } else if (front && s.cap < 0.99) {
        let r = s.position - m.origin.xyz;
        var q = vec3(dot(m.inv0.xyz, r), dot(m.inv1.xyz, r), dot(m.inv2.xyz, r));
        shift = refine(q);
        q = q + m.dir.xyz * shift;
        let v = sample_at(q);
        let g = gradient(q, select(0.0, v.x, v.y > 0.5));
        // Per texel to per millimetre: the inverse transpose of the texel axes.
        let n = m.inv0.xyz * g.x + m.inv1.xyz * g.y + m.inv2.xyz * g.z;
        let l = length(n);
        // A flat neighbourhood faces the viewer.
        normal = -m.forward.xyz;
        if (l > 1e-6) {
            normal = n / l;
        }
        shaded = true;
    }
    if (m.tint.w > 0.5) {
        var t = s.depth + shift + m.pan.w;
        if (!front && m.slab.z > 0.5) {
            // The cap of a slab lies at its near end, where the ray enters the material.
            t = m.slab.x + m.pan.w;
        }
        let v = u32(clamp(round(t * 16.0), 0.0, 16777215.0));
        return vec4(f32((v >> 16u) & 255u), f32((v >> 8u) & 255u), f32(v & 255u), 255.0) / 255.0;
    }
    if (!shaded) {
        // Caps: flat (lean_volume::dvr::SURFACE_CAP).
        return vec4(min(m.tint.rgb * 0.80, vec3(1.0)), 1.0);
    }
    if (bone != 0u) {
        return bone_colour(normal, s.shade, bone);
    }
    return lit(m.tint.rgb, normal, m.forward.xyz, key_light());
}
